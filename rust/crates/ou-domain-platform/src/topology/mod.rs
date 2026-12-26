//! Topology API (`POST /api/telemetry/topology/*`): Service Map, Infrastructure,
//! Infrastructure collections & search, and Entity detail / connection drawers
//! (ranged and all-time).
//!
//! Matches the exact wire contract in `Common/Types/Topology/TopologyApi.ts`,
//! the type rules in `Common/Types/Topology/TopologyTypeRules.ts`, the request
//! validation in `Common/Server/Utils/Topology/TopologyRequest.ts`, and the
//! authorization checks in `BaseAPI/API/Topology.ts`. A process reads a few answers at a
//! time, and people who open the same map share one (`reads`).

mod evaluator;
mod reads;
mod routes;
#[cfg(test)]
mod tests;

pub use evaluator::*;
pub(crate) use reads::TopologyReads;
pub(crate) use routes::topology_routes;
pub use routes::*;

use crate::caller_guard::{CallerGuard, Check};
use crate::dashboards_integrations::{INVENTORY_ITEM_READ, INVENTORY_ITEM_RELATIONSHIP_READ};
use crate::state::PlatformStore;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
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

/// The minutes that a connection's figures are of: those that
/// `TelemetryEntity:ComputeServiceDependencies` counts, every ten minutes.
const CALLS_WINDOW_MINUTES: i64 = 15;

/// Since when a connection must have been counted for its figures to be those of the latest
/// minutes at `now`. One without calls is not counted again and keeps the figures of the last
/// minutes that had some, which the maps and their drawers do not show as the latest.
pub(crate) fn calls_counted_since(now: DateTime<Utc>) -> DateTime<Utc> {
    now - Duration::minutes(CALLS_WINDOW_MINUTES)
}

/// Fallback label for known resources without a display name (`UNNAMED_RESOURCE_LABEL`).
pub const UNNAMED_RESOURCE_LABEL: &str = "Unnamed resource";
/// Fallback label for unknown resources (`UNDISCOVERED_RESOURCE_LABEL`).
pub const UNDISCOVERED_RESOURCE_LABEL: &str = "Undiscovered resource";

/// `authorizeTopologyRead`'s refusal of a request across projects.
pub(super) const TOPOLOGY_ONE_PROJECT: &str = "Topology is read one project at a time.";

/// Authorization guard for routes reading both `InventoryItem` and `InventoryItemRelationship`.
pub(super) static TOPOLOGY_MAP_AUTH: CallerGuard = CallerGuard::thrown(&[
    Check::TenantScoped,
    Check::OneProjectAtATime(TOPOLOGY_ONE_PROJECT),
    Check::Reads(&INVENTORY_ITEM_READ),
    Check::Reads(&INVENTORY_ITEM_RELATIONSHIP_READ),
]);

/// Authorization guard for routes reading `InventoryItem` alone.
pub(super) static TOPOLOGY_ITEMS_AUTH: CallerGuard = CallerGuard::thrown(&[
    Check::TenantScoped,
    Check::OneProjectAtATime(TOPOLOGY_ONE_PROJECT),
    Check::Reads(&INVENTORY_ITEM_READ),
]);

/// The store whose Topology a caller is answered with: `None` for `store` itself, with every item
/// of the project's inventory, for who reads them all; else one that has the items they read.
/// Refused when they may read none.
pub(crate) fn store_for_reader(
    store: &dyn PlatformStore,
    service: &PgService,
    props: &InteractionProps,
) -> Result<Option<Arc<dyn PlatformStore>>, DbError> {
    let items = find_table("InventoryItem")
        .ok_or_else(|| DbError::Database("Unknown table: InventoryItem".to_string()))?;
    let Some(read) = service.read_condition(items, props)? else {
        return Ok(None);
    };
    match store.topology_for(read) {
        Some(theirs) => Ok(Some(theirs)),
        None => Err(DbError::Database(
            "This store has no Topology of some of the inventory's items.".to_string(),
        )),
    }
}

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

pub(super) fn as_object<'a>(
    value: &'a Value,
    field: &str,
) -> Result<&'a Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{field} must be a JSON object"))
}

pub(super) fn parse_range_start(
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

pub(super) fn parse_string(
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

pub(super) fn parse_optional_entity_type(value: Option<&Value>) -> Result<Option<String>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.is_empty() => Ok(None),
        other => parse_string(other, "entityType", MAX_ENTITY_TYPE_LENGTH, false).map(Some),
    }
}

pub(super) fn parse_collection_type(value: Option<&Value>, field: &str) -> Result<String, String> {
    let entity_type = parse_string(value, field, MAX_ENTITY_TYPE_LENGTH, false)?;
    if !is_flat_infrastructure_type(&entity_type) {
        return Err(format!(
            "{field} \"{entity_type}\" is not a flat infrastructure type"
        ));
    }
    Ok(entity_type)
}

pub(super) fn parse_boolean(value: Option<&Value>, field: &str) -> Result<bool, String> {
    value
        .and_then(Value::as_bool)
        .ok_or_else(|| format!("{field} must be a boolean"))
}

pub(super) fn parse_integer(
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

pub(super) fn parse_name_terms(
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

pub(super) fn parse_cursor(
    value: Option<&Value>,
) -> Result<Option<TopologyCollectionCursor>, String> {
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

pub(super) fn parse_entity_target(
    json: &Map<String, Value>,
) -> Result<TopologyEntityTarget, String> {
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

pub(super) fn parse_connections_page(
    json: &Map<String, Value>,
) -> Result<TopologyConnectionsPage, String> {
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
