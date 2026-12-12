//! Tenant scoping, RBAC, `@OwnedThrough` scope registry (all 17 owned-through
//! analytics models), `LlmConversationPrivacy` enforcement on `SpanItemV3`,
//! and `SnappedWindowCache` backed by `ou-cache`.

use base64::Engine as _;
use chrono::{DateTime, TimeZone, Utc};
use http::HeaderMap;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_ch::{parse_datetime_value, ParamOptions, Statement};
use ou_schema_ir::ChTableDescriptor;
use ou_wire::{ExceptionCode, HEADER_API_KEY, HEADER_MULTI_TENANT, HEADER_TENANT_ID};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

/// Sentinel resource ID matching zero rows when a caller's readable ID set is empty
/// (`TelemetryReadScopeUtil.NO_RESOURCE_ID`).
pub const NO_RESOURCE_ID: &str = "00000000-0000-0000-0000-000000000000";

/// Minimum aggregate cache TTL in seconds (`ANALYTICS_AGGREGATE_CACHE_TTL_SECONDS`).
pub const MIN_AGGREGATE_CACHE_TTL_SECS: u64 = 8;

/// Database operation type for RBAC and write-scope checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationKind {
    /// Read (`get-list`, `get-item`, `count`, `aggregate`, custom analytics reads).
    Read,
    /// Create (`POST /{path}`).
    Create,
    /// Update (`PUT /{path}/{id}`).
    Update,
    /// Delete (`DELETE /{path}/{id}`).
    Delete,
}

impl OperationKind {
    /// Returns `true` for Create, Update, or Delete.
    pub const fn is_write(self) -> bool {
        matches!(self, Self::Create | Self::Update | Self::Delete)
    }

    /// Lowercase operation label for error messages.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Create => "create",
            Self::Update => "update",
            Self::Delete => "delete",
        }
    }
}

/// Static `@OwnedThrough` descriptor for an owned-through ClickHouse table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnedThroughSpec {
    /// ClickHouse table name (`LogItemV3`, `SpanItemV3`, ...).
    pub table_name: &'static str,
    /// Foreign-key column holding the owning resource ID.
    pub fk_column: &'static str,
    /// The foreign-key column's title on the Node model, which messages name it by.
    pub fk_title: &'static str,
    /// Owning parent model class name (`Service`, `Monitor`, `CloudAccount`, ...).
    pub parent_model: &'static str,
    /// Whether project-wide / unattributed rows (`fk_column = projectId`) are included.
    pub include_project_scope: bool,
    /// Whether rows belong strictly to `parent_model` records only.
    pub only_parent_models: bool,
    /// Whether `LlmConversationPrivacy` applies to this table (`SpanItemV3`).
    pub llm_privacy: bool,
}

/// Authoritative `@OwnedThrough` registry for all 17 owned-through ClickHouse models
/// (expanding `RumProductAnalytics*` to all 3 concrete tables).
pub const OWNED_THROUGH_REGISTRY: &[OwnedThroughSpec] = &[
    OwnedThroughSpec {
        table_name: "LogItemV3",
        fk_column: "primaryEntityId",
        fk_title: "Service ID",
        parent_model: "Service",
        include_project_scope: true,
        only_parent_models: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "SpanItemV3",
        fk_column: "primaryEntityId",
        fk_title: "Service ID",
        parent_model: "Service",
        include_project_scope: true,
        only_parent_models: false,
        llm_privacy: true,
    },
    OwnedThroughSpec {
        table_name: "MetricItemV3",
        fk_column: "primaryEntityId",
        fk_title: "Service ID",
        parent_model: "Service",
        include_project_scope: true,
        only_parent_models: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "ExceptionItemV3",
        fk_column: "primaryEntityId",
        fk_title: "Service ID",
        parent_model: "Service",
        include_project_scope: true,
        only_parent_models: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "ProfileItemV3",
        fk_column: "primaryEntityId",
        fk_title: "Service ID",
        parent_model: "Service",
        include_project_scope: true,
        only_parent_models: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "ProfileSampleItemV3",
        fk_column: "primaryEntityId",
        fk_title: "Service ID",
        parent_model: "Service",
        include_project_scope: true,
        only_parent_models: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "SecurityEventItemV1",
        fk_column: "primaryEntityId",
        fk_title: "Source ID",
        parent_model: "Service",
        include_project_scope: true,
        only_parent_models: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "ChangeEventV1",
        fk_column: "primaryEntityId",
        fk_title: "Service ID",
        parent_model: "Service",
        include_project_scope: true,
        only_parent_models: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "RumSessionV1",
        fk_column: "primaryEntityId",
        fk_title: "Primary Entity ID",
        parent_model: "RumApplication",
        include_project_scope: true,
        only_parent_models: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "RumSessionChunkV1",
        fk_column: "primaryEntityId",
        fk_title: "Primary Entity ID",
        parent_model: "RumApplication",
        include_project_scope: true,
        only_parent_models: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "MonitorLogV4",
        fk_column: "monitorId",
        fk_title: "Monitor ID",
        parent_model: "Monitor",
        include_project_scope: false,
        only_parent_models: true,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "SloHistory",
        fk_column: "sloId",
        fk_title: "SLO ID",
        parent_model: "ServiceLevelObjective",
        include_project_scope: false,
        only_parent_models: true,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "CloudCostV1",
        fk_column: "cloudAccountId",
        fk_title: "Cloud Account ID",
        parent_model: "CloudAccount",
        include_project_scope: false,
        only_parent_models: true,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "KubernetesCostAllocationV1",
        fk_column: "kubernetesClusterId",
        fk_title: "Kubernetes Cluster ID",
        parent_model: "KubernetesCluster",
        include_project_scope: false,
        only_parent_models: true,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "NetworkFlowV1",
        fk_column: "networkDeviceId",
        fk_title: "Network Device ID",
        parent_model: "NetworkDevice",
        include_project_scope: false,
        only_parent_models: true,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "NetworkTrafficUsageV1",
        fk_column: "networkDeviceId",
        fk_title: "Network Device ID",
        parent_model: "NetworkDevice",
        include_project_scope: false,
        only_parent_models: true,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "RumProductAnalyticsEventV1",
        fk_column: "rumApplicationId",
        fk_title: "RUM Application ID",
        parent_model: "RumApplication",
        include_project_scope: false,
        only_parent_models: true,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "RumProductAnalyticsSessionV1",
        fk_column: "rumApplicationId",
        fk_title: "RUM Application ID",
        parent_model: "RumApplication",
        include_project_scope: false,
        only_parent_models: true,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "RumProductAnalyticsUserV1",
        fk_column: "rumApplicationId",
        fk_title: "RUM Application ID",
        parent_model: "RumApplication",
        include_project_scope: false,
        only_parent_models: true,
        llm_privacy: false,
    },
];

/// Looks up `@OwnedThrough` metadata for `table_name`.
pub fn owned_through_for_table(table_name: &str) -> Option<&'static OwnedThroughSpec> {
    OWNED_THROUGH_REGISTRY
        .iter()
        .find(|spec| spec.table_name == table_name)
}

/// Scope error convertible into OneUptime wire HTTP status codes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ScopeError {
    /// HTTP 400 Bad Data.
    #[error("{0}")]
    BadData(String),
    /// HTTP 401 Not Authenticated.
    #[error("{0}")]
    NotAuthenticated(String),
    /// HTTP 422 Not Authorized (OneUptime convention).
    #[error("{0}")]
    NotAuthorized(String),
}

impl ScopeError {
    /// Matching OneUptime `ExceptionCode`.
    pub const fn exception_code(&self) -> ExceptionCode {
        match self {
            Self::BadData(_) => ExceptionCode::BadDataException,
            Self::NotAuthenticated(_) => ExceptionCode::NotAuthenticatedException,
            Self::NotAuthorized(_) => ExceptionCode::NotAuthorizedException,
        }
    }
}

/// Authenticated caller identity, tenant binding, permissions, and resource scopes.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallerContext {
    /// Active single-tenant project ID (`tenantid` header or resolved from API key).
    pub tenant_id: Option<String>,
    /// Project API key (`apikey`, or a key sent as a bearer token or basic-auth password or user name).
    pub api_key: Option<String>,
    /// Multi-tenant query flag (`is-multi-tenant-query: true`).
    pub is_multi_tenant_query: bool,
    /// Authenticated user ID (if human session).
    pub user_id: Option<String>,
    /// Internal system/root caller.
    pub is_root: bool,
    /// Master administrator.
    pub is_master_admin: bool,
    /// Whether this credential is permitted to perform write operations.
    pub can_write: bool,
    /// Permissions granted in the active tenant (e.g. `ProjectOwner`, `ReadLog`, ...).
    pub permissions: BTreeSet<String>,
    /// Explicitly denied permissions (unlabeled block rows).
    pub blocked_permissions: BTreeSet<String>,
    /// Projects accessible to a multi-tenant caller.
    pub allowed_project_ids: Vec<String>,
    /// Resource IDs readable by the caller (`None` = project-wide access).
    pub readable_resource_ids: Option<Vec<String>>,
    /// Resource IDs writable by the caller (`None` = project-wide access).
    pub writable_resource_ids: Option<Vec<String>>,
    /// Resource IDs explicitly blocked by label-scoped block rules.
    pub blocked_resource_ids: Vec<String>,
    /// Company AI tool services restricted to owners/admins (`LlmConversationPrivacy`).
    pub llm_restricted_service_ids: Vec<String>,
    /// Columns explicitly denied to this caller on read or write.
    pub denied_columns: BTreeSet<String>,
}

impl CallerContext {
    /// Creates an unrestricted root caller scoped to `tenant_id`.
    pub fn root(tenant_id: impl Into<String>) -> Self {
        Self {
            tenant_id: Some(tenant_id.into()),
            is_root: true,
            can_write: true,
            ..Self::default()
        }
    }

    /// Creates a project owner caller for `tenant_id`.
    pub fn project_owner(tenant_id: impl Into<String>, user_id: impl Into<String>) -> Self {
        let mut perms = BTreeSet::new();
        perms.insert("ProjectOwner".to_string());
        Self {
            tenant_id: Some(tenant_id.into()),
            user_id: Some(user_id.into()),
            can_write: true,
            permissions: perms,
            ..Self::default()
        }
    }

    /// Returns `true` when the caller has no credentials at all.
    pub fn is_anonymous(&self) -> bool {
        !self.is_root
            && !self.is_master_admin
            && self.user_id.is_none()
            && self.api_key.is_none()
            && self.permissions.is_empty()
    }

    /// Returns `true` when the caller holds `ProjectOwner` or `ProjectAdmin`
    /// (or is root / master admin), allowing reading restricted LLM conversations.
    pub fn may_read_llm_restricted(&self) -> bool {
        self.is_root
            || self.is_master_admin
            || self.permissions.contains("ProjectOwner")
            || self.permissions.contains("ProjectAdmin")
    }
}

/// Extracts an API key from the `apikey` header or, when that is not sent, from
/// the `Authorization` header (`apiKeyFromAuthorizationHeader`).
pub fn extract_api_key_from_headers(headers: &HeaderMap) -> Option<String> {
    if let Some(val) = headers
        .get(HEADER_API_KEY)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(val.to_string());
    }
    let auth = headers.get("authorization").and_then(|v| v.to_str().ok())?;
    read_api_key_from_authorization(auth)
}

/// Length of a project API key: a UUID written out (`CompatibleQueryAuthorization.UUID_LENGTH`).
const API_KEY_LENGTH: usize = 36;

/// Whether `value` is a project API key: 36 characters that
/// `ObjectID.isValidUUID` takes (8-4-4-4-12 hex digits, either case).
fn is_api_key(value: &str) -> bool {
    value.len() == API_KEY_LENGTH
        && value.bytes().enumerate().all(|(idx, byte)| match idx {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// The project API key a client sent in an `Authorization` header: a bearer
/// token, or a basic-auth password (or user name, for a client that fills only
/// that one). The scheme is read in any case. A credential that is no key, such
/// as a signed-in session's token, yields nothing
/// (`CompatibleQueryAuthorization.readApiKeyFromAuthorization`).
pub fn read_api_key_from_authorization(authorization: &str) -> Option<String> {
    let mut words = authorization.split_whitespace();
    let scheme = words.next()?.to_ascii_lowercase();
    let credential = words.collect::<Vec<_>>().join(" ");
    match scheme.as_str() {
        "bearer" => is_api_key(&credential).then_some(credential),
        "basic" => {
            let decoded = decode_base64_as_node(&credential);
            let text = String::from_utf8_lossy(&decoded);
            let (user, password) = text.split_once(':').unwrap_or((text.as_ref(), ""));
            if is_api_key(password) {
                Some(password.to_string())
            } else {
                is_api_key(user).then_some(user.to_string())
            }
        }
        _ => None,
    }
}

/// Base64 read as Node's `Buffer.from(text, "base64")` reads it: either
/// alphabet (`+/` or `-_`), padding optional, decoding stopping at the first
/// `=`, and any other character skipped. A last lone symbol holds less than a
/// byte and is dropped.
fn decode_base64_as_node(text: &str) -> Vec<u8> {
    const LENIENT: base64::engine::GeneralPurpose = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::RequireNone),
    );
    let mut symbols: Vec<u8> = Vec::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'=' => break,
            b'-' => symbols.push(b'+'),
            b'_' => symbols.push(b'/'),
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'+' | b'/' => symbols.push(byte),
            _ => {}
        }
    }
    if symbols.len() % 4 == 1 {
        symbols.pop();
    }
    // Every symbol is in the alphabet and no group is short of a byte, so this
    // decodes; an empty result stands for nothing decoded either way.
    LENIENT.decode(&symbols).unwrap_or_default()
}

/// Parses caller headers (`tenantid`, `apikey`, `is-multi-tenant-query`, optional
/// `x-ou-permissions`, `x-ou-user-id`, `x-ou-readable-ids`, `x-ou-writable-ids`,
/// `x-ou-blocked-ids`, `x-ou-llm-restricted-ids`, `x-ou-is-root`, `x-ou-is-master-admin`,
/// `x-ou-read-only`, `x-ou-projects`, `x-ou-denied-columns`) and enforces header invariants.
pub fn parse_caller_headers(headers: &HeaderMap) -> Result<CallerContext, ScopeError> {
    let tenant_id = headers
        .get(HEADER_TENANT_ID)
        .or_else(|| headers.get("projectid"))
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let multi_raw = headers
        .get(HEADER_MULTI_TENANT)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or("");
    let is_multi_tenant_query = multi_raw.eq_ignore_ascii_case("true") || multi_raw == "1";

    if tenant_id.is_some() && is_multi_tenant_query {
        return Err(ScopeError::BadData(
            "Cannot send both 'tenantid' and 'is-multi-tenant-query' headers in the same request."
                .to_string(),
        ));
    }

    let api_key = extract_api_key_from_headers(headers);
    let user_id = header_str(headers, "x-ou-user-id").map(ToString::to_string);
    let is_root = header_bool(headers, "x-ou-is-root");
    let is_master_admin = header_bool(headers, "x-ou-is-master-admin");
    let read_only = header_bool(headers, "x-ou-read-only");

    let permissions: BTreeSet<String> = parse_csv_header(headers, "x-ou-permissions")
        .unwrap_or_default()
        .into_iter()
        .collect();
    let blocked_permissions: BTreeSet<String> =
        parse_csv_header(headers, "x-ou-blocked-permissions")
            .unwrap_or_default()
            .into_iter()
            .collect();
    let allowed_project_ids = parse_csv_header(headers, "x-ou-projects").unwrap_or_default();
    let readable_resource_ids = if headers.contains_key("x-ou-readable-ids") {
        Some(parse_csv_header(headers, "x-ou-readable-ids").unwrap_or_default())
    } else {
        None
    };
    let writable_resource_ids = if headers.contains_key("x-ou-writable-ids") {
        Some(parse_csv_header(headers, "x-ou-writable-ids").unwrap_or_default())
    } else {
        None
    };
    let blocked_resource_ids = parse_csv_header(headers, "x-ou-blocked-ids").unwrap_or_default();
    let llm_restricted_service_ids =
        parse_csv_header(headers, "x-ou-llm-restricted-ids").unwrap_or_default();
    let denied_columns: BTreeSet<String> = parse_csv_header(headers, "x-ou-denied-columns")
        .unwrap_or_default()
        .into_iter()
        .collect();

    Ok(CallerContext {
        tenant_id,
        api_key,
        is_multi_tenant_query,
        user_id,
        is_root,
        is_master_admin,
        can_write: !read_only,
        permissions,
        blocked_permissions,
        allowed_project_ids,
        readable_resource_ids,
        writable_resource_ids,
        blocked_resource_ids,
        llm_restricted_service_ids,
        denied_columns,
    })
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn header_bool(headers: &HeaderMap, name: &str) -> bool {
    header_str(headers, name).is_some_and(|s| s.eq_ignore_ascii_case("true") || s == "1")
}

fn parse_csv_header(headers: &HeaderMap, name: &str) -> Option<Vec<String>> {
    let raw = headers.get(name)?.to_str().ok()?;
    let items: Vec<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();
    Some(items)
}

// ============================================================================
// TelemetryReadScope & LlmConversationPrivacy
// ============================================================================

/// Resolved resource-level read/write scope (`TelemetryReadScope.ts`).
///
/// A blank id names no resource, so it is dropped wherever ids are read or
/// blocked. Node keeps one, but every id Node reads comes from the database
/// and is never blank, while ids here also come from headers and callers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryReadScope {
    /// `None` = every resource in the project; `Some(vec)` = exact allowed IDs
    /// (empty vec reads nothing -> `NO_RESOURCE_ID`).
    pub readable_ids: Option<Vec<String>>,
    /// Explicitly blocked resource IDs (always excluded even when `readable_ids` is `None`).
    pub blocked_ids: Vec<String>,
}

/// Service filter passed to aggregation SQL builders (`TelemetryServiceFilter`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TelemetryServiceFilter {
    /// Allowed resource IDs (if `Some`, non-empty; uses `[NO_RESOURCE_ID]` when empty).
    pub service_ids: Option<Vec<String>>,
    /// Blocked / excluded resource IDs.
    pub excluded_service_ids: Option<Vec<String>>,
}

impl TelemetryReadScope {
    /// Unrestricted project-wide scope.
    pub const fn unrestricted() -> Self {
        Self {
            readable_ids: None,
            blocked_ids: Vec::new(),
        }
    }

    /// Returns `true` when the scope allows every resource with nothing blocked.
    pub fn is_project_wide(&self) -> bool {
        self.readable_ids.is_none() && self.blocked_ids.is_empty()
    }

    /// Normalizes a resource ID (trimmed + lowercased).
    pub fn normalize_id(id: &str) -> String {
        id.trim().to_lowercase()
    }

    /// Returns deduplicated lowercased blocked IDs.
    pub fn normalized_blocked_ids(&self) -> Vec<String> {
        let set: BTreeSet<String> = self
            .blocked_ids
            .iter()
            .map(|id| Self::normalize_id(id))
            .filter(|id| !id.is_empty())
            .collect();
        set.into_iter().collect()
    }

    /// Returns deduplicated lowercased readable IDs with blocked IDs removed.
    pub fn normalized_readable_ids(&self) -> Option<Vec<String>> {
        let readable = self.readable_ids.as_ref()?;
        let blocked: BTreeSet<String> = self.normalized_blocked_ids().into_iter().collect();
        let mut kept = Vec::new();
        let mut seen = BTreeSet::new();
        for id in readable {
            let norm = Self::normalize_id(id);
            if !norm.is_empty() && !blocked.contains(&norm) && seen.insert(norm.clone()) {
                kept.push(norm);
            }
        }
        Some(kept)
    }

    /// Returns `true` if `resource_id` is readable under this scope.
    pub fn is_readable(&self, resource_id: &str) -> bool {
        let norm = Self::normalize_id(resource_id);
        let blocked: BTreeSet<String> = self.normalized_blocked_ids().into_iter().collect();
        if blocked.contains(&norm) {
            return false;
        }
        match self.normalized_readable_ids() {
            None => true,
            Some(ids) => ids.iter().any(|id| id == &norm),
        }
    }

    /// Intersects `ids` with this scope.
    pub fn filter_readable_ids(&self, ids: &[String]) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for id in ids {
            let norm = Self::normalize_id(id);
            if self.is_readable(&norm) && seen.insert(norm.clone()) {
                out.push(norm);
            }
        }
        out
    }

    /// Intersects two scopes (`TelemetryReadScopeUtil.getScopeOfBoth`).
    pub fn intersect(&self, other: &Self) -> Self {
        let mut blocked_set: BTreeSet<String> = self.normalized_blocked_ids().into_iter().collect();
        blocked_set.extend(other.normalized_blocked_ids());
        let blocked_ids: Vec<String> = blocked_set.into_iter().collect();

        let readable_ids = match (&self.readable_ids, &other.readable_ids) {
            (None, None) => None,
            (Some(a), None) => {
                let s = Self {
                    readable_ids: None,
                    blocked_ids: blocked_ids.clone(),
                };
                Some(s.filter_readable_ids(a))
            }
            (None, Some(b)) => {
                let s = Self {
                    readable_ids: None,
                    blocked_ids: blocked_ids.clone(),
                };
                Some(s.filter_readable_ids(b))
            }
            (Some(a), Some(b)) => {
                let s = Self {
                    readable_ids: Some(b.clone()),
                    blocked_ids: blocked_ids.clone(),
                };
                Some(s.filter_readable_ids(a))
            }
        };

        Self {
            readable_ids,
            blocked_ids,
        }
    }

    /// Applies `LlmConversationPrivacy` blocking for restricted AI tool services.
    pub fn with_blocked_services(&self, restricted_service_ids: &[String]) -> Self {
        if restricted_service_ids.is_empty() {
            return self.clone();
        }
        let mut blocked_set: BTreeSet<String> = self.normalized_blocked_ids().into_iter().collect();
        for id in restricted_service_ids {
            let norm = Self::normalize_id(id);
            if !norm.is_empty() {
                blocked_set.insert(norm);
            }
        }
        let blocked_ids: Vec<String> = blocked_set.into_iter().collect();
        let readable_ids = self.readable_ids.as_ref().map(|ids| {
            let tmp = Self {
                readable_ids: None,
                blocked_ids: blocked_ids.clone(),
            };
            tmp.filter_readable_ids(ids)
        });
        Self {
            readable_ids,
            blocked_ids,
        }
    }

    /// Converts this scope plus optional caller-requested/excluded IDs into a `TelemetryServiceFilter`.
    pub fn to_service_filter(
        &self,
        requested: Option<&[String]>,
        excluded: Option<&[String]>,
    ) -> TelemetryServiceFilter {
        let mut left_out: BTreeSet<String> = self.normalized_blocked_ids().into_iter().collect();
        if let Some(excl) = excluded {
            for id in excl {
                let norm = Self::normalize_id(id);
                if !norm.is_empty() {
                    left_out.insert(norm);
                }
            }
        }
        let excluded_service_ids = if left_out.is_empty() {
            None
        } else {
            Some(left_out.into_iter().collect())
        };

        let mut service_ids = match requested {
            Some(req) if !req.is_empty() => Some(self.filter_readable_ids(req)),
            _ => self.normalized_readable_ids(),
        };
        if let Some(ref mut ids) = service_ids {
            if ids.is_empty() {
                ids.push(NO_RESOURCE_ID.to_string());
            }
        }

        TelemetryServiceFilter {
            service_ids,
            excluded_service_ids,
        }
    }

    /// Narrows a wire query map onto `fk_column`, never widening caller predicates.
    pub fn apply_to_query(
        &self,
        query: &mut Map<String, Value>,
        fk_column: &str,
    ) -> Result<(), ScopeError> {
        if self.is_project_wide() {
            return Ok(());
        }

        let existing = query.get(fk_column).cloned();
        let is_empty_list = match &existing {
            Some(Value::Array(a)) => a.is_empty(),
            Some(Value::Object(o)) => {
                o.get("_type").and_then(Value::as_str) == Some("Includes")
                    && o.get("value")
                        .and_then(Value::as_array)
                        .is_some_and(Vec::is_empty)
            }
            _ => false,
        };
        let existing = if is_empty_list { None } else { existing };

        if let Some(req_ids) = existing.as_ref().and_then(extract_requested_ids) {
            let kept = self.filter_readable_ids(&req_ids);
            let final_ids = if kept.is_empty() {
                vec![NO_RESOURCE_ID.to_string()]
            } else {
                kept
            };
            query.insert(
                fk_column.to_string(),
                serde_json::json!({ "_type": "Includes", "value": final_ids }),
            );
            return Ok(());
        }

        let scope_op = match self.normalized_readable_ids() {
            Some(ids) => {
                let final_ids = if ids.is_empty() {
                    vec![NO_RESOURCE_ID.to_string()]
                } else {
                    ids
                };
                serde_json::json!({ "_type": "Includes", "value": final_ids })
            }
            None => {
                serde_json::json!({ "_type": "IncludesNone", "value": self.normalized_blocked_ids() })
            }
        };

        match existing {
            None | Some(Value::Null) => {
                query.insert(fk_column.to_string(), scope_op);
            }
            Some(Value::Object(o)) if o.contains_key("_type") => {
                query.insert(
                    fk_column.to_string(),
                    Value::Array(vec![Value::Object(o), scope_op]),
                );
            }
            Some(Value::Array(mut ops))
                if !ops.is_empty()
                    && ops
                        .iter()
                        .all(|el| el.as_object().is_some_and(|o| o.contains_key("_type"))) =>
            {
                ops.push(scope_op);
                query.insert(fk_column.to_string(), Value::Array(ops));
            }
            _ => {
                return Err(ScopeError::BadData(format!(
                    "Unsupported filter on {fk_column}: use one id, a list of ids, or a query operator."
                )));
            }
        }
        Ok(())
    }
}

impl TelemetryServiceFilter {
    /// Appends `AND <column> IN (...)` and `AND <column> NOT IN (...)` to `stmt`.
    pub fn append_to_statement(&self, stmt: &mut Statement, column: &str) {
        // The column is bound as an Identifier parameter: any name is safe,
        // so appending cannot fail.
        if let Some(ref ids) = self.service_ids {
            if !ids.is_empty() {
                stmt.push_sql(" AND ");
                stmt.push_identifier(column);
                stmt.push_sql(" IN ");
                stmt.push_text_array_param(ids, ParamOptions::plain());
            }
        }
        if let Some(ref excluded) = self.excluded_service_ids {
            if !excluded.is_empty() {
                stmt.push_sql(" AND ");
                stmt.push_identifier(column);
                stmt.push_sql(" NOT IN ");
                stmt.push_text_array_param(excluded, ParamOptions::plain());
            }
        }
    }
}

/// The resources a filter names outright: one id, a non-empty list of ids, or
/// a non-empty `Includes` of ids; `None` for any other filter
/// (`TelemetryReadScopeUtil.getRequestedIds`). Node also reads numbers in an
/// `Includes`; a number is no resource id, so such a filter names none here and
/// is kept beside the scope, which reads the same rows.
pub fn extract_requested_ids(val: &Value) -> Option<Vec<String>> {
    if let Some(s) = val.as_str() {
        return Some(vec![s.to_string()]);
    }
    if let Some(obj) = val.as_object() {
        let ty = obj.get("_type").and_then(Value::as_str);
        if ty == Some("ObjectID") {
            let s = obj.get("value").and_then(Value::as_str)?;
            return Some(vec![s.to_string()]);
        }
        if ty == Some("Includes") {
            let arr = obj.get("value").and_then(Value::as_array)?;
            if arr.is_empty() {
                return None;
            }
            let mut out = Vec::with_capacity(arr.len());
            for elem in arr {
                if let Some(s) = elem.as_str() {
                    out.push(s.to_string());
                } else {
                    let s = elem
                        .as_object()
                        .filter(|o| o.get("_type").and_then(Value::as_str) == Some("ObjectID"))
                        .and_then(|o| o.get("value"))
                        .and_then(Value::as_str)?;
                    out.push(s.to_string());
                }
            }
            return Some(out);
        }
    }
    if let Some(arr) = val.as_array() {
        if !arr.is_empty() && arr.iter().all(|e| e.is_string()) {
            return Some(
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect(),
            );
        }
    }
    None
}

// ============================================================================
// Table & Column RBAC + Tenant & @OwnedThrough Enforcement
// ============================================================================

/// Returns the expected table-level permission names for `(table, op)`.
pub fn required_table_permissions(table: &ChTableDescriptor, op: OperationKind) -> Vec<String> {
    let prefix = match op {
        OperationKind::Read => "Read",
        OperationKind::Create => "Create",
        OperationKind::Update => "Edit",
        OperationKind::Delete => "Delete",
    };
    let mut perms = vec![
        "ProjectOwner".to_string(),
        "ProjectAdmin".to_string(),
        format!("{prefix}{}", table.class_name),
        format!("{prefix}Project{}", table.class_name),
    ];
    match op {
        OperationKind::Read => {
            perms.push("ProjectMember".to_string());
            if table.is_operational_resource {
                perms.push("ReadAllOperationalResources".to_string());
            }
            perms.push("ReadAllProjectResources".to_string());
        }
        OperationKind::Create => perms.push("CreateAllProjectResources".to_string()),
        OperationKind::Update => perms.push("EditAllProjectResources".to_string()),
        OperationKind::Delete => perms.push("DeleteAllProjectResources".to_string()),
    }
    perms
}

/// Checks table-level RBAC, tenant scoping, multi-tenant write prohibition,
/// column RBAC, `@OwnedThrough` scoping, and `LlmConversationPrivacy` on `SpanItemV3`.
pub fn authorize_and_scope_query(
    caller: &CallerContext,
    table: &ChTableDescriptor,
    op: OperationKind,
    query: &mut Map<String, Value>,
    requested_columns: &[String],
) -> Result<TelemetryReadScope, ScopeError> {
    if op.is_write() && !caller.can_write {
        return Err(ScopeError::NotAuthorized(
            "This credential is read-only and cannot modify analytics records.".to_string(),
        ));
    }

    if op.is_write() && caller.is_multi_tenant_query {
        return Err(ScopeError::BadData(format!(
            "{}: {} one project at a time. Send the project's id with the request, not a request across projects.",
            table.singular_name,
            op.as_str()
        )));
    }

    // Every analytics table is tenant-scoped on `projectId`
    // (`addTenantScopeToQuery` reads the model's tenant column).
    if caller.is_root || caller.is_master_admin {
        if let Some(ref tenant) = caller.tenant_id {
            query.insert("projectId".to_string(), Value::String(tenant.clone()));
        }
        return Ok(TelemetryReadScope::unrestricted());
    }

    // Node's one refusal of the anonymous, guards and CRUD alike
    // (`DatabaseCommonInteractionPropsUtil.AUTHENTICATION_REQUIRED_MESSAGE`).
    if caller.is_anonymous() {
        return Err(ScopeError::NotAuthenticated(
            "Authentication required. Please sign in to access this resource.".to_string(),
        ));
    }

    // Tenant scoping
    if caller.is_multi_tenant_query {
        if caller.allowed_project_ids.is_empty() {
            query.insert(
                "projectId".to_string(),
                serde_json::json!({ "_type": "Includes", "value": [NO_RESOURCE_ID] }),
            );
        } else {
            query.insert(
                "projectId".to_string(),
                serde_json::json!({ "_type": "Includes", "value": caller.allowed_project_ids }),
            );
        }
    } else {
        let Some(ref tenant) = caller.tenant_id else {
            return Err(ScopeError::BadData(
                "Project ID is required. Please pass the project ID in the 'tenantid' header."
                    .to_string(),
            ));
        };
        query.insert("projectId".to_string(), Value::String(tenant.clone()));
    }

    // Table-level RBAC check
    let check_op_perms = |kind: OperationKind| -> Result<(), ScopeError> {
        let allowed = required_table_permissions(table, kind);
        let explicitly_blocked = allowed
            .iter()
            .any(|p| caller.blocked_permissions.contains(p));
        let granted = allowed.iter().any(|p| caller.permissions.contains(p));
        if explicitly_blocked || !granted {
            return Err(ScopeError::NotAuthorized(format!(
                "You do not have permission to {} {}.",
                kind.as_str(),
                table.plural_name
            )));
        }
        Ok(())
    };

    check_op_perms(op)?;
    // A write requires read access too (`ModelPermission.checkModelLevelReadForWrite`)
    if op.is_write() {
        check_op_perms(OperationKind::Read)?;
    }

    // Column-level RBAC check
    for col in requested_columns {
        if caller.denied_columns.contains(col) {
            return Err(ScopeError::NotAuthorized(format!(
                "You do not have permission to {} column {col:?} on {}.",
                op.as_str(),
                table.singular_name
            )));
        }
    }

    // Compute @OwnedThrough scope + LlmConversationPrivacy on SpanItemV3
    let mut read_scope = TelemetryReadScope {
        readable_ids: caller.readable_resource_ids.clone(),
        blocked_ids: caller.blocked_resource_ids.clone(),
    };

    if let Some(owned) = owned_through_for_table(table.table_name) {
        if owned.llm_privacy && !caller.may_read_llm_restricted() {
            read_scope = read_scope.with_blocked_services(&caller.llm_restricted_service_ids);
        }

        let effective_scope = if op.is_write() {
            let write_scope = TelemetryReadScope {
                readable_ids: caller.writable_resource_ids.clone(),
                blocked_ids: caller.blocked_resource_ids.clone(),
            };
            read_scope.intersect(&write_scope)
        } else {
            read_scope
        };

        effective_scope.apply_to_query(query, owned.fk_column)?;
        return Ok(effective_scope);
    }

    Ok(read_scope)
}

/// Checks `@OwnedThrough` scope on a row being created (`ModelPermission.checkCreateScope`).
///
/// A row that names no resource is refused under any scope limited to some
/// resources. Node also lets Owned grants create such a row where the model's
/// unattributed rows belong to the project (`reachesRowsOfNoResource`); the
/// caller context carries no Owned grants, so that is not ported.
pub fn check_create_row_scope(
    caller: &CallerContext,
    table: &ChTableDescriptor,
    row: &Map<String, Value>,
) -> Result<(), ScopeError> {
    if caller.is_root || caller.is_master_admin {
        return Ok(());
    }
    let Some(owned) = owned_through_for_table(table.table_name) else {
        return Ok(());
    };
    let read_scope = TelemetryReadScope {
        readable_ids: caller.readable_resource_ids.clone(),
        blocked_ids: caller.blocked_resource_ids.clone(),
    };
    let write_scope = TelemetryReadScope {
        readable_ids: caller.writable_resource_ids.clone(),
        blocked_ids: caller.blocked_resource_ids.clone(),
    };
    let scope = read_scope.intersect(&write_scope);
    if scope.is_project_wide() {
        return Ok(());
    }
    let owner_id = row
        .get(owned.fk_column)
        .and_then(|v| {
            v.as_str().or_else(|| {
                v.as_object()
                    .and_then(|o| o.get("value"))
                    .and_then(Value::as_str)
            })
        })
        .map(str::trim)
        .unwrap_or("");
    let reach = format!(
        "Your access lets you create {plural} only for the resources whose {plural} you may both create and read",
        plural = table.plural_name
    );
    if owner_id.is_empty() {
        if scope.readable_ids.is_some() {
            return Err(ScopeError::NotAuthorized(format!(
                "{reach}, and not for one that names no {}: that belongs to the whole project.",
                owned.fk_title
            )));
        }
        return Ok(());
    }
    if !scope.is_readable(owner_id) {
        return Err(ScopeError::NotAuthorized(format!(
            "{reach}, and not for {} \"{owner_id}\".",
            owned.fk_title
        )));
    }
    Ok(())
}

// ============================================================================
// SnappedWindowCache (15s / 60s / 2m / 5m snapping, max(8s, bucket_ttl), ou-cache)
// ============================================================================

/// Quantization bucket and TTL for rolling-window aggregate caching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnappedWindowBucket {
    /// Timestamp quantization grid in milliseconds (`15_000`, `60_000`, `120_000`, `300_000`).
    pub bucket_ms: i64,
    /// Recommended TTL in seconds (`15`, `30`, `45`, `60`).
    pub ttl_secs: u64,
}

impl SnappedWindowBucket {
    /// Computes the snapped bucket for `[start, end]` (`SnappedWindowCache.ts`):
    /// - `<= 1h`  -> 15s bucket, 15s TTL
    /// - `<= 24h` -> 60s bucket, 30s TTL
    /// - `< 7d`   -> 2m bucket,  45s TTL
    /// - `>= 7d`  -> 5m bucket,  60s TTL
    pub fn for_window(start: Option<DateTime<Utc>>, end: Option<DateTime<Utc>>) -> Self {
        let (Some(s), Some(e)) = (start, end) else {
            return Self {
                bucket_ms: 15_000,
                ttl_secs: 15,
            };
        };
        const ONE_HOUR_MS: i64 = 3_600_000;
        const TWENTY_FOUR_HOURS_MS: i64 = 24 * ONE_HOUR_MS;
        const SEVEN_DAYS_MS: i64 = 7 * TWENTY_FOUR_HOURS_MS;

        let duration = (e.timestamp_millis() - s.timestamp_millis()).abs();
        if duration <= ONE_HOUR_MS {
            Self {
                bucket_ms: 15_000,
                ttl_secs: 15,
            }
        } else if duration <= TWENTY_FOUR_HOURS_MS {
            Self {
                bucket_ms: 60_000,
                ttl_secs: 30,
            }
        } else if duration < SEVEN_DAYS_MS {
            Self {
                bucket_ms: 120_000,
                ttl_secs: 45,
            }
        } else {
            Self {
                bucket_ms: 300_000,
                ttl_secs: 60,
            }
        }
    }

    /// Effective TTL obeying `max(8s, bucket_ttl)`.
    pub fn effective_ttl(self) -> Duration {
        Duration::from_secs(self.ttl_secs.max(MIN_AGGREGATE_CACHE_TTL_SECS))
    }

    /// Quantizes `ts_ms` down to the nearest multiple of `self.bucket_ms`.
    pub fn snap_ms(self, ts_ms: i64) -> i64 {
        if self.bucket_ms <= 0 {
            return ts_ms;
        }
        ts_ms.div_euclid(self.bucket_ms) * self.bucket_ms
    }

    /// Quantizes a `DateTime<Utc>` and formats as ISO-8601 UTC.
    pub fn snap_datetime_iso(self, dt: DateTime<Utc>) -> String {
        let snapped_ms = self.snap_ms(dt.timestamp_millis());
        Utc.timestamp_millis_opt(snapped_ms)
            .single()
            .map(|d| d.to_rfc3339())
            .unwrap_or_else(|| dt.to_rfc3339())
    }
}

/// Window-snapped aggregate cache backed by `ou-cache::CacheBackend`.
#[derive(Clone)]
pub struct SnappedWindowCache {
    backend: Arc<dyn CacheBackend>,
}

impl std::fmt::Debug for SnappedWindowCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SnappedWindowCache").finish()
    }
}

impl Default for SnappedWindowCache {
    fn default() -> Self {
        Self::new(Arc::new(LocalCacheBackend::new(10_000)))
    }
}

impl SnappedWindowCache {
    /// Creates a `SnappedWindowCache` backed by any `ou-cache::CacheBackend`.
    pub fn new(backend: Arc<dyn CacheBackend>) -> Self {
        Self { backend }
    }

    /// Canonicalizes a JSON payload by sorting keys deterministically and snapping
    /// `DateTime` values (`{"_type": "DateTime", "value": ...}`) to `bucket`
    /// (`SnappedWindowCache.canonicalize`). As Node snaps only `Date` instances,
    /// a string is kept whole even when it reads as a time: it is a value the
    /// query compares, and two of them in one bucket ask different questions.
    pub fn canonicalize_value(value: &Value, bucket: SnappedWindowBucket) -> Value {
        match value {
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => value.clone(),
            Value::Object(map) if map.get("_type").and_then(Value::as_str) == Some("DateTime") => {
                match parse_datetime_value(value) {
                    Ok(dt) => Value::String(bucket.snap_datetime_iso(dt)),
                    // Not a time: kept as the object it is.
                    Err(_) => Self::canonicalize_object(map, bucket),
                }
            }
            Value::Object(map) => Self::canonicalize_object(map, bucket),
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .map(|el| Self::canonicalize_value(el, bucket))
                    .collect(),
            ),
        }
    }

    /// An object with its keys sorted and each value canonicalized.
    fn canonicalize_object(map: &Map<String, Value>, bucket: SnappedWindowBucket) -> Value {
        let sorted: BTreeMap<&String, &Value> = map.iter().collect();
        let mut out = Map::new();
        for (key, field) in sorted {
            out.insert(key.clone(), Self::canonicalize_value(field, bucket));
        }
        Value::Object(out)
    }

    /// Builds a hashed cache key `<namespace>:<tenant_id>:<sha256>`.
    pub fn build_key(
        namespace: &str,
        tenant_id: &str,
        payload: &Value,
        bucket: SnappedWindowBucket,
    ) -> String {
        let canonical = Self::canonicalize_value(payload, bucket);
        let serialized = canonical.to_string();
        let hash = hex::encode(Sha256::digest(serialized.as_bytes()));
        format!("{namespace}:{tenant_id}:{hash}")
    }

    /// Reads a cached JSON object, gracefully ignoring backend errors.
    pub async fn get_json(&self, key: &str) -> Option<Value> {
        let raw = self.backend.get(key).await.ok()??;
        serde_json::from_str(&raw).ok()
    }

    /// Stores a JSON object with `bucket.effective_ttl()`, gracefully ignoring backend errors.
    pub async fn set_json(&self, key: &str, value: &Value, bucket: SnappedWindowBucket) {
        let _ = self
            .backend
            .set(key, value.to_string(), bucket.effective_ttl())
            .await;
    }
}
