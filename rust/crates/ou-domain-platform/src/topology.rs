//! Topology API (`POST /api/telemetry/topology/*`): Service Map, Infrastructure,
//! Infrastructure collections & search, and Entity detail / connection drawers
//! (ranged and all-time).
//!
//! Matches the exact wire contract in `Common/Types/Topology/TopologyApi.ts`,
//! the type rules in `Common/Types/Topology/TopologyTypeRules.ts`, the request
//! validation in `Common/Server/Utils/Topology/TopologyRequest.ts`, and the
//! authorization checks in `BaseAPI/API/Topology.ts`.

use crate::dashboards_integrations::{INVENTORY_ITEM_READ, INVENTORY_ITEM_RELATIONSHIP_READ};
use crate::state::{
    PlatformDomainState, TopologyInventoryItemRecord, TopologyInventoryRelationshipRecord,
};
use crate::unserved::{Check, Unserved};
use crate::{PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_wire::ExceptionCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

// ============================================================================
// Wire Contract Constants & Limits (`TopologyApi.ts` / `TopologyRequest.ts`)
// ============================================================================

/// Wire contract format version echoed on every Topology response.
pub const TOPOLOGY_API_FORMAT_VERSION: u32 = 1;

/// Maximum entities returned by Service Map (`MaxServiceMapEntities`).
pub const MAX_SERVICE_MAP_ENTITIES: usize = 50_000;
/// Maximum dependencies returned by Service Map and Infrastructure (`MaxServiceMapDependencies`).
pub const MAX_SERVICE_MAP_DEPENDENCIES: usize = 200_000;
/// Maximum inline nodes returned by Infrastructure (`MaxInfrastructureNodes`).
pub const MAX_INFRASTRUCTURE_NODES: usize = 200_000;
/// Flat infrastructure types with strictly more live items than this become collections.
pub const INLINE_FLAT_ITEMS_PER_TYPE: usize = 1_000;
/// Default page size for collection paging (`CollectionPageSizeDefault`).
pub const COLLECTION_PAGE_SIZE_DEFAULT: usize = 50;
/// Maximum page size for collection paging (`CollectionPageSizeMax`).
pub const COLLECTION_PAGE_SIZE_MAX: usize = 200;
/// Maximum number of search terms (`MaxSearchTerms`).
pub const MAX_SEARCH_TERMS: usize = 10;
/// Maximum characters per search term (`MaxSearchTermLength`).
pub const MAX_SEARCH_TERM_LENGTH: usize = 100;
/// Maximum types per collection search request (`MaxCollectionSearchTypes`).
pub const MAX_COLLECTION_SEARCH_TYPES: usize = 100;
/// Default/initial rows per dependency section (`EntityDependencyRows`).
pub const ENTITY_DEPENDENCY_ROWS: usize = 100;
/// Default/initial rows per non-dependency section (`EntityOtherRows`).
pub const ENTITY_OTHER_ROWS: usize = 25;
/// Maximum page size for entity connection paging (`EntityConnectionsPageSizeMax`).
pub const ENTITY_CONNECTIONS_PAGE_SIZE_MAX: usize = 200;
/// Maximum relationships scanned per entity (`EntityConnectionScanLimit`).
pub const ENTITY_CONNECTION_SCAN_LIMIT: usize = 100_000;
/// Maximum age in days honored by map endpoints (`MaxMapRangeStartAgeDays`).
pub const MAX_MAP_RANGE_START_AGE_DAYS: i64 = 400;

/// Maximum allowed future clock skew for `rangeStart` (5 minutes).
pub const RANGE_START_MAX_FUTURE_SKEW_MS: i64 = 5 * 60 * 1_000;
/// Maximum `rangeStart` age in milliseconds for map endpoints.
pub const MAP_RANGE_START_MAX_AGE_MS: i64 = MAX_MAP_RANGE_START_AGE_DAYS * 24 * 60 * 60 * 1_000;

/// Maximum allowed length of `entityKey`.
pub const MAX_ENTITY_KEY_LENGTH: usize = 512;
/// Maximum allowed length of `entityType`.
pub const MAX_ENTITY_TYPE_LENGTH: usize = 200;
/// Maximum allowed length of `cursor.name`.
pub const MAX_CURSOR_NAME_LENGTH: usize = 512;

/// Entity type string for services (`EntityType.Service`).
pub const ENTITY_TYPE_SERVICE: &str = "service";
/// Entity source string for discovered items (`EntitySource.Discovered`).
pub const ENTITY_SOURCE_DISCOVERED: &str = "discovered";
/// Relationship type for service dependencies (`EntityRelationshipType.DependsOn`).
pub const REL_DEPENDS_ON: &str = "depends-on";

/// Fallback label for known resources without a display name (`UNNAMED_RESOURCE_LABEL`).
pub const UNNAMED_RESOURCE_LABEL: &str = "Unnamed resource";
/// Fallback label for unknown resources (`UNDISCOVERED_RESOURCE_LABEL`).
pub const UNDISCOVERED_RESOURCE_LABEL: &str = "Undiscovered resource";

/// `authorizeTopologyRead`'s refusal of a request across projects.
const TOPOLOGY_ONE_PROJECT: &str = "Topology is read one project at a time.";

/// Authorization guard for routes reading both `InventoryItem` and `InventoryItemRelationship`.
static TOPOLOGY_MAP_AUTH: Unserved = Unserved::thrown(
    &[
        Check::TenantScoped,
        Check::OneProjectAtATime(TOPOLOGY_ONE_PROJECT),
        Check::Reads(&INVENTORY_ITEM_READ),
        Check::Reads(&INVENTORY_ITEM_RELATIONSHIP_READ),
    ],
    "",
);

/// Authorization guard for routes reading `InventoryItem` alone.
static TOPOLOGY_ITEMS_AUTH: Unserved = Unserved::thrown(
    &[
        Check::TenantScoped,
        Check::OneProjectAtATime(TOPOLOGY_ONE_PROJECT),
        Check::Reads(&INVENTORY_ITEM_READ),
    ],
    "",
);

// ============================================================================
// Type Rules (`Common/Types/Topology/TopologyTypeRules.ts`)
// ============================================================================

/// Types owned by the Service Map rather than Infrastructure.
pub const TOPOLOGY_APPLICATION_TYPES: &[&str] = &[
    "service",
    "service.instance",
    "telemetry.sdk",
    "database",
    "remote.service",
    "process",
];

/// Types that may nest inside a structural container (sorted lexicographically).
pub const NESTABLE_CHILD_TYPES: &[&str] = &[
    "container",
    "docker.swarm.node",
    "docker.swarm.service",
    "docker.swarm.task",
    "k8s.deployment",
    "k8s.namespace",
    "k8s.node",
    "k8s.pod",
    "openstack.hypervisor",
    "openstack.instance",
    "process",
    "proxmox.guest",
    "proxmox.node",
    "vmware.cluster",
    "vmware.datastore",
    "vmware.host",
    "vmware.vm",
];

/// Structural containers and their specificity rank (higher = more specific; sorted by key).
pub const CONTAINER_SPECIFICITY_ENTRIES: &[(&str, i32)] = &[
    ("ceph.cluster", 0),
    ("container", 4),
    ("docker.swarm.cluster", 0),
    ("docker.swarm.node", 2),
    ("docker.swarm.task", 3),
    ("host", 1),
    ("k8s.cluster", 0),
    ("k8s.deployment", 2),
    ("k8s.namespace", 1),
    ("k8s.node", 2),
    ("k8s.pod", 3),
    ("openstack.cloud", 0),
    ("openstack.hypervisor", 2),
    ("openstack.instance", 3),
    ("proxmox.cluster", 0),
    ("proxmox.guest", 3),
    ("proxmox.node", 2),
    ("storage.array", 0),
    ("vmware.cluster", 1),
    ("vmware.host", 2),
    ("vmware.vcenter", 0),
    ("vmware.vm", 3),
    ("xcp_ng.pool", 0),
];

/// Nesting relationship priority (higher wins: `part-of > runs-on > member-of`; sorted by key).
pub const NESTING_RELATIONSHIP_PRIORITY_ENTRIES: &[(&str, i32)] =
    &[("member-of", 1), ("part-of", 3), ("runs-on", 2)];

/// Leaf fleet resource types that may collapse into replica groups.
pub const REPLICA_GROUPABLE_TYPES: &[&str] = &[
    "container",
    "docker.swarm.task",
    "host",
    "k8s.pod",
    "openstack.instance",
    "proxmox.guest",
    "vmware.vm",
];

/// Relationship types expressing where a service runs (sorted).
pub const PLACEMENT_RELATIONSHIP_TYPES: &[&str] = &["hosted-on", "runs-on"];

/// String detail attributes shipped on Service Map entities.
pub const SERVICE_MAP_DETAIL_ATTRIBUTE_KEYS: &[&str] = &[
    "telemetry.sdk.language",
    "db.system.name",
    "network.protocol.name",
    "messaging.system",
];

/// Returns `true` if `entity_type` belongs to the Infrastructure view.
pub fn is_topology_infrastructure_type(entity_type: &str) -> bool {
    !entity_type.is_empty()
        && entity_type != ENTITY_TYPE_SERVICE
        && !TOPOLOGY_APPLICATION_TYPES.contains(&entity_type)
}

/// Returns the container specificity rank for `entity_type`, if it is a structural container.
pub fn container_specificity(entity_type: &str) -> Option<i32> {
    CONTAINER_SPECIFICITY_ENTRIES
        .iter()
        .find(|&&(k, _)| k == entity_type)
        .map(|&(_, rank)| rank)
}

/// Returns the nesting priority rank for `rel_type`, if it expresses containment.
pub fn nesting_relationship_priority(rel_type: &str) -> Option<i32> {
    NESTING_RELATIONSHIP_PRIORITY_ENTRIES
        .iter()
        .find(|&&(k, _)| k == rel_type)
        .map(|&(_, rank)| rank)
}

/// Returns `true` if `entity_type` may nest inside a structural container.
pub fn is_nestable_child_type(entity_type: &str) -> bool {
    NESTABLE_CHILD_TYPES.contains(&entity_type)
}

/// Returns `true` if `rel_type` is a placement relationship (`runs-on` / `hosted-on`).
pub fn is_placement_relationship_type(rel_type: &str) -> bool {
    PLACEMENT_RELATIONSHIP_TYPES.contains(&rel_type)
}

/// Returns `true` if `entity_type` is a structural infrastructure type.
pub fn is_structural_infrastructure_type(entity_type: &str) -> bool {
    is_topology_infrastructure_type(entity_type)
        && (is_nestable_child_type(entity_type)
            || container_specificity(entity_type).is_some()
            || REPLICA_GROUPABLE_TYPES.contains(&entity_type))
}

/// Returns `true` if `entity_type` is a flat (non-structural) infrastructure type.
pub fn is_flat_infrastructure_type(entity_type: &str) -> bool {
    is_topology_infrastructure_type(entity_type) && !is_structural_infrastructure_type(entity_type)
}

/// Escapes SQL `LIKE`/`ILIKE` metacharacters (`\`, `%`, `_`) with `\`.
pub fn escape_like_term(term: &str) -> String {
    let mut out = String::with_capacity(term.len());
    for ch in term.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

// ============================================================================
// Request Types & Strict Parsers (`TopologyRequest.ts`)
// ============================================================================

/// Drawer connection section (`TopologyConnectionSection`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TopologyConnectionSection {
    /// Outbound `depends-on`.
    #[serde(rename = "calls")]
    Calls,
    /// Inbound `depends-on`.
    #[serde(rename = "calledBy")]
    CalledBy,
    /// Outbound `runs-on` / `hosted-on` from a service.
    #[serde(rename = "runsOn")]
    RunsOn,
    /// Every other relationship.
    #[serde(rename = "related")]
    Related,
}

impl TopologyConnectionSection {
    /// All four sections in canonical order.
    pub const ALL: [Self; 4] = [Self::Calls, Self::CalledBy, Self::RunsOn, Self::Related];

    /// Wire string name of this section.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Calls => "calls",
            Self::CalledBy => "calledBy",
            Self::RunsOn => "runsOn",
            Self::Related => "related",
        }
    }

    /// Parses a wire section name.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "calls" => Some(Self::Calls),
            "calledBy" => Some(Self::CalledBy),
            "runsOn" => Some(Self::RunsOn),
            "related" => Some(Self::Related),
            _ => None,
        }
    }

    /// Default rows returned before "Show more" (`rowsForSection`).
    pub const fn default_rows(self) -> usize {
        match self {
            Self::Calls | Self::CalledBy => ENTITY_DEPENDENCY_ROWS,
            Self::RunsOn | Self::Related => ENTITY_OTHER_ROWS,
        }
    }
}

/// Parsed map request (`service-map` / `infrastructure`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopologyMapRequest {
    /// Floored and clamped range start.
    pub range_start: DateTime<Utc>,
    /// Whether the caller asked for an explicit refresh.
    pub fresh: bool,
}

/// Keyset cursor for collection paging (`TopologyCollectionCursorJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopologyCollectionCursor {
    /// Display name of the previous page's last row (`""` when unnamed).
    pub name: String,
    /// Entity key of the previous page's last row.
    pub key: String,
}

/// Parsed collection page request (`infrastructure/collection`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopologyCollectionRequest {
    /// Floored range start.
    pub range_start: DateTime<Utc>,
    /// Flat infrastructure entity type.
    pub entity_type: String,
    /// Whether inactive items are included.
    pub include_inactive: bool,
    /// Lowercased, trimmed search terms that must all appear in `displayName`.
    pub name_terms: Vec<String>,
    /// Optional keyset cursor.
    pub cursor: Option<TopologyCollectionCursor>,
    /// Page size (`1..=200`, default `50`).
    pub limit: usize,
}

/// One type entry in a collection search request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopologyCollectionSearchType {
    /// Flat infrastructure entity type.
    pub entity_type: String,
    /// Lowercased, trimmed search terms.
    pub name_terms: Vec<String>,
}

/// Parsed collection search request (`infrastructure/collection-search`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopologyCollectionSearchRequest {
    /// Floored range start.
    pub range_start: DateTime<Utc>,
    /// Whether inactive items are included.
    pub include_inactive: bool,
    /// Requested flat types and their terms (deduplicated).
    pub types: Vec<TopologyCollectionSearchType>,
}

/// Target entity for drawer or inventory detail reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopologyEntityTarget {
    /// Entity key.
    pub entity_key: String,
    /// Optional entity type narrowing.
    pub entity_type: Option<String>,
}

/// Parsed ranged entity drawer request (`entity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopologyEntityRequest {
    /// Floored range start.
    pub range_start: DateTime<Utc>,
    /// Entity target.
    pub target: TopologyEntityTarget,
}

/// Pagination window for one connection section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TopologyConnectionsPage {
    /// Requested section.
    pub section: TopologyConnectionSection,
    /// Zero-based row offset.
    pub offset: usize,
    /// Page size (`1..=200`).
    pub limit: usize,
}

/// Parsed ranged entity connections page request (`entity/connections`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopologyEntityConnectionsRequest {
    /// Floored range start.
    pub range_start: DateTime<Utc>,
    /// Entity target.
    pub target: TopologyEntityTarget,
    /// Section pagination window.
    pub page: TopologyConnectionsPage,
}

/// Parsed all-time entity request (`entity/all-time`).
pub type TopologyEntityAllTimeRequest = TopologyEntityTarget;

/// Parsed all-time entity connections page request (`entity/all-time/connections`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopologyEntityAllTimeConnectionsRequest {
    /// Entity target.
    pub target: TopologyEntityTarget,
    /// Section pagination window.
    pub page: TopologyConnectionsPage,
}

/// Floors a timestamp to the whole minute (`floorToMinute`).
pub fn floor_to_minute(dt: DateTime<Utc>) -> DateTime<Utc> {
    let floored_ms = dt.timestamp_millis().div_euclid(60_000) * 60_000;
    DateTime::from_timestamp_millis(floored_ms).unwrap_or(dt)
}

/// Clamps a map `rangeStart` to at most `MaxMapRangeStartAgeDays` before `now`,
/// aligned to a whole minute boundary (`clampMapRangeStart`).
pub fn clamp_map_range_start(range_start: DateTime<Utc>, now: DateTime<Utc>) -> DateTime<Utc> {
    let min_ms = now.timestamp_millis() - MAP_RANGE_START_MAX_AGE_MS;
    let rem = min_ms.rem_euclid(60_000);
    let oldest_ms = if rem == 0 {
        min_ms
    } else {
        min_ms + (60_000 - rem)
    };
    let oldest = DateTime::from_timestamp_millis(oldest_ms).unwrap_or(range_start);
    if range_start.timestamp_millis() < oldest_ms {
        oldest
    } else {
        range_start
    }
}

/// Validates and parses an ISO 8601 date-time matching Node's `ISO_DATE_TIME_PATTERN`:
/// `^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2}(\.\d{1,9})?)?(Z|[+-]\d{2}:?\d{2})$`.
pub fn parse_iso_datetime_strict(raw: &str) -> Result<DateTime<Utc>, &'static str> {
    if raw.len() > 64 || !raw.is_ascii() {
        return Err("rangeStart must be an ISO 8601 date-time");
    }
    let Some((date_part, rest)) = raw.split_once('T') else {
        return Err("rangeStart must be an ISO 8601 date-time");
    };
    let date_bytes = date_part.as_bytes();
    let date_shape_ok = date_bytes.len() == 10
        && date_bytes[4] == b'-'
        && date_bytes[7] == b'-'
        && [0, 1, 2, 3, 5, 6, 8, 9]
            .iter()
            .all(|&idx| date_bytes[idx].is_ascii_digit());
    if !date_shape_ok {
        return Err("rangeStart must be an ISO 8601 date-time");
    }

    // Separate timezone suffix: `Z`, `[+-]HH:MM`, or `[+-]HHMM`.
    let (time_part, tz_normalized): (&str, String) = if let Some(t) = rest.strip_suffix('Z') {
        (t, "Z".to_string())
    } else if rest.len() >= 6 {
        let bytes = rest.as_bytes();
        let len = bytes.len();
        if matches!(bytes[len - 6], b'+' | b'-')
            && bytes[len - 3] == b':'
            && bytes[len - 5].is_ascii_digit()
            && bytes[len - 4].is_ascii_digit()
            && bytes[len - 2].is_ascii_digit()
            && bytes[len - 1].is_ascii_digit()
        {
            (&rest[..len - 6], rest[len - 6..].to_string())
        } else if matches!(bytes[len - 5], b'+' | b'-')
            && bytes[len - 4].is_ascii_digit()
            && bytes[len - 3].is_ascii_digit()
            && bytes[len - 2].is_ascii_digit()
            && bytes[len - 1].is_ascii_digit()
        {
            let sign = &rest[len - 5..len - 4];
            let hh = &rest[len - 4..len - 2];
            let mm = &rest[len - 2..];
            (&rest[..len - 5], format!("{sign}{hh}:{mm}"))
        } else {
            return Err("rangeStart must be an ISO 8601 date-time");
        }
    } else {
        return Err("rangeStart must be an ISO 8601 date-time");
    };

    // Validate time part: `HH:MM`, `HH:MM:SS`, or `HH:MM:SS.f{1,9}`.
    let tb = time_part.as_bytes();
    let is_hhmmss = tb.len() == 8
        && tb[2] == b':'
        && tb[5] == b':'
        && [0, 1, 3, 4, 6, 7].iter().all(|&i| tb[i].is_ascii_digit());
    let is_hhmmss_frac = (10..=18).contains(&tb.len())
        && tb[2] == b':'
        && tb[5] == b':'
        && tb[8] == b'.'
        && [0, 1, 3, 4, 6, 7].iter().all(|&i| tb[i].is_ascii_digit())
        && tb[9..].iter().all(u8::is_ascii_digit);
    let time_normalized =
        if tb.len() == 5 && tb[2] == b':' && [0, 1, 3, 4].iter().all(|&i| tb[i].is_ascii_digit()) {
            format!("{time_part}:00")
        } else if is_hhmmss || is_hhmmss_frac {
            time_part.to_string()
        } else {
            return Err("rangeStart must be an ISO 8601 date-time");
        };

    let rfc3339 = format!("{date_part}T{time_normalized}{tz_normalized}");
    DateTime::parse_from_rfc3339(&rfc3339)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|_| "rangeStart is not a valid date")
}

fn as_object<'a>(value: &'a Value, field: &str) -> Result<&'a Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{field} must be a JSON object"))
}

fn parse_range_start(
    json: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Result<DateTime<Utc>, String> {
    let raw = json
        .get("rangeStart")
        .and_then(Value::as_str)
        .ok_or_else(|| "rangeStart must be an ISO 8601 date-time".to_string())?;
    let dt = parse_iso_datetime_strict(raw).map_err(str::to_string)?;
    let ms = dt.timestamp_millis();
    if ms > now.timestamp_millis() + RANGE_START_MAX_FUTURE_SKEW_MS {
        return Err("rangeStart cannot be in the future".to_string());
    }
    if ms < 0 {
        return Err("rangeStart is too far in the past".to_string());
    }
    Ok(floor_to_minute(dt))
}

fn parse_string(
    value: Option<&Value>,
    field: &str,
    max_length: usize,
    allow_empty: bool,
) -> Result<String, String> {
    let Some(s) = value.and_then(Value::as_str) else {
        return Err(format!("{field} must be a string"));
    };
    if !allow_empty && s.is_empty() {
        return Err(format!("{field} cannot be empty"));
    }
    if s.encode_utf16().count() > max_length {
        return Err(format!(
            "{field} cannot be longer than {max_length} characters"
        ));
    }
    Ok(s.to_string())
}

fn parse_optional_entity_type(value: Option<&Value>) -> Result<Option<String>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.is_empty() => Ok(None),
        other => parse_string(other, "entityType", MAX_ENTITY_TYPE_LENGTH, false).map(Some),
    }
}

fn parse_collection_type(value: Option<&Value>, field: &str) -> Result<String, String> {
    let entity_type = parse_string(value, field, MAX_ENTITY_TYPE_LENGTH, false)?;
    if !is_flat_infrastructure_type(&entity_type) {
        return Err(format!(
            "{field} \"{entity_type}\" is not a flat infrastructure type"
        ));
    }
    Ok(entity_type)
}

fn parse_boolean(value: Option<&Value>, field: &str) -> Result<bool, String> {
    value
        .and_then(Value::as_bool)
        .ok_or_else(|| format!("{field} must be a boolean"))
}

fn parse_integer(
    value: Option<&Value>,
    field: &str,
    min: usize,
    max: usize,
    default_value: Option<usize>,
) -> Result<usize, String> {
    let Some(val) = value.filter(|v| !v.is_null()) else {
        return default_value.ok_or_else(|| format!("{field} is required"));
    };
    let parsed_i64 = match val {
        Value::Number(num) => {
            if let Some(i) = num.as_i64() {
                Some(i)
            } else {
                num.as_f64()
                    .filter(|f| {
                        f.is_finite() && f.fract() == 0.0 && (min as f64..=max as f64).contains(f)
                    })
                    .map(|f| f as i64)
            }
        }
        _ => None,
    };
    let Some(n) = parsed_i64.and_then(|v| usize::try_from(v).ok()) else {
        return Err(format!("{field} must be an integer from {min} to {max}"));
    };
    if !(min..=max).contains(&n) {
        return Err(format!("{field} must be an integer from {min} to {max}"));
    }
    Ok(n)
}

fn parse_name_terms(
    value: Option<&Value>,
    field: &str,
    optional: bool,
) -> Result<Vec<String>, String> {
    let Some(val) = value.filter(|v| !v.is_null()) else {
        if optional {
            return Ok(Vec::new());
        }
        return Err(format!("{field} must be an array of strings"));
    };
    let Some(arr) = val.as_array() else {
        return Err(format!("{field} must be an array of strings"));
    };
    if arr.len() > MAX_SEARCH_TERMS {
        return Err(format!(
            "{field} cannot have more than {MAX_SEARCH_TERMS} terms"
        ));
    }
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(raw) = entry.as_str() else {
            return Err(format!("{field} must be an array of strings"));
        };
        let normalized = raw.trim().to_lowercase();
        if normalized.is_empty() {
            return Err(format!("{field} cannot contain an empty term"));
        }
        if normalized.encode_utf16().count() > MAX_SEARCH_TERM_LENGTH {
            return Err(format!(
                "{field} terms cannot be longer than {MAX_SEARCH_TERM_LENGTH} characters"
            ));
        }
        out.push(normalized);
    }
    Ok(out)
}

fn parse_cursor(value: Option<&Value>) -> Result<Option<TopologyCollectionCursor>, String> {
    let Some(val) = value.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let cursor = as_object(val, "cursor")?;
    Ok(Some(TopologyCollectionCursor {
        name: parse_string(
            cursor.get("name"),
            "cursor.name",
            MAX_CURSOR_NAME_LENGTH,
            true,
        )?,
        key: parse_string(
            cursor.get("key"),
            "cursor.key",
            MAX_ENTITY_KEY_LENGTH,
            false,
        )?,
    }))
}

fn parse_entity_target(json: &Map<String, Value>) -> Result<TopologyEntityTarget, String> {
    Ok(TopologyEntityTarget {
        entity_key: parse_string(
            json.get("entityKey"),
            "entityKey",
            MAX_ENTITY_KEY_LENGTH,
            false,
        )?,
        entity_type: parse_optional_entity_type(json.get("entityType"))?,
    })
}

fn parse_connections_page(json: &Map<String, Value>) -> Result<TopologyConnectionsPage, String> {
    let section = json
        .get("section")
        .and_then(Value::as_str)
        .and_then(TopologyConnectionSection::parse)
        .ok_or_else(|| "section must be one of calls, calledBy, runsOn, related".to_string())?;
    let offset = parse_integer(
        json.get("offset"),
        "offset",
        0,
        ENTITY_CONNECTION_SCAN_LIMIT,
        None,
    )?;
    let limit = parse_integer(
        json.get("limit"),
        "limit",
        1,
        ENTITY_CONNECTIONS_PAGE_SIZE_MAX,
        Some(section.default_rows()),
    )?;
    Ok(TopologyConnectionsPage {
        section,
        offset,
        limit,
    })
}

/// Parses a Service Map or Infrastructure map request body.
pub fn parse_map_request(body: &Value, now: DateTime<Utc>) -> Result<TopologyMapRequest, String> {
    let json = as_object(body, "body")?;
    let range_start = clamp_map_range_start(parse_range_start(json, now)?, now);
    let fresh = match json.get("fresh") {
        None => false,
        some => parse_boolean(some, "fresh")?,
    };
    Ok(TopologyMapRequest { range_start, fresh })
}

/// Parses an Infrastructure collection page request body.
pub fn parse_collection_request(
    body: &Value,
    now: DateTime<Utc>,
) -> Result<TopologyCollectionRequest, String> {
    let json = as_object(body, "body")?;
    Ok(TopologyCollectionRequest {
        range_start: parse_range_start(json, now)?,
        entity_type: parse_collection_type(json.get("entityType"), "entityType")?,
        include_inactive: parse_boolean(json.get("includeInactive"), "includeInactive")?,
        name_terms: parse_name_terms(json.get("nameTerms"), "nameTerms", true)?,
        cursor: parse_cursor(json.get("cursor"))?,
        limit: parse_integer(
            json.get("limit"),
            "limit",
            1,
            COLLECTION_PAGE_SIZE_MAX,
            Some(COLLECTION_PAGE_SIZE_DEFAULT),
        )?,
    })
}

/// Parses an Infrastructure collection search request body.
pub fn parse_collection_search_request(
    body: &Value,
    now: DateTime<Utc>,
) -> Result<TopologyCollectionSearchRequest, String> {
    let json = as_object(body, "body")?;
    let raw_types = json
        .get("types")
        .and_then(Value::as_array)
        .ok_or_else(|| "types must be an array".to_string())?;
    if raw_types.len() > MAX_COLLECTION_SEARCH_TYPES {
        return Err(format!(
            "types cannot have more than {MAX_COLLECTION_SEARCH_TYPES} entries"
        ));
    }
    let mut seen = HashSet::new();
    let mut types = Vec::with_capacity(raw_types.len());
    for (index, raw_type) in raw_types.iter().enumerate() {
        let entry = as_object(raw_type, &format!("types[{index}]"))?;
        let entity_type = parse_collection_type(
            entry.get("entityType"),
            &format!("types[{index}].entityType"),
        )?;
        if !seen.insert(entity_type.clone()) {
            return Err(format!("types lists \"{entity_type}\" more than once"));
        }
        let name_terms = parse_name_terms(
            entry.get("nameTerms"),
            &format!("types[{index}].nameTerms"),
            false,
        )?;
        types.push(TopologyCollectionSearchType {
            entity_type,
            name_terms,
        });
    }
    Ok(TopologyCollectionSearchRequest {
        range_start: parse_range_start(json, now)?,
        include_inactive: parse_boolean(json.get("includeInactive"), "includeInactive")?,
        types,
    })
}

/// Parses a ranged entity detail request body.
pub fn parse_entity_request(
    body: &Value,
    now: DateTime<Utc>,
) -> Result<TopologyEntityRequest, String> {
    let json = as_object(body, "body")?;
    Ok(TopologyEntityRequest {
        range_start: parse_range_start(json, now)?,
        target: parse_entity_target(json)?,
    })
}

/// Parses a ranged entity connections page request body.
pub fn parse_entity_connections_request(
    body: &Value,
    now: DateTime<Utc>,
) -> Result<TopologyEntityConnectionsRequest, String> {
    let json = as_object(body, "body")?;
    let entity = parse_entity_request(body, now)?;
    let page = parse_connections_page(json)?;
    Ok(TopologyEntityConnectionsRequest {
        range_start: entity.range_start,
        target: entity.target,
        page,
    })
}

/// Parses an all-time entity detail request body.
pub fn parse_entity_all_time_request(body: &Value) -> Result<TopologyEntityAllTimeRequest, String> {
    let json = as_object(body, "body")?;
    parse_entity_target(json)
}

/// Parses an all-time entity connections page request body.
pub fn parse_entity_all_time_connections_request(
    body: &Value,
) -> Result<TopologyEntityAllTimeConnectionsRequest, String> {
    let json = as_object(body, "body")?;
    Ok(TopologyEntityAllTimeConnectionsRequest {
        target: parse_entity_target(json)?,
        page: parse_connections_page(json)?,
    })
}

// ============================================================================
// Shared JSON Formatting Helpers (used by both in-memory & PostgreSQL stores)
// ============================================================================

/// Formats an instant as ISO 8601 UTC to millisecond precision (`Date.toISOString`).
pub fn iso_ms(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Filters a JSON attribute object to string-valued `SERVICE_MAP_DETAIL_ATTRIBUTE_KEYS`,
/// sorted by key, returning `None` when no string values match.
pub fn filter_service_map_string_bag(
    raw: Option<&Map<String, Value>>,
) -> Option<Map<String, Value>> {
    let bag = raw?;
    let mut keys: Vec<&str> = SERVICE_MAP_DETAIL_ATTRIBUTE_KEYS
        .iter()
        .copied()
        .filter(|key| bag.get(*key).is_some_and(Value::is_string))
        .collect();
    keys.sort_unstable();
    if keys.is_empty() {
        return None;
    }
    let mut out = Map::new();
    for key in keys {
        if let Some(Value::String(s)) = bag.get(key) {
            out.insert(key.to_string(), Value::String(s.clone()));
        }
    }
    Some(out)
}

/// Empty four-section map (`emptySections`).
pub fn empty_sections_json() -> Value {
    json!({
        "calls": { "total": 0, "unknownTotal": 0, "rows": [], "nextOffset": null },
        "calledBy": { "total": 0, "unknownTotal": 0, "rows": [], "nextOffset": null },
        "runsOn": { "total": 0, "unknownTotal": 0, "rows": [], "nextOffset": null },
        "related": { "total": 0, "unknownTotal": 0, "rows": [], "nextOffset": null },
    })
}

/// Empty Service Map response envelope.
pub fn empty_service_map_response(
    range_start: DateTime<Utc>,
    generated_at: DateTime<Utc>,
) -> Value {
    json!({
        "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
        "rangeStart": iso_ms(range_start),
        "generatedAt": iso_ms(generated_at),
        "entities": [],
        "dependencies": [],
        "runsOn": [],
        "entityTruncation": null,
        "dependencyTruncation": null,
    })
}

/// Empty Infrastructure response envelope.
pub fn empty_infrastructure_response(
    range_start: DateTime<Utc>,
    generated_at: DateTime<Utc>,
) -> Value {
    json!({
        "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
        "rangeStart": iso_ms(range_start),
        "generatedAt": iso_ms(generated_at),
        "nodes": [],
        "services": [],
        "placements": [],
        "dependencies": [],
        "dependencyTruncation": null,
        "collections": [],
        "totals": { "resources": 0, "activeResources": 0 },
        "truncation": null,
    })
}

// ============================================================================
// Pure In-Memory Evaluation Engine (`InMemoryPlatformStore` + unit tests)
// ============================================================================

/// Returns `true` if `item` counts as active for `range_start` (`activeSql`).
pub fn is_entity_active(item: &TopologyInventoryItemRecord, range_start: DateTime<Utc>) -> bool {
    if !item.source.is_empty() && item.source != ENTITY_SOURCE_DISCOVERED {
        return true;
    }
    match item.last_seen_at {
        None => true,
        Some(ts) => ts >= range_start,
    }
}

/// Picks the winning live row per `entity_key` (`createdAt ASC, _id DESC`).
fn live_winners_by_key<'a>(
    items: &'a [TopologyInventoryItemRecord],
    project_id: &str,
) -> HashMap<&'a str, &'a TopologyInventoryItemRecord> {
    let mut winners: HashMap<&'a str, &'a TopologyInventoryItemRecord> = HashMap::new();
    for item in items {
        if item.project_id != project_id || item.is_archived {
            continue;
        }
        winners
            .entry(item.entity_key.as_str())
            .and_modify(|current| {
                let candidate_better = item.created_at < current.created_at
                    || (item.created_at == current.created_at && item.id > current.id);
                if candidate_better {
                    *current = item;
                }
            })
            .or_insert(item);
    }
    winners
}

fn lean_entity_json(item: &TopologyInventoryItemRecord) -> Map<String, Value> {
    let mut obj = Map::new();
    obj.insert("key".to_string(), Value::String(item.entity_key.clone()));
    obj.insert("type".to_string(), Value::String(item.entity_type.clone()));
    obj.insert(
        "name".to_string(),
        match &item.display_name {
            Some(name) => Value::String(name.clone()),
            None => Value::Null,
        },
    );
    obj.insert("source".to_string(), Value::String(item.source.clone()));
    obj.insert(
        "lastSeenAt".to_string(),
        match item.last_seen_at {
            Some(ts) => json!(ts.timestamp_millis()),
            None => Value::Null,
        },
    );
    obj
}

fn service_map_entity_json(item: &TopologyInventoryItemRecord) -> Value {
    let mut obj = lean_entity_json(item);
    if let Some(desc) = filter_service_map_string_bag(item.descriptive_attributes.as_ref()) {
        obj.insert("descriptiveAttributes".to_string(), Value::Object(desc));
    }
    if let Some(ident) = filter_service_map_string_bag(item.identifying_attributes.as_ref()) {
        obj.insert("identifyingAttributes".to_string(), Value::Object(ident));
    }
    Value::Object(obj)
}

fn matches_name_terms(display_name: Option<&str>, name_terms: &[String]) -> bool {
    if name_terms.is_empty() {
        return true;
    }
    let Some(name) = display_name else {
        return false;
    };
    let lower = name.to_lowercase();
    name_terms.iter().all(|term| lower.contains(term.as_str()))
}

/// Evaluates `POST /telemetry/topology/service-map` over in-memory inventory slices.
pub fn evaluate_service_map(
    items: &[TopologyInventoryItemRecord],
    relationships: &[TopologyInventoryRelationshipRecord],
    project_id: &str,
    range_start: DateTime<Utc>,
    generated_at: DateTime<Utc>,
) -> Value {
    let winners = live_winners_by_key(items, project_id);
    let mut services: Vec<&TopologyInventoryItemRecord> = winners
        .values()
        .copied()
        .filter(|item| item.entity_type == ENTITY_TYPE_SERVICE)
        .collect();
    services.sort_by(|a, b| a.entity_key.cmp(&b.entity_key));

    let total_services = services.len();
    if total_services == 0 {
        return empty_service_map_response(range_start, generated_at);
    }
    if services.len() > MAX_SERVICE_MAP_ENTITIES {
        services.truncate(MAX_SERVICE_MAP_ENTITIES);
    }
    let service_keys: HashSet<&str> = services.iter().map(|s| s.entity_key.as_str()).collect();

    let mut deps: Vec<&TopologyInventoryRelationshipRecord> = relationships
        .iter()
        .filter(|r| {
            r.project_id == project_id
                && r.relationship_type == REL_DEPENDS_ON
                && r.from_entity_key != r.to_entity_key
                && r.last_seen_at.is_some_and(|ts| ts >= range_start)
                && service_keys.contains(r.from_entity_key.as_str())
        })
        .collect();
    deps.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    let total_deps = deps.len();
    if deps.len() > MAX_SERVICE_MAP_DEPENDENCIES {
        deps.truncate(MAX_SERVICE_MAP_DEPENDENCIES);
    }
    let dependency_truncation = if total_deps > deps.len() {
        json!({ "shown": deps.len(), "total": total_deps })
    } else {
        Value::Null
    };

    let callee_keys: BTreeSet<&str> = deps
        .iter()
        .map(|d| d.to_entity_key.as_str())
        .filter(|k| !service_keys.contains(k))
        .collect();

    let mut callees: Vec<&TopologyInventoryItemRecord> = callee_keys
        .iter()
        .filter_map(|k| winners.get(k).copied())
        .filter(|item| item.entity_type != ENTITY_TYPE_SERVICE)
        .collect();
    callees.sort_by(|a, b| a.entity_key.cmp(&b.entity_key));
    let total_callees = callees.len();
    let remaining_cap = MAX_SERVICE_MAP_ENTITIES.saturating_sub(services.len());
    if callees.len() > remaining_cap {
        callees.truncate(remaining_cap);
    }

    let mut entities = Vec::with_capacity(services.len() + callees.len());
    for s in &services {
        entities.push(service_map_entity_json(s));
    }
    for c in &callees {
        entities.push(service_map_entity_json(c));
    }
    let entity_total = total_services + total_callees;
    let entity_truncation = if entity_total > entities.len() {
        json!({ "shown": entities.len(), "total": entity_total })
    } else {
        Value::Null
    };

    let mut distinct_placements: BTreeSet<(&str, &str)> = BTreeSet::new();
    for r in relationships {
        if r.project_id == project_id
            && r.last_seen_at.is_some_and(|ts| ts >= range_start)
            && is_placement_relationship_type(&r.relationship_type)
            && service_keys.contains(r.from_entity_key.as_str())
        {
            distinct_placements.insert((r.from_entity_key.as_str(), r.to_entity_key.as_str()));
        }
    }
    let mut runs_on_map: BTreeMap<(&str, &str), (usize, usize)> = BTreeMap::new();
    for (svc, target_key) in distinct_placements {
        if let Some(target) = winners.get(target_key) {
            let entry = runs_on_map
                .entry((svc, target.entity_type.as_str()))
                .or_insert((0, 0));
            entry.1 += 1;
            if is_entity_active(target, range_start) {
                entry.0 += 1;
            }
        }
    }
    let runs_on: Vec<Value> = runs_on_map
        .into_iter()
        .map(|((service, entity_type), (active, total))| {
            json!({
                "service": service,
                "type": entity_type,
                "active": active,
                "total": total,
            })
        })
        .collect();

    let dependencies: Vec<Value> = deps
        .iter()
        .map(|r| {
            json!({
                "from": r.from_entity_key,
                "to": r.to_entity_key,
                "callCount": r.call_count,
                "errorCount": r.error_count,
                "avgDurationMs": r.avg_duration_ms,
            })
        })
        .collect();

    json!({
        "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
        "rangeStart": iso_ms(range_start),
        "generatedAt": iso_ms(generated_at),
        "entities": entities,
        "dependencies": dependencies,
        "runsOn": runs_on,
        "entityTruncation": entity_truncation,
        "dependencyTruncation": dependency_truncation,
    })
}

/// Evaluates `POST /telemetry/topology/infrastructure` over in-memory inventory slices.
pub fn evaluate_infrastructure(
    items: &[TopologyInventoryItemRecord],
    relationships: &[TopologyInventoryRelationshipRecord],
    project_id: &str,
    range_start: DateTime<Utc>,
    generated_at: DateTime<Utc>,
) -> Value {
    let live_items: Vec<&TopologyInventoryItemRecord> = items
        .iter()
        .filter(|i| i.project_id == project_id && !i.is_archived)
        .collect();
    if live_items.is_empty() {
        return empty_infrastructure_response(range_start, generated_at);
    }

    // Type counts over live infrastructure rows (matches infrastructureTypeCountsStatement).
    type TypeCountStats = (usize, usize, Option<i64>, Option<i64>);
    let mut type_stats: BTreeMap<&str, TypeCountStats> = BTreeMap::new();
    for item in &live_items {
        if !is_topology_infrastructure_type(&item.entity_type) {
            continue;
        }
        let active = is_entity_active(item, range_start);
        let ts = item.last_seen_at.map(|d| d.timestamp_millis());
        let entry = type_stats
            .entry(item.entity_type.as_str())
            .or_insert((0, 0, None, None));
        entry.0 += 1;
        if let Some(t) = ts {
            entry.2 = Some(entry.2.map_or(t, |cur| cur.max(t)));
        }
        if active {
            entry.1 += 1;
            if let Some(t) = ts {
                entry.3 = Some(entry.3.map_or(t, |cur| cur.max(t)));
            }
        }
    }

    let mut collected_types: HashSet<&str> = HashSet::new();
    let mut collections: Vec<Value> = Vec::new();
    let mut collection_total_resources: usize = 0;
    let mut collection_active_resources: usize = 0;
    for (entity_type, (total, active, last_seen, active_last_seen)) in &type_stats {
        if is_flat_infrastructure_type(entity_type) && *total > INLINE_FLAT_ITEMS_PER_TYPE {
            collected_types.insert(entity_type);
            collection_total_resources += *total;
            collection_active_resources += *active;
            collections.push(json!({
                "type": entity_type,
                "total": total,
                "active": active,
                "lastSeenAt": last_seen,
                "activeLastSeenAt": active_last_seen,
            }));
        }
    }

    let winners = live_winners_by_key(items, project_id);

    let mut all_nodes: Vec<&TopologyInventoryItemRecord> = winners
        .values()
        .copied()
        .filter(|i| {
            is_topology_infrastructure_type(&i.entity_type)
                && !collected_types.contains(i.entity_type.as_str())
        })
        .collect();
    all_nodes.sort_by(|a, b| {
        a.entity_type
            .cmp(&b.entity_type)
            .then_with(|| a.entity_key.cmp(&b.entity_key))
    });

    let total_nodes = all_nodes.len();
    let total_active_nodes = all_nodes
        .iter()
        .filter(|n| is_entity_active(n, range_start))
        .count();

    let node_by_key_all: HashMap<&str, (&TopologyInventoryItemRecord, bool)> = all_nodes
        .iter()
        .map(|n| {
            (
                n.entity_key.as_str(),
                (*n, is_entity_active(n, range_start)),
            )
        })
        .collect();

    // Compute best parent & best active parent across ALL nodes (matching SQL `nodes` CTE).
    let mut best_parent: HashMap<&str, (i32, i32, &str, &str, bool)> = HashMap::new();
    let mut best_active_parent: HashMap<&str, (i32, i32, &str, &str)> = HashMap::new();
    for r in relationships {
        if r.project_id != project_id
            || r.from_entity_key == r.to_entity_key
            || !r.last_seen_at.is_some_and(|ts| ts >= range_start)
        {
            continue;
        }
        let Some(priority) = nesting_relationship_priority(&r.relationship_type) else {
            continue;
        };
        let Some(&(child, _)) = node_by_key_all.get(r.from_entity_key.as_str()) else {
            continue;
        };
        if !is_nestable_child_type(&child.entity_type) {
            continue;
        }
        let Some(&(parent, parent_active)) = node_by_key_all.get(r.to_entity_key.as_str()) else {
            continue;
        };
        let Some(specificity) = container_specificity(&parent.entity_type) else {
            continue;
        };
        let child_key = child.entity_key.as_str();
        let parent_key = parent.entity_key.as_str();
        let via = r.relationship_type.as_str();

        best_parent
            .entry(child_key)
            .and_modify(|cur| {
                let better =
                    (priority, specificity, Reverse(parent_key)) > (cur.0, cur.1, Reverse(cur.2));
                if better {
                    *cur = (priority, specificity, parent_key, via, parent_active);
                }
            })
            .or_insert((priority, specificity, parent_key, via, parent_active));

        if parent_active {
            best_active_parent
                .entry(child_key)
                .and_modify(|cur| {
                    let better = (priority, specificity, Reverse(parent_key))
                        > (cur.0, cur.1, Reverse(cur.2));
                    if better {
                        *cur = (priority, specificity, parent_key, via);
                    }
                })
                .or_insert((priority, specificity, parent_key, via));
        }
    }

    let shipped_nodes = if all_nodes.len() > MAX_INFRASTRUCTURE_NODES {
        &all_nodes[..MAX_INFRASTRUCTURE_NODES]
    } else {
        &all_nodes[..]
    };
    let node_index_by_key: HashMap<&str, usize> = shipped_nodes
        .iter()
        .enumerate()
        .map(|(idx, n)| (n.entity_key.as_str(), idx))
        .collect();

    let nodes_json: Vec<Value> = shipped_nodes
        .iter()
        .map(|n| {
            let mut obj = lean_entity_json(n);
            if let Some(&(_, _, parent_key, via, parent_active)) =
                best_parent.get(n.entity_key.as_str())
            {
                if let Some(&parent_idx) = node_index_by_key.get(parent_key) {
                    obj.insert("parent".to_string(), json!(parent_idx));
                    obj.insert("parentVia".to_string(), Value::String(via.to_string()));
                    if !parent_active {
                        match best_active_parent.get(n.entity_key.as_str()).and_then(
                            |&(_, _, ak, av)| node_index_by_key.get(ak).map(|&idx| (idx, av)),
                        ) {
                            Some((active_idx, active_via)) => {
                                obj.insert("activeParent".to_string(), json!(active_idx));
                                obj.insert(
                                    "activeParentVia".to_string(),
                                    Value::String(active_via.to_string()),
                                );
                            }
                            None => {
                                obj.insert("activeParent".to_string(), json!(-1));
                            }
                        }
                    }
                }
            }
            Value::Object(obj)
        })
        .collect();

    let truncation = if total_nodes > shipped_nodes.len() {
        json!({ "shown": shipped_nodes.len(), "total": total_nodes })
    } else {
        Value::Null
    };

    let mut services: Vec<&TopologyInventoryItemRecord> = winners
        .values()
        .copied()
        .filter(|i| i.entity_type == ENTITY_TYPE_SERVICE)
        .collect();
    services.sort_by(|a, b| a.entity_key.cmp(&b.entity_key));

    let services_json: Vec<Value> = services
        .iter()
        .map(|s| {
            json!({
                "key": s.entity_key,
                "name": s.display_name,
            })
        })
        .collect();

    let mut placements: Vec<[usize; 2]> = Vec::new();
    let mut infra_deps: Vec<Value> = Vec::new();
    let mut dependency_truncation = Value::Null;

    if !services.is_empty() && !shipped_nodes.is_empty() {
        let service_index_by_key: HashMap<&str, usize> = services
            .iter()
            .enumerate()
            .map(|(idx, s)| (s.entity_key.as_str(), idx))
            .collect();

        let mut placement_set: BTreeSet<(usize, usize)> = BTreeSet::new();
        for r in relationships {
            if r.project_id == project_id
                && r.last_seen_at.is_some_and(|ts| ts >= range_start)
                && is_placement_relationship_type(&r.relationship_type)
            {
                if let (Some(&svc_idx), Some(&node_idx)) = (
                    service_index_by_key.get(r.from_entity_key.as_str()),
                    node_index_by_key.get(r.to_entity_key.as_str()),
                ) {
                    placement_set.insert((svc_idx, node_idx));
                }
            }
        }
        placements = placement_set.into_iter().map(|(s, n)| [s, n]).collect();

        let placed_service_indexes: BTreeSet<usize> = placements.iter().map(|p| p[0]).collect();
        if placed_service_indexes.len() >= 2 {
            let placed_keys: HashSet<&str> = placed_service_indexes
                .iter()
                .filter_map(|&idx| services.get(idx).map(|s| s.entity_key.as_str()))
                .collect();
            let mut dep_rows: Vec<&TopologyInventoryRelationshipRecord> = relationships
                .iter()
                .filter(|r| {
                    r.project_id == project_id
                        && r.relationship_type == REL_DEPENDS_ON
                        && r.from_entity_key != r.to_entity_key
                        && r.last_seen_at.is_some_and(|ts| ts >= range_start)
                        && placed_keys.contains(r.from_entity_key.as_str())
                        && placed_keys.contains(r.to_entity_key.as_str())
                })
                .collect();
            dep_rows.sort_by(|a, b| {
                b.created_at
                    .cmp(&a.created_at)
                    .then_with(|| a.id.cmp(&b.id))
            });
            let total_dep_rows = dep_rows.len();
            if dep_rows.len() > MAX_SERVICE_MAP_DEPENDENCIES {
                dep_rows.truncate(MAX_SERVICE_MAP_DEPENDENCIES);
            }
            if total_dep_rows > dep_rows.len() {
                dependency_truncation = json!({
                    "shown": dep_rows.len(),
                    "total": total_dep_rows,
                });
            }
            type InfraDepEdge = (usize, usize, Option<i64>, Option<i64>, Option<i64>);
            let mut mapped: Vec<InfraDepEdge> = Vec::new();
            for r in dep_rows {
                if let (Some(&from), Some(&to)) = (
                    service_index_by_key.get(r.from_entity_key.as_str()),
                    service_index_by_key.get(r.to_entity_key.as_str()),
                ) {
                    if from != to {
                        mapped.push((from, to, r.call_count, r.error_count, r.avg_duration_ms));
                    }
                }
            }
            mapped.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            infra_deps = mapped
                .into_iter()
                .map(|(from, to, call_count, error_count, avg_duration_ms)| {
                    json!({
                        "from": from,
                        "to": to,
                        "callCount": call_count,
                        "errorCount": error_count,
                        "avgDurationMs": avg_duration_ms,
                    })
                })
                .collect();
        }
    }

    json!({
        "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
        "rangeStart": iso_ms(range_start),
        "generatedAt": iso_ms(generated_at),
        "nodes": nodes_json,
        "services": services_json,
        "placements": placements,
        "dependencies": infra_deps,
        "dependencyTruncation": dependency_truncation,
        "collections": collections,
        "totals": {
            "resources": total_nodes + collection_total_resources,
            "activeResources": total_active_nodes + collection_active_resources,
        },
        "truncation": truncation,
    })
}

/// Evaluates `POST /telemetry/topology/infrastructure/collection` over in-memory items.
pub fn evaluate_collection_page(
    items: &[TopologyInventoryItemRecord],
    project_id: &str,
    req: &TopologyCollectionRequest,
    generated_at: DateTime<Utc>,
) -> Value {
    let mut matching: Vec<&TopologyInventoryItemRecord> = items
        .iter()
        .filter(|i| {
            i.project_id == project_id
                && !i.is_archived
                && i.entity_type == req.entity_type
                && (req.include_inactive || is_entity_active(i, req.range_start))
                && matches_name_terms(i.display_name.as_deref(), &req.name_terms)
        })
        .collect();
    let total = matching.len();
    matching.sort_by(|a, b| {
        let an = a.display_name.as_deref().unwrap_or("");
        let bn = b.display_name.as_deref().unwrap_or("");
        an.cmp(bn).then_with(|| a.entity_key.cmp(&b.entity_key))
    });

    let after_cursor: Vec<&TopologyInventoryItemRecord> = match &req.cursor {
        Some(cursor) => matching
            .into_iter()
            .filter(|i| {
                let name = i.display_name.as_deref().unwrap_or("");
                name > cursor.name.as_str()
                    || (name == cursor.name.as_str() && i.entity_key.as_str() > cursor.key.as_str())
            })
            .collect(),
        None => matching,
    };

    let has_more = after_cursor.len() > req.limit;
    let page_slice = if has_more {
        &after_cursor[..req.limit]
    } else {
        &after_cursor[..]
    };
    let items_json: Vec<Value> = page_slice
        .iter()
        .map(|i| Value::Object(lean_entity_json(i)))
        .collect();
    let next_cursor = if has_more {
        page_slice.last().map(|last| {
            json!({
                "name": last.display_name.as_deref().unwrap_or(""),
                "key": last.entity_key,
            })
        })
    } else {
        None
    };

    json!({
        "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
        "rangeStart": iso_ms(req.range_start),
        "generatedAt": iso_ms(generated_at),
        "entityType": req.entity_type,
        "total": total,
        "items": items_json,
        "nextCursor": next_cursor,
    })
}

/// Evaluates `POST /telemetry/topology/infrastructure/collection-search` over in-memory items.
pub fn evaluate_collection_search(
    items: &[TopologyInventoryItemRecord],
    project_id: &str,
    req: &TopologyCollectionSearchRequest,
    generated_at: DateTime<Utc>,
) -> Value {
    let mut matches = Vec::new();
    for entry in &req.types {
        let count = items
            .iter()
            .filter(|i| {
                i.project_id == project_id
                    && !i.is_archived
                    && i.entity_type == entry.entity_type
                    && (req.include_inactive || is_entity_active(i, req.range_start))
                    && matches_name_terms(i.display_name.as_deref(), &entry.name_terms)
            })
            .count();
        if count > 0 {
            matches.push(json!({
                "entityType": entry.entity_type,
                "count": count,
            }));
        }
    }
    json!({
        "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
        "rangeStart": iso_ms(req.range_start),
        "generatedAt": iso_ms(generated_at),
        "matches": matches,
    })
}

struct ClassifiedConnection<'a> {
    relationship_type: &'a str,
    direction: &'static str,
    other_key: &'a str,
    other_known: bool,
    other_id: Option<&'a str>,
    other_name: Option<&'a str>,
    other_type: Option<&'a str>,
    call_count: Option<i64>,
    error_count: Option<i64>,
    avg_duration_ms: Option<i64>,
    last_seen_at: Option<i64>,
    label: &'a str,
}

enum EntitySectionWindow {
    Top,
    Page(TopologyConnectionsPage),
}

fn cmp_scan_order(
    a: &TopologyInventoryRelationshipRecord,
    b: &TopologyInventoryRelationshipRecord,
) -> Ordering {
    // Postgres `ORDER BY "lastSeenAt" DESC, "_id" ASC`: DESC puts NULLS FIRST.
    a.last_seen_at
        .is_some()
        .cmp(&b.last_seen_at.is_some())
        .then_with(|| b.last_seen_at.cmp(&a.last_seen_at))
        .then_with(|| a.id.cmp(&b.id))
}

fn evaluate_entity_core(
    items: &[TopologyInventoryItemRecord],
    relationships: &[TopologyInventoryRelationshipRecord],
    project_id: &str,
    target: &TopologyEntityTarget,
    range_start: Option<DateTime<Utc>>,
    window: EntitySectionWindow,
) -> (Option<Value>, Value, bool) {
    let all_time = range_start.is_none();

    // Find entity (matching entityStatement ordering).
    let mut entity_candidates: Vec<&TopologyInventoryItemRecord> = items
        .iter()
        .filter(|i| {
            i.project_id == project_id
                && i.entity_key == target.entity_key
                && (all_time || !i.is_archived)
        })
        .collect();
    if entity_candidates.is_empty() {
        return (None, empty_sections_json(), false);
    }
    entity_candidates.sort_by(|a, b| {
        let a_match = target
            .entity_type
            .as_deref()
            .is_some_and(|t| a.entity_type == t);
        let b_match = target
            .entity_type
            .as_deref()
            .is_some_and(|t| b.entity_type == t);
        b_match
            .cmp(&a_match)
            .then_with(|| {
                if all_time {
                    a.is_archived.cmp(&b.is_archived)
                } else {
                    Ordering::Equal
                }
            })
            .then_with(|| a.created_at.cmp(&b.created_at))
            .then_with(|| b.id.cmp(&a.id))
    });
    let Some(&entity) = entity_candidates.first() else {
        return (None, empty_sections_json(), false);
    };

    let mut entity_obj = lean_entity_json(entity);
    entity_obj.insert("id".to_string(), Value::String(entity.id.clone()));
    entity_obj.insert(
        "firstSeenAt".to_string(),
        match entity.first_seen_at {
            Some(ts) => json!(ts.timestamp_millis()),
            None => Value::Null,
        },
    );
    entity_obj.insert(
        "resourceType".to_string(),
        match &entity.resource_type {
            Some(rt) => Value::String(rt.clone()),
            None => Value::Null,
        },
    );
    entity_obj.insert(
        "resourceId".to_string(),
        match &entity.resource_id {
            Some(rid) => Value::String(rid.clone()),
            None => Value::Null,
        },
    );
    entity_obj.insert(
        "identifyingAttributes".to_string(),
        match &entity.identifying_attributes {
            Some(map) => Value::Object(map.clone()),
            None => Value::Null,
        },
    );
    entity_obj.insert(
        "descriptiveAttributes".to_string(),
        match &entity.descriptive_attributes {
            Some(map) => Value::Object(map.clone()),
            None => Value::Null,
        },
    );

    let scan_limit = ENTITY_CONNECTION_SCAN_LIMIT + 1;
    let in_scope = |r: &&TopologyInventoryRelationshipRecord| -> bool {
        if r.project_id != project_id {
            return false;
        }
        match range_start {
            Some(start) => r.last_seen_at.is_some_and(|ts| ts >= start),
            None => true,
        }
    };

    let mut scan_out: Vec<&TopologyInventoryRelationshipRecord> = relationships
        .iter()
        .filter(|r| in_scope(r) && r.from_entity_key == entity.entity_key)
        .collect();
    scan_out.sort_by(|a, b| cmp_scan_order(a, b));
    if scan_out.len() > scan_limit {
        scan_out.truncate(scan_limit);
    }

    let remaining_scan = scan_limit.saturating_sub(scan_out.len());
    let mut scan_in: Vec<&TopologyInventoryRelationshipRecord> = relationships
        .iter()
        .filter(|r| {
            in_scope(r)
                && r.to_entity_key == entity.entity_key
                && r.from_entity_key != entity.entity_key
        })
        .collect();
    scan_in.sort_by(|a, b| cmp_scan_order(a, b));
    if scan_in.len() > remaining_scan {
        scan_in.truncate(remaining_scan);
    }

    let scanned = scan_out.len() + scan_in.len();
    let is_scan_limited = scanned > ENTITY_CONNECTION_SCAN_LIMIT;

    // Build `others` winner lookup for the keys in `scan`.
    let mut other_keys: HashSet<&str> = HashSet::new();
    for r in &scan_out {
        other_keys.insert(r.to_entity_key.as_str());
    }
    for r in &scan_in {
        other_keys.insert(r.from_entity_key.as_str());
    }
    let mut others: HashMap<&str, &TopologyInventoryItemRecord> = HashMap::new();
    for item in items {
        if item.project_id != project_id
            || (!all_time && item.is_archived)
            || !other_keys.contains(item.entity_key.as_str())
        {
            continue;
        }
        others
            .entry(item.entity_key.as_str())
            .and_modify(|cur| {
                let better = if all_time && item.is_archived != cur.is_archived {
                    !item.is_archived
                } else {
                    item.created_at < cur.created_at
                        || (item.created_at == cur.created_at && item.id > cur.id)
                };
                if better {
                    *cur = item;
                }
            })
            .or_insert(item);
    }

    let is_service = entity.entity_type == ENTITY_TYPE_SERVICE;
    let classify = |r: &TopologyInventoryRelationshipRecord,
                    direction: &'static str|
     -> TopologyConnectionSection {
        if r.relationship_type == REL_DEPENDS_ON && direction == "out" {
            TopologyConnectionSection::Calls
        } else if r.relationship_type == REL_DEPENDS_ON {
            TopologyConnectionSection::CalledBy
        } else if direction == "out"
            && is_service
            && is_placement_relationship_type(&r.relationship_type)
        {
            TopologyConnectionSection::RunsOn
        } else {
            TopologyConnectionSection::Related
        }
    };

    let mut by_section: HashMap<TopologyConnectionSection, Vec<ClassifiedConnection<'_>>> =
        HashMap::new();
    for section in TopologyConnectionSection::ALL {
        by_section.insert(section, Vec::new());
    }

    for (r, direction, other_key) in scan_out
        .into_iter()
        .map(|r| (r, "out", r.to_entity_key.as_str()))
        .chain(
            scan_in
                .into_iter()
                .map(|r| (r, "in", r.from_entity_key.as_str())),
        )
    {
        let other = others.get(other_key).copied();
        let other_known = other.is_some();
        let other_name = other.and_then(|o| o.display_name.as_deref());
        let label = match other_name {
            Some(name) if !name.is_empty() => name,
            _ if other_known => UNNAMED_RESOURCE_LABEL,
            _ => UNDISCOVERED_RESOURCE_LABEL,
        };
        let section = classify(r, direction);
        if let Some(bucket) = by_section.get_mut(&section) {
            bucket.push(ClassifiedConnection {
                relationship_type: r.relationship_type.as_str(),
                direction,
                other_key,
                other_known,
                other_id: other.map(|o| o.id.as_str()),
                other_name,
                other_type: other.map(|o| o.entity_type.as_str()),
                call_count: r.call_count,
                error_count: r.error_count,
                avg_duration_ms: r.avg_duration_ms,
                last_seen_at: r.last_seen_at.map(|ts| ts.timestamp_millis()),
                label,
            });
        }
    }

    let mut sections_obj = Map::new();
    for section in TopologyConnectionSection::ALL {
        let mut bucket = by_section.remove(&section).unwrap_or_default();
        bucket.sort_by(|a, b| {
            let primary = match section {
                TopologyConnectionSection::Calls | TopologyConnectionSection::CalledBy => {
                    // callCount DESC NULLS LAST
                    b.call_count
                        .is_some()
                        .cmp(&a.call_count.is_some())
                        .then_with(|| b.call_count.cmp(&a.call_count))
                }
                TopologyConnectionSection::RunsOn | TopologyConnectionSection::Related => {
                    // otherKnown DESC
                    b.other_known.cmp(&a.other_known)
                }
            };
            primary
                .then_with(|| a.label.cmp(b.label))
                .then_with(|| a.other_key.cmp(b.other_key))
                .then_with(|| a.relationship_type.cmp(b.relationship_type))
                .then_with(|| a.direction.cmp(b.direction))
        });

        let total = bucket.len();
        let unknown_total = bucket.iter().filter(|c| !c.other_known).count();
        let (offset, slice): (usize, &[ClassifiedConnection<'_>]) = match window {
            EntitySectionWindow::Top => {
                let cap = section.default_rows().min(total);
                (0, &bucket[..cap])
            }
            EntitySectionWindow::Page(page) => {
                if page.section == section && page.offset < total {
                    let end = (page.offset + page.limit).min(total);
                    (page.offset, &bucket[page.offset..end])
                } else {
                    (page.offset, &[])
                }
            }
        };

        let rows: Vec<Value> = slice
            .iter()
            .map(|c| {
                let mut row = Map::new();
                row.insert(
                    "relationshipType".to_string(),
                    Value::String(c.relationship_type.to_string()),
                );
                row.insert(
                    "direction".to_string(),
                    Value::String(c.direction.to_string()),
                );
                row.insert(
                    "otherKey".to_string(),
                    Value::String(c.other_key.to_string()),
                );
                row.insert("otherKnown".to_string(), Value::Bool(c.other_known));
                if all_time {
                    row.insert(
                        "otherId".to_string(),
                        match c.other_id {
                            Some(id) => Value::String(id.to_string()),
                            None => Value::Null,
                        },
                    );
                }
                row.insert(
                    "otherName".to_string(),
                    match c.other_name {
                        Some(n) => Value::String(n.to_string()),
                        None => Value::Null,
                    },
                );
                row.insert(
                    "otherType".to_string(),
                    match c.other_type {
                        Some(t) => Value::String(t.to_string()),
                        None => Value::Null,
                    },
                );
                row.insert("callCount".to_string(), json!(c.call_count));
                row.insert("errorCount".to_string(), json!(c.error_count));
                row.insert("avgDurationMs".to_string(), json!(c.avg_duration_ms));
                row.insert("lastSeenAt".to_string(), json!(c.last_seen_at));
                Value::Object(row)
            })
            .collect();

        let reached = offset + rows.len();
        let next_offset = if !rows.is_empty() && reached < total {
            json!(reached)
        } else {
            Value::Null
        };

        sections_obj.insert(
            section.as_str().to_string(),
            json!({
                "total": total,
                "unknownTotal": unknown_total,
                "rows": rows,
                "nextOffset": next_offset,
            }),
        );
    }

    (
        Some(Value::Object(entity_obj)),
        Value::Object(sections_obj),
        is_scan_limited,
    )
}

/// Evaluates `POST /telemetry/topology/entity` over in-memory inventory slices.
pub fn evaluate_entity(
    items: &[TopologyInventoryItemRecord],
    relationships: &[TopologyInventoryRelationshipRecord],
    project_id: &str,
    req: &TopologyEntityRequest,
    generated_at: DateTime<Utc>,
) -> Value {
    let (entity, sections, is_scan_limited) = evaluate_entity_core(
        items,
        relationships,
        project_id,
        &req.target,
        Some(req.range_start),
        EntitySectionWindow::Top,
    );
    json!({
        "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
        "rangeStart": iso_ms(req.range_start),
        "generatedAt": iso_ms(generated_at),
        "entity": entity,
        "sections": sections,
        "isScanLimited": is_scan_limited,
    })
}

/// Evaluates `POST /telemetry/topology/entity/connections` over in-memory inventory slices.
pub fn evaluate_entity_connections(
    items: &[TopologyInventoryItemRecord],
    relationships: &[TopologyInventoryRelationshipRecord],
    project_id: &str,
    req: &TopologyEntityConnectionsRequest,
    generated_at: DateTime<Utc>,
) -> Value {
    let (_, sections, is_scan_limited) = evaluate_entity_core(
        items,
        relationships,
        project_id,
        &req.target,
        Some(req.range_start),
        EntitySectionWindow::Page(req.page),
    );
    let connections = sections
        .get(req.page.section.as_str())
        .cloned()
        .unwrap_or_else(
            || json!({ "total": 0, "unknownTotal": 0, "rows": [], "nextOffset": null }),
        );
    json!({
        "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
        "rangeStart": iso_ms(req.range_start),
        "generatedAt": iso_ms(generated_at),
        "section": req.page.section.as_str(),
        "connections": connections,
        "isScanLimited": is_scan_limited,
    })
}

/// Evaluates `POST /telemetry/topology/entity/all-time` over in-memory inventory slices.
pub fn evaluate_entity_all_time(
    items: &[TopologyInventoryItemRecord],
    relationships: &[TopologyInventoryRelationshipRecord],
    project_id: &str,
    req: &TopologyEntityAllTimeRequest,
    generated_at: DateTime<Utc>,
) -> Value {
    let (entity, sections, is_scan_limited) = evaluate_entity_core(
        items,
        relationships,
        project_id,
        req,
        None,
        EntitySectionWindow::Top,
    );
    json!({
        "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
        "generatedAt": iso_ms(generated_at),
        "entity": entity,
        "sections": sections,
        "isScanLimited": is_scan_limited,
    })
}

/// Evaluates `POST /telemetry/topology/entity/all-time/connections` over in-memory inventory slices.
pub fn evaluate_entity_all_time_connections(
    items: &[TopologyInventoryItemRecord],
    relationships: &[TopologyInventoryRelationshipRecord],
    project_id: &str,
    req: &TopologyEntityAllTimeConnectionsRequest,
    generated_at: DateTime<Utc>,
) -> Value {
    let (_, sections, is_scan_limited) = evaluate_entity_core(
        items,
        relationships,
        project_id,
        &req.target,
        None,
        EntitySectionWindow::Page(req.page),
    );
    let connections = sections
        .get(req.page.section.as_str())
        .cloned()
        .unwrap_or_else(
            || json!({ "total": 0, "unknownTotal": 0, "rows": [], "nextOffset": null }),
        );
    json!({
        "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
        "generatedAt": iso_ms(generated_at),
        "section": req.page.section.as_str(),
        "connections": connections,
        "isScanLimited": is_scan_limited,
    })
}

// ============================================================================
// Axum Handlers (`POST /api/telemetry/topology/*`)
// ============================================================================

fn thrown_bad_data(message: impl Into<String>) -> Response {
    PlatformError::Thrown {
        code: ExceptionCode::BadDataException,
        message: message.into(),
    }
    .into_response()
}

fn authorize_and_parse_body(
    auth: &Unserved,
    headers: &RequestHeaders,
    body: &Bytes,
) -> Result<(String, Value), Response> {
    if let Some(refused) = auth.refuse_caller(headers, &Value::Null) {
        return Err(refused);
    }
    let props = headers.props().map_err(|refused| refused.into_response())?;
    let Some(project_id) = props.normalized_tenant_id() else {
        return Err(thrown_bad_data(
            "Project ID is required. Please pass the project ID in the 'tenantid' header.",
        ));
    };
    let parsed_body = if body.is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_slice::<Value>(body)
            .map_err(|_| thrown_bad_data("body must be a JSON object"))?
    };
    Ok((project_id, parsed_body))
}

fn json_ok_or_error(result: Result<Value, PlatformError>) -> Response {
    match result {
        Ok(payload) => (StatusCode::OK, Json(payload)).into_response(),
        Err(err) => err.into_response(),
    }
}

/// `POST /telemetry/topology/service-map`.
pub async fn post_service_map(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let (project_id, parsed_body) =
        match authorize_and_parse_body(&TOPOLOGY_MAP_AUTH, &headers, &body) {
            Ok(ok) => ok,
            Err(resp) => return resp,
        };
    let now = state.config.now();
    let req = match parse_map_request(&parsed_body, now) {
        Ok(req) => req,
        Err(msg) => return thrown_bad_data(msg),
    };
    json_ok_or_error(
        state
            .store
            .topology_service_map(&project_id, req.range_start, now)
            .await,
    )
}

/// `POST /telemetry/topology/infrastructure`.
pub async fn post_infrastructure(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let (project_id, parsed_body) =
        match authorize_and_parse_body(&TOPOLOGY_MAP_AUTH, &headers, &body) {
            Ok(ok) => ok,
            Err(resp) => return resp,
        };
    let now = state.config.now();
    let req = match parse_map_request(&parsed_body, now) {
        Ok(req) => req,
        Err(msg) => return thrown_bad_data(msg),
    };
    json_ok_or_error(
        state
            .store
            .topology_infrastructure(&project_id, req.range_start, now)
            .await,
    )
}

/// `POST /telemetry/topology/infrastructure/collection`.
pub async fn post_infrastructure_collection(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let (project_id, parsed_body) =
        match authorize_and_parse_body(&TOPOLOGY_ITEMS_AUTH, &headers, &body) {
            Ok(ok) => ok,
            Err(resp) => return resp,
        };
    let now = state.config.now();
    let req = match parse_collection_request(&parsed_body, now) {
        Ok(req) => req,
        Err(msg) => return thrown_bad_data(msg),
    };
    json_ok_or_error(
        state
            .store
            .topology_collection_page(&project_id, &req, now)
            .await,
    )
}

/// `POST /telemetry/topology/infrastructure/collection-search`.
pub async fn post_infrastructure_collection_search(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let (project_id, parsed_body) =
        match authorize_and_parse_body(&TOPOLOGY_ITEMS_AUTH, &headers, &body) {
            Ok(ok) => ok,
            Err(resp) => return resp,
        };
    let now = state.config.now();
    let req = match parse_collection_search_request(&parsed_body, now) {
        Ok(req) => req,
        Err(msg) => return thrown_bad_data(msg),
    };
    json_ok_or_error(
        state
            .store
            .topology_collection_search(&project_id, &req, now)
            .await,
    )
}

/// `POST /telemetry/topology/entity`.
pub async fn post_entity(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let (project_id, parsed_body) =
        match authorize_and_parse_body(&TOPOLOGY_MAP_AUTH, &headers, &body) {
            Ok(ok) => ok,
            Err(resp) => return resp,
        };
    let now = state.config.now();
    let req = match parse_entity_request(&parsed_body, now) {
        Ok(req) => req,
        Err(msg) => return thrown_bad_data(msg),
    };
    json_ok_or_error(state.store.topology_entity(&project_id, &req, now).await)
}

/// `POST /telemetry/topology/entity/connections`.
pub async fn post_entity_connections(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let (project_id, parsed_body) =
        match authorize_and_parse_body(&TOPOLOGY_MAP_AUTH, &headers, &body) {
            Ok(ok) => ok,
            Err(resp) => return resp,
        };
    let now = state.config.now();
    let req = match parse_entity_connections_request(&parsed_body, now) {
        Ok(req) => req,
        Err(msg) => return thrown_bad_data(msg),
    };
    json_ok_or_error(
        state
            .store
            .topology_entity_connections(&project_id, &req, now)
            .await,
    )
}

/// `POST /telemetry/topology/entity/all-time`.
pub async fn post_entity_all_time(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let (project_id, parsed_body) =
        match authorize_and_parse_body(&TOPOLOGY_MAP_AUTH, &headers, &body) {
            Ok(ok) => ok,
            Err(resp) => return resp,
        };
    let now = state.config.now();
    let req = match parse_entity_all_time_request(&parsed_body) {
        Ok(req) => req,
        Err(msg) => return thrown_bad_data(msg),
    };
    json_ok_or_error(
        state
            .store
            .topology_entity_all_time(&project_id, &req, now)
            .await,
    )
}

/// `POST /telemetry/topology/entity/all-time/connections`.
pub async fn post_entity_all_time_connections(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let (project_id, parsed_body) =
        match authorize_and_parse_body(&TOPOLOGY_MAP_AUTH, &headers, &body) {
            Ok(ok) => ok,
            Err(resp) => return resp,
        };
    let now = state.config.now();
    let req = match parse_entity_all_time_connections_request(&parsed_body) {
        Ok(req) => req,
        Err(msg) => return thrown_bad_data(msg),
    };
    json_ok_or_error(
        state
            .store
            .topology_entity_all_time_connections(&project_id, &req, now)
            .await,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn utc(iso: &str) -> Result<DateTime<Utc>, String> {
        parse_iso_datetime_strict(iso).map_err(str::to_string)
    }

    #[test]
    fn parse_iso_datetime_accepts_minute_and_offset_variants() -> Result<(), String> {
        let a = parse_iso_datetime_strict("2026-05-01T12:34Z")?;
        let b = parse_iso_datetime_strict("2026-05-01T12:34:00.000Z")?;
        let c = parse_iso_datetime_strict("2026-05-01T14:34:00+0200")?;
        assert_eq!(a, b);
        assert_eq!(a, c);
        assert!(parse_iso_datetime_strict("2026-05-01").is_err());
        assert!(parse_iso_datetime_strict("2026-02-31T00:00:00Z").is_err());
        assert!(parse_iso_datetime_strict("not-a-date").is_err());
        Ok(())
    }

    #[test]
    fn map_request_floors_and_clamps_range_start() -> Result<(), String> {
        let now = utc("2026-06-01T10:15:42.500Z")?;
        let parsed = parse_map_request(
            &json!({ "rangeStart": "2026-06-01T09:15:59.999Z", "fresh": true }),
            now,
        )?;
        assert_eq!(iso_ms(parsed.range_start), "2026-06-01T09:15:00.000Z");
        assert!(parsed.fresh);

        // Older than 400 days is clamped to the minute ceiling of now - 400d.
        let clamped = parse_map_request(&json!({ "rangeStart": "2020-01-01T00:00:00.000Z" }), now)?;
        let expected_min = now - Duration::days(MAX_MAP_RANGE_START_AGE_DAYS);
        assert!(clamped.range_start >= expected_min);
        assert_eq!(clamped.range_start.timestamp_millis() % 60_000, 0);

        // Future beyond 5 minutes is rejected.
        assert!(
            parse_map_request(&json!({ "rangeStart": "2026-06-01T10:30:00.000Z" }), now).is_err()
        );
        // Pre-1970 is rejected.
        assert!(
            parse_map_request(&json!({ "rangeStart": "1969-12-31T23:59:59.000Z" }), now).is_err()
        );
        // Non-boolean fresh is rejected.
        assert!(parse_map_request(
            &json!({ "rangeStart": "2026-06-01T09:00:00.000Z", "fresh": "yes" }),
            now
        )
        .is_err());
        Ok(())
    }

    #[test]
    fn type_classification_matches_topology_type_rules() {
        assert!(!is_topology_infrastructure_type("service"));
        assert!(!is_topology_infrastructure_type("database"));
        assert!(!is_topology_infrastructure_type("process"));
        assert!(is_structural_infrastructure_type("k8s.pod"));
        assert!(is_structural_infrastructure_type("host"));
        assert!(is_structural_infrastructure_type("vmware.vcenter"));
        assert!(!is_flat_infrastructure_type("k8s.pod"));
        assert!(is_flat_infrastructure_type("network.device"));
        assert!(is_flat_infrastructure_type("cloud.resource"));
        assert!(is_flat_infrastructure_type("custom.appliance"));
    }

    #[test]
    fn collection_request_rejects_structural_and_duplicate_search_types() -> Result<(), String> {
        let now = utc("2026-06-01T10:00:00.000Z")?;
        assert!(parse_collection_request(
            &json!({
                "rangeStart": "2026-06-01T09:00:00.000Z",
                "entityType": "k8s.pod",
                "includeInactive": false
            }),
            now
        )
        .is_err());

        let ok = parse_collection_request(
            &json!({
                "rangeStart": "2026-06-01T09:00:00.000Z",
                "entityType": "network.device",
                "includeInactive": true,
                "nameTerms": [" Core ", "SWITCH"]
            }),
            now,
        )?;
        assert_eq!(ok.name_terms, vec!["core", "switch"]);
        assert_eq!(ok.limit, COLLECTION_PAGE_SIZE_DEFAULT);

        assert!(parse_collection_search_request(
            &json!({
                "rangeStart": "2026-06-01T09:00:00.000Z",
                "includeInactive": false,
                "types": [
                    { "entityType": "network.device", "nameTerms": ["a"] },
                    { "entityType": "network.device", "nameTerms": ["b"] }
                ]
            }),
            now
        )
        .is_err());
        Ok(())
    }

    #[test]
    fn escape_like_term_escapes_wildcards_and_backslash() {
        assert_eq!(escape_like_term(r"a\b%c_d"), r"a\\b\%c\_d");
    }
}
