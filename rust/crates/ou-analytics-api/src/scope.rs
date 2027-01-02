//! Tenant scoping, RBAC, `@OwnedThrough` scope registry (all 19 owned-through
//! analytics models), `LlmConversationPrivacy` enforcement on `SpanItemV3`,
//! and `SnappedWindowCache` backed by `ou-cache`.

mod snapped_cache;

pub use snapped_cache::{SnappedWindowBucket, SnappedWindowCache, MIN_AGGREGATE_CACHE_TTL_SECS};

use http::HeaderMap;
use ou_config::each_once;
use ou_db_ch::{ParamOptions, Statement, QUERY_OR_GROUPS_KEY};
use ou_db_pg::table_permission::{
    column_query_refusal, column_select_refusal, column_sort_refusal, column_who_may,
    missing_permission_refusal, nobody_may_refusal, read_for_write_nobody_may_refusal,
};
use ou_db_pg::{
    plan_required_message, DatabaseRequestType, HeldPermissions, InteractionProps, PermissionScope,
    PlanType, ReadAudience, UserPermission, PLAN_UNKNOWN_MESSAGE, READ_ONLY_CREDENTIAL_MESSAGE,
    SUBSCRIPTION_UNPAID_MESSAGE,
};
use ou_schema_ir::{permission_title, ChColumnDescriptor, ChTableDescriptor, TitledPermission};
use ou_telemetry::decode_base64_like_node;
use ou_wire::{ExceptionCode, HEADER_API_KEY};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

use crate::audience_scope::{leave_out_accounts, scope_to_audience};

/// Sentinel resource ID matching zero rows when a caller's readable ID set is empty
/// (`TelemetryReadScopeUtil.NO_RESOURCE_ID`).
pub const NO_RESOURCE_ID: &str = "00000000-0000-0000-0000-000000000000";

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

    /// Matching `ou_db_pg::DatabaseRequestType`.
    pub const fn as_db_request_type(self) -> DatabaseRequestType {
        match self {
            Self::Read => DatabaseRequestType::Read,
            Self::Create => DatabaseRequestType::Create,
            Self::Update => DatabaseRequestType::Update,
            Self::Delete => DatabaseRequestType::Delete,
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
    /// Whether rows naming no resource (`fk_column` empty) belong to the project
    /// and are reached by Owned grants (`OwnedThroughMetadata.includeUnattributed`).
    pub include_unattributed: bool,
    /// Whether `LlmConversationPrivacy` applies to this table (`SpanItemV3`).
    pub llm_privacy: bool,
}

/// Authoritative `@OwnedThrough` registry for all 19 owned-through ClickHouse models
/// (expanding `RumProductAnalytics*` to all 3 concrete tables).
pub const OWNED_THROUGH_REGISTRY: &[OwnedThroughSpec] = &[
    OwnedThroughSpec {
        table_name: "LogItemV3",
        fk_column: "primaryEntityId",
        fk_title: "Service ID",
        parent_model: "Service",
        include_project_scope: true,
        only_parent_models: false,
        include_unattributed: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "SpanItemV3",
        fk_column: "primaryEntityId",
        fk_title: "Service ID",
        parent_model: "Service",
        include_project_scope: true,
        only_parent_models: false,
        include_unattributed: false,
        llm_privacy: true,
    },
    OwnedThroughSpec {
        table_name: "MetricItemV3",
        fk_column: "primaryEntityId",
        fk_title: "Service ID",
        parent_model: "Service",
        include_project_scope: true,
        only_parent_models: false,
        include_unattributed: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "ExceptionItemV3",
        fk_column: "primaryEntityId",
        fk_title: "Service ID",
        parent_model: "Service",
        include_project_scope: true,
        only_parent_models: false,
        include_unattributed: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "ProfileItemV3",
        fk_column: "primaryEntityId",
        fk_title: "Service ID",
        parent_model: "Service",
        include_project_scope: true,
        only_parent_models: false,
        include_unattributed: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "ProfileSampleItemV3",
        fk_column: "primaryEntityId",
        fk_title: "Service ID",
        parent_model: "Service",
        include_project_scope: true,
        only_parent_models: false,
        include_unattributed: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "SecurityEventItemV1",
        fk_column: "primaryEntityId",
        fk_title: "Source ID",
        parent_model: "Service",
        include_project_scope: true,
        only_parent_models: false,
        include_unattributed: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "ChangeEventV1",
        fk_column: "primaryEntityId",
        fk_title: "Service ID",
        parent_model: "Service",
        include_project_scope: true,
        only_parent_models: false,
        include_unattributed: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "RumSessionV1",
        fk_column: "primaryEntityId",
        fk_title: "Primary Entity ID",
        parent_model: "RumApplication",
        include_project_scope: true,
        only_parent_models: false,
        include_unattributed: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "RumSessionChunkV1",
        fk_column: "primaryEntityId",
        fk_title: "Primary Entity ID",
        parent_model: "RumApplication",
        include_project_scope: true,
        only_parent_models: false,
        include_unattributed: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "MonitorLogV4",
        fk_column: "monitorId",
        fk_title: "Monitor ID",
        parent_model: "Monitor",
        include_project_scope: false,
        only_parent_models: true,
        include_unattributed: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "SloHistory",
        fk_column: "sloId",
        fk_title: "SLO ID",
        parent_model: "ServiceLevelObjective",
        include_project_scope: false,
        only_parent_models: true,
        include_unattributed: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "CloudCostV1",
        fk_column: "cloudAccountId",
        fk_title: "Cloud Account ID",
        parent_model: "CloudAccount",
        include_project_scope: false,
        only_parent_models: true,
        include_unattributed: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "KubernetesCostAllocationV1",
        fk_column: "kubernetesClusterId",
        fk_title: "Kubernetes Cluster ID",
        parent_model: "KubernetesCluster",
        include_project_scope: false,
        only_parent_models: true,
        include_unattributed: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "NetworkFlowV1",
        fk_column: "networkDeviceId",
        fk_title: "Network Device ID",
        parent_model: "NetworkDevice",
        include_project_scope: true,
        only_parent_models: true,
        include_unattributed: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "NetworkTrafficUsageV1",
        fk_column: "networkDeviceId",
        fk_title: "Network Device ID",
        parent_model: "NetworkDevice",
        include_project_scope: true,
        only_parent_models: true,
        include_unattributed: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "RumProductAnalyticsEventV1",
        fk_column: "rumApplicationId",
        fk_title: "RUM Application ID",
        parent_model: "RumApplication",
        include_project_scope: false,
        only_parent_models: true,
        include_unattributed: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "RumProductAnalyticsSessionV1",
        fk_column: "rumApplicationId",
        fk_title: "RUM Application ID",
        parent_model: "RumApplication",
        include_project_scope: false,
        only_parent_models: true,
        include_unattributed: false,
        llm_privacy: false,
    },
    OwnedThroughSpec {
        table_name: "RumProductAnalyticsUserV1",
        fk_column: "rumApplicationId",
        fk_title: "RUM Application ID",
        parent_model: "RumApplication",
        include_project_scope: false,
        only_parent_models: true,
        include_unattributed: false,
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
    /// HTTP 402 Payment Required (billing plan gate or unpaid subscription lockout).
    #[error("{0}")]
    PaymentRequired(String),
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
            Self::PaymentRequired(_) => ExceptionCode::PaymentRequiredException,
            Self::NotAuthorized(_) => ExceptionCode::NotAuthorizedException,
        }
    }
}

/// Per-project read scope and column denials resolved for a multi-tenant read
/// (`ModelPermission.addTenantScopeToQuery`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectReadScope {
    /// Resource IDs readable in this project (`None` = project-wide access).
    pub readable_resource_ids: Option<Vec<String>>,
    /// Resource IDs explicitly blocked in this project (label blocks & LLM privacy).
    pub blocked_resource_ids: Vec<String>,
    /// The cloud accounts a label block takes away in this project, with what was changed in them.
    #[serde(default)]
    pub blocked_cloud_account_ids: Vec<String>,
    /// Columns denied to this caller for reads in this project.
    pub denied_columns: BTreeSet<String>,
}

impl ProjectReadScope {
    /// Converts this project's resource bounds into a [`TelemetryReadScope`].
    pub fn as_telemetry_scope(&self) -> TelemetryReadScope {
        TelemetryReadScope {
            readable_ids: self.readable_resource_ids.clone(),
            blocked_ids: self.blocked_resource_ids.clone(),
        }
    }
}

/// Authenticated caller identity, tenant binding, permissions, and resource scopes.
#[derive(Clone, Default, Serialize, Deserialize)]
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
    /// Permissions an allow row grants in the active tenant, whatever labels
    /// or owners narrow it (e.g. `ProjectOwner`, `ReadTelemetryServiceLog`).
    /// A request across projects holds those of every project it reads.
    pub permissions: BTreeSet<String>,
    /// Permissions blocked table-wide (block rows with no labels).
    pub blocked_permissions: BTreeSet<String>,
    /// The caller's permission rows in each project it reads, by project ID:
    /// what a table's read scope is worked out from (see `read_scope`).
    #[serde(default)]
    pub permission_rows: BTreeMap<String, Vec<UserPermission>>,
    /// Projects accessible to a multi-tenant caller.
    pub allowed_project_ids: Vec<String>,
    /// Per-project read scopes & column denials computed for multi-tenant reads.
    #[serde(default)]
    pub project_scopes: BTreeMap<String, ProjectReadScope>,
    /// Last project's refusal recorded during multi-tenant read scoping when
    /// projects are refused (`ModelPermission.addTenantScopeToQuery`).
    #[serde(default)]
    pub multi_tenant_refusal: Option<String>,
    /// Resource IDs readable by the caller (`None` = project-wide access).
    pub readable_resource_ids: Option<Vec<String>>,
    /// Resource IDs writable by the caller (`None` = project-wide access).
    pub writable_resource_ids: Option<Vec<String>>,
    /// Resource IDs explicitly blocked by label-scoped block rules.
    pub blocked_resource_ids: Vec<String>,
    /// The cloud accounts those rules block: a change made in one names no resource of its own.
    #[serde(default)]
    pub blocked_cloud_account_ids: Vec<String>,
    /// Company AI tool services restricted to owners/admins (`LlmConversationPrivacy`).
    /// The shipped resolver blocks them in a span table's scope itself, project
    /// by project ([`crate::read_scope::ReadScopes`]), and leaves this empty.
    pub llm_restricted_service_ids: Vec<String>,
    /// Columns explicitly denied to this caller on read or write.
    pub denied_columns: BTreeSet<String>,
    /// Whether billing plan gates are enforced (`BILLING_ENABLED`, Node's `IsBillingEnabled`).
    #[serde(default)]
    pub is_billing_enabled: bool,
    /// Active project's subscription plan (`InteractionProps::current_plan`).
    #[serde(default)]
    pub current_plan: Option<PlanType>,
    /// Whether the active project's subscription is unpaid (`InteractionProps::is_subscription_unpaid`).
    #[serde(default)]
    pub is_subscription_unpaid: bool,
    /// Per-project `(current_plan, is_subscription_unpaid)` resolved for multi-tenant reads.
    #[serde(default)]
    pub project_plans: BTreeMap<String, (Option<PlanType>, bool)>,
    /// Full PostgreSQL [`InteractionProps`] resolved for this request (used by
    /// audit log per-record PostgreSQL read authorization).
    #[serde(skip)]
    pub interaction_props: Option<InteractionProps>,
}

impl std::fmt::Debug for CallerContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallerContext")
            .field("tenant_id", &self.tenant_id)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("is_multi_tenant_query", &self.is_multi_tenant_query)
            .field("user_id", &self.user_id)
            .field("is_root", &self.is_root)
            .field("is_master_admin", &self.is_master_admin)
            .field("can_write", &self.can_write)
            .field("permissions", &self.permissions)
            .field("blocked_permissions", &self.blocked_permissions)
            .field("permission_rows", &self.permission_rows)
            .field("allowed_project_ids", &self.allowed_project_ids)
            .field("project_scopes", &self.project_scopes)
            .field("multi_tenant_refusal", &self.multi_tenant_refusal)
            .field("readable_resource_ids", &self.readable_resource_ids)
            .field("writable_resource_ids", &self.writable_resource_ids)
            .field("blocked_resource_ids", &self.blocked_resource_ids)
            .field("blocked_cloud_account_ids", &self.blocked_cloud_account_ids)
            .field(
                "llm_restricted_service_ids",
                &self.llm_restricted_service_ids,
            )
            .field("denied_columns", &self.denied_columns)
            .field("is_billing_enabled", &self.is_billing_enabled)
            .field("current_plan", &self.current_plan)
            .field("is_subscription_unpaid", &self.is_subscription_unpaid)
            .finish()
    }
}

impl CallerContext {
    /// Creates an unrestricted root caller scoped to `tenant_id`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn root(tenant_id: impl Into<String>) -> Self {
        Self {
            tenant_id: Some(tenant_id.into()),
            is_root: true,
            can_write: true,
            ..Self::default()
        }
    }

    /// Creates a project owner caller for `tenant_id`.
    #[cfg(any(test, feature = "testkit"))]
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

    /// Whom a run of OneUptime's own reads for: everyone who may see what it writes about
    /// ([`InteractionProps::audience`]). None for anybody's request.
    pub(crate) fn audience(&self) -> Option<&ReadAudience> {
        self.interaction_props
            .as_ref()
            .filter(|_| self.is_root)
            .and_then(InteractionProps::audience)
    }

    /// Whether the caller reads every row there is: OneUptime itself and a server admin, unless
    /// they read for an audience.
    pub(crate) fn reads_everything(&self) -> bool {
        (self.is_root || self.is_master_admin) && self.audience().is_none()
    }

    /// Returns `true` when the caller holds `ProjectOwner` or `ProjectAdmin`
    /// (or is root / master admin), allowing reading restricted LLM conversations.
    /// What a run reads for others never holds them.
    pub fn may_read_llm_restricted(&self) -> bool {
        self.reads_everything()
            || self.permissions.contains("ProjectOwner")
            || self.permissions.contains("ProjectAdmin")
    }

    /// Active project's subscription plan, falling back to `interaction_props`.
    pub(crate) fn effective_current_plan(&self) -> Option<PlanType> {
        self.current_plan
            .or_else(|| self.interaction_props.as_ref().and_then(|p| p.current_plan))
    }

    /// Whether the active project's subscription is unpaid, falling back to `interaction_props`.
    pub(crate) fn effective_is_subscription_unpaid(&self) -> bool {
        self.is_subscription_unpaid
            || self
                .interaction_props
                .as_ref()
                .is_some_and(|p| p.is_subscription_unpaid)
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
            let decoded = decode_base64_like_node(&credential);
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

impl TelemetryServiceFilter {
    /// Returns `true` when this filter denies every real resource (`[NO_RESOURCE_ID]` or empty).
    pub fn denies_all(&self) -> bool {
        self.service_ids.as_ref().is_some_and(|ids| {
            ids.is_empty() || ids.iter().all(|id| id.eq_ignore_ascii_case(NO_RESOURCE_ID))
        })
    }

    /// Returns `true` if `entity_id` satisfies both allow-list and block-list predicates.
    pub fn allows(&self, entity_id: &str) -> bool {
        let norm = TelemetryReadScope::normalize_id(entity_id);
        if norm.is_empty() || norm == NO_RESOURCE_ID {
            return false;
        }
        if let Some(ref excluded) = self.excluded_service_ids {
            if excluded.iter().any(|id| id.eq_ignore_ascii_case(&norm)) {
                return false;
            }
        }
        match &self.service_ids {
            None => true,
            Some(allowed) => allowed.iter().any(|id| id.eq_ignore_ascii_case(&norm)),
        }
    }

    /// The filter as a part of the question that a kept answer belongs to: what was read for one
    /// caller is served to no one who may read other resources.
    pub(crate) fn cache_key(&self) -> Value {
        let sorted = |ids: &Option<Vec<String>>| {
            let ids = ids.as_ref()?;
            Some(ids.iter().cloned().collect::<BTreeSet<String>>())
        };
        json!({
            "serviceIds": sorted(&self.service_ids),
            "excludedServiceIds": sorted(&self.excluded_service_ids),
        })
    }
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
        let blocked: BTreeSet<String> = self.normalized_blocked_ids().into_iter().collect();
        let readable: Option<BTreeSet<String>> = self
            .normalized_readable_ids()
            .map(|ids| ids.into_iter().collect());
        let is_readable = |id: &String| {
            let readable = readable.as_ref();
            !blocked.contains(id) && readable.is_none_or(|readable| readable.contains(id))
        };
        each_once(
            ids.iter()
                .map(|id| Self::normalize_id(id))
                .filter(is_readable),
        )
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

    /// Narrows a wire query map onto `fk_column`, never widening caller predicates. Of a list it
    /// comes first: what the caller asks is then worked out on the rows they may read alone.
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
                    Value::Array(vec![scope_op, Value::Object(o)]),
                );
            }
            Some(Value::Array(mut ops))
                if !ops.is_empty()
                    && ops
                        .iter()
                        .all(|el| el.as_object().is_some_and(|o| o.contains_key("_type"))) =>
            {
                ops.insert(0, scope_op);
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

/// Columns skipped by analytics column permission checks (`ModelPermission.getExcludedColumnNames`).
pub const EXCLUDED_ANALYTICS_COLUMNS: &[&str] = &[
    "_id",
    "createdAt",
    "deletedAt",
    "updatedAt",
    "version",
    "entityScope",
    "resourceEntityScopes",
    "exceptionScope",
    "securityEventScope",
    "securityEventArrival",
];

/// Proper nouns kept capitalized in English sentence terms (`PROPER_NOUNS` in `Translator.ts`).
const SENTENCE_PROPER_NOUNS: &[&str] = &[
    "Ceph",
    "Cloudflare",
    "Datadog",
    "Docker",
    "GitHub",
    "Google",
    "Grafana",
    "Kubernetes",
    "Loki",
    "Microsoft",
    "OpenStack",
    "PagerDuty",
    "Podman",
    "Prometheus",
    "Proxmox",
    "Slack",
    "Splunk",
    "Swarm",
    "Terraform",
    "Vercel",
    "VMware",
    "Windows",
    "Xen",
    "Zabbix",
];

fn keeps_sentence_case(part: &str) -> bool {
    let mut prev_upper = false;
    for (idx, ch) in part.chars().enumerate() {
        let is_upper = ch.is_uppercase();
        if is_upper {
            // Two uppercase chars in a row ("SLO", "API", "RUM") or inner capital ("ProfileSamples").
            if prev_upper || idx > 0 {
                return true;
            }
        }
        prev_upper = is_upper;
    }
    SENTENCE_PROPER_NOUNS.contains(&part)
}

/// A model's records as the middle of an English sentence names them
/// (`PermissionRefusalUtil.getRecordsInSentence` / `toSentenceTerm`).
pub fn records_in_sentence(table: &ChTableDescriptor) -> String {
    let raw = if !table.plural_name.is_empty() {
        table.plural_name
    } else if !table.singular_name.is_empty() {
        table.singular_name
    } else {
        return "these records".to_string();
    };
    raw.split_whitespace()
        .map(|word| {
            word.split('-')
                .map(|part| {
                    if keeps_sentence_case(part) {
                        part.to_string()
                    } else {
                        part.to_lowercase()
                    }
                })
                .collect::<Vec<_>>()
                .join("-")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The permissions that let a caller do `op` on `table`: the model's own
/// `accessControl` list (empty: nobody may), borrowed directly from the IR.
pub fn required_table_permissions_slice(
    table: &ChTableDescriptor,
    op: OperationKind,
) -> &'static [&'static str] {
    match op {
        OperationKind::Read => table.read_permissions(),
        OperationKind::Create => table.create_permissions(),
        OperationKind::Update => table.update_permissions(),
        OperationKind::Delete => table.delete_permissions(),
    }
}

/// The permissions that let a caller do `op` on `table`: the model's own
/// `accessControl` list (empty: nobody may).
pub fn required_table_permissions(table: &ChTableDescriptor, op: OperationKind) -> Vec<String> {
    required_table_permissions_slice(table, op)
        .iter()
        .map(ToString::to_string)
        .collect()
}

/// The `*AllOperationalResources` permission that also lets a caller do `op`
/// on an `@OperationalResource` table (`HeldPermissionsUtil.getModelWildcard`).
pub const fn table_wildcard(table: &ChTableDescriptor, op: OperationKind) -> Option<&'static str> {
    if !table.is_operational_resource {
        return None;
    }
    Some(match op {
        OperationKind::Read => "ReadAllOperationalResources",
        OperationKind::Create => "CreateAllOperationalResources",
        OperationKind::Update => "EditAllOperationalResources",
        OperationKind::Delete => "DeleteAllOperationalResources",
    })
}

/// The permissions whose allow rows let a caller do `op` on `table`: its
/// list, and its wildcard unless a block with no labels takes that away or
/// nobody may (`HeldPermissionsUtil.getGrantingPermissions`).
pub fn granting_table_permissions(
    table: &ChTableDescriptor,
    op: OperationKind,
    blocked: &BTreeSet<String>,
) -> Vec<String> {
    let mut granting = required_table_permissions(table, op);
    if let Some(wildcard) = table_wildcard(table, op) {
        if !granting.is_empty()
            && !granting.iter().any(|p| p == wildcard)
            && !blocked.contains(wildcard)
        {
            granting.push(wildcard.to_string());
        }
    }
    granting
}

/// Whether a caller holding `permissions`, and blocked table-wide from
/// `blocked`, may do `op` on `table` (`ModelPermission
/// .checkModelLevelPermissions`): an allow row for a granting permission,
/// and no block with no labels on any of the table's own.
pub fn may_operate_on_table(
    permissions: &BTreeSet<String>,
    blocked: &BTreeSet<String>,
    table: &ChTableDescriptor,
    op: OperationKind,
) -> bool {
    let granted = granting_table_permissions(table, op, blocked)
        .iter()
        .any(|p| permissions.contains(p));
    granted
        && !required_table_permissions(table, op)
            .iter()
            .any(|p| blocked.contains(p))
}

/// Whether `held` lets the caller perform `op` on `col` of `table`
/// (`HeldPermissionsUtil.holdsColumnPermission`).
pub fn holds_column_permission(
    held: &HeldPermissions,
    table: &ChTableDescriptor,
    op: OperationKind,
    col: &ChColumnDescriptor,
) -> bool {
    let col_perms = match op {
        OperationKind::Read => col.read_permissions(),
        OperationKind::Create => col.create_permissions(),
        OperationKind::Update => col.update_permissions(),
        OperationKind::Delete => return false,
    };
    if col_perms.is_empty() {
        return false;
    }
    if col_perms.iter().any(|p| held.blocked.contains(*p)) {
        return false;
    }
    if col_perms
        .iter()
        .any(|p| *p == "Public" || held.allowed.contains(*p))
    {
        return true;
    }
    let table_perms = required_table_permissions_slice(table, op);
    if table_perms.is_empty() || !table_perms.iter().all(|tp| col_perms.contains(tp)) {
        return false;
    }
    table_wildcard(table, op)
        .is_some_and(|wc| held.allowed.contains(wc) && !held.blocked.contains(wc))
}

/// All columns on `table` (excluding system/synthetic columns) that `held` may
/// not access for `op` (`ModelPermission.getModelColumnsByPermissions`).
pub fn denied_columns_for_table(
    held: &HeldPermissions,
    table: &ChTableDescriptor,
    op: OperationKind,
) -> BTreeSet<String> {
    if op == OperationKind::Delete {
        return BTreeSet::new();
    }
    table
        .columns()
        .iter()
        .filter(|col| {
            !EXCLUDED_ANALYTICS_COLUMNS.contains(&col.key)
                && !holds_column_permission(held, table, op, col)
        })
        .map(|col| col.key.to_string())
        .collect()
}

/// Builds a [`HeldPermissions`] view for `caller` in `project_id`, preferring
/// its full [`UserPermission`] rows (which carry team names & scopes) when present
/// and falling back to flat `permissions` / `blocked_permissions` otherwise.
pub fn held_permissions_for_caller(
    caller: &CallerContext,
    project_id: Option<&str>,
) -> HeldPermissions {
    if let Some(rows) = project_id.and_then(|p| caller.permission_rows.get(p)) {
        return HeldPermissions::from_rows(rows, &[]);
    }
    let mut rows = Vec::with_capacity(caller.permissions.len() + caller.blocked_permissions.len());
    for perm in &caller.permissions {
        rows.push(UserPermission {
            permission: perm.clone(),
            label_ids: Vec::new(),
            is_block_permission: false,
            scope: None,
            team_id: None,
            team_name: None,
        });
    }
    for perm in &caller.blocked_permissions {
        rows.push(UserPermission {
            permission: perm.clone(),
            label_ids: Vec::new(),
            is_block_permission: true,
            scope: None,
            team_id: None,
            team_name: None,
        });
    }
    HeldPermissions::from_rows(&rows, &[])
}

/// Checks table-level permissions for `op` on `table` in Node's exact order and
/// `PermissionRefusalUtil` wording (`ModelPermission.checkModelLevelPermissions`).
pub fn check_table_level_permissions(
    held: &HeldPermissions,
    table: &ChTableDescriptor,
    op: OperationKind,
) -> Result<(), ScopeError> {
    let model_perms = required_table_permissions_slice(table, op);
    let wildcard = table_wildcard(table, op);
    let granted = !model_perms.is_empty()
        && (model_perms.iter().any(|p| held.allowed.contains(*p))
            || wildcard.is_some_and(|w| held.allowed.contains(w) && !held.blocked.contains(w)));
    if !granted {
        let titled: Vec<TitledPermission> = model_perms
            .iter()
            .filter_map(|&p| permission_title(p).map(|t| (p, t)))
            .collect();
        if titled.is_empty() {
            return Err(ScopeError::NotAuthorized(nobody_may_refusal(
                table.singular_name,
                op.as_db_request_type(),
            )));
        }
        return Err(ScopeError::NotAuthorized(missing_permission_refusal(
            op.as_str(),
            &records_in_sentence(table),
            &titled,
            None,
        )));
    }
    if let Some(clause) = held.block_clause(model_perms) {
        return Err(ScopeError::NotAuthorized(format!(
            "You are not authorized to {} {} because {clause}.",
            op.as_str(),
            table.singular_name
        )));
    }
    Ok(())
}

/// Checks table-level read access required by a write (`ModelPermission.checkModelLevelReadForWrite`
/// / `PermissionRefusalUtil.getReadForWriteRefusal`).
pub fn check_table_level_read_for_write(
    held: &HeldPermissions,
    table: &ChTableDescriptor,
    op: OperationKind,
) -> Result<(), ScopeError> {
    let read_perms = table.read_permissions();
    if let Some(clause) = held.block_clause(read_perms) {
        return Err(ScopeError::NotAuthorized(format!(
            "You are not authorized to {} {} because you may not read it: {clause}.",
            op.as_str(),
            table.singular_name
        )));
    }
    let wildcard = table_wildcard(table, OperationKind::Read);
    let granted = !read_perms.is_empty()
        && (read_perms.iter().any(|p| held.allowed.contains(*p))
            || wildcard.is_some_and(|w| held.allowed.contains(w) && !held.blocked.contains(w)));
    if granted {
        return Ok(());
    }
    let titled: Vec<TitledPermission> = read_perms
        .iter()
        .filter_map(|&p| permission_title(p).map(|t| (p, t)))
        .collect();
    if titled.is_empty() {
        return Err(ScopeError::NotAuthorized(
            read_for_write_nobody_may_refusal(table.singular_name, op.as_db_request_type()),
        ));
    }
    let because = if op == OperationKind::Create {
        "creating a record needs permission to read it too"
    } else {
        "changing or deleting a record needs permission to read it too"
    };
    Err(ScopeError::NotAuthorized(missing_permission_refusal(
        op.as_str(),
        &records_in_sentence(table),
        &titled,
        Some(because),
    )))
}

/// Context in which a read request references a column, choosing the exact
/// `ColumnRefusalMessage` sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnCheckKind {
    /// Column referenced in `query` filter.
    Query,
    /// Column referenced in `select` or `groupBy` or `aggregateBy`.
    Select,
    /// Column referenced in `sort`.
    Sort,
}

/// Columns referenced by a request, separated by clause so refusals match
/// Node's `ColumnRefusalMessage` (`query`, `select`, `sort`).
#[derive(Debug, Clone, Copy, Default)]
pub struct CheckedColumns<'a> {
    /// Columns named in the `query` filter map.
    pub query: &'a [String],
    /// Columns named in `select`, `groupBy`, or `aggregateBy`.
    pub select: &'a [String],
    /// Columns named in `sort`.
    pub sort: &'a [String],
}

/// Builds a Node-identical column refusal (`ColumnRefusalMessage`).
pub fn column_refusal(
    table: &ChTableDescriptor,
    op: OperationKind,
    kind: ColumnCheckKind,
    col_name: &str,
) -> ScopeError {
    let col = table.find_column(col_name);
    if op.is_write() {
        let perms = col
            .map(|c| {
                if op == OperationKind::Update {
                    c.update_permissions()
                } else {
                    c.create_permissions()
                }
            })
            .unwrap_or(&[]);
        return ScopeError::BadData(format!(
            "User is not allowed to {} on {col_name} column of {}. {}",
            op.as_str(),
            table.singular_name,
            column_who_may(op.as_str(), perms)
        ));
    }
    let perms = col.map(ChColumnDescriptor::read_permissions).unwrap_or(&[]);
    let msg = match kind {
        ColumnCheckKind::Query => column_query_refusal(col_name, perms),
        ColumnCheckKind::Select => column_select_refusal(col_name, perms),
        ColumnCheckKind::Sort => column_sort_refusal(col_name, perms),
    };
    ScopeError::NotAuthorized(msg)
}

fn check_columns_against_denied(
    table: &ChTableDescriptor,
    op: OperationKind,
    checked: CheckedColumns<'_>,
    denied: &BTreeSet<String>,
) -> Result<(), ScopeError> {
    for (kind, cols) in [
        (ColumnCheckKind::Query, checked.query),
        (ColumnCheckKind::Select, checked.select),
        (ColumnCheckKind::Sort, checked.sort),
    ] {
        for col in cols {
            if EXCLUDED_ANALYTICS_COLUMNS.contains(&col.as_str()) {
                continue;
            }
            if denied.contains(col) {
                return Err(column_refusal(table, op, kind, col));
            }
        }
    }
    Ok(())
}

/// Returns the required [`PlanType`] for `(table, op)` from `ou-schema-ir`'s
/// `table_billing_access_control`, if any.
pub fn required_table_billing_plan(
    table: &ChTableDescriptor,
    op: OperationKind,
) -> Option<PlanType> {
    let bac = table.table_billing_access_control?;
    let raw = match op {
        OperationKind::Create => bac.create,
        OperationKind::Read => bac.read,
        OperationKind::Update => bac.update,
        OperationKind::Delete => bac.delete,
    }?;
    PlanType::parse(raw)
}

/// Enforces ClickHouse `TableBillingAccessControl` and unpaid-subscription lockout
/// (`AnalyticsDatabase/ModelPermission.ts:2217-2261`).
pub fn check_table_billing_permissions(
    is_billing_enabled: bool,
    is_root_or_master_admin: bool,
    has_tenant_id: bool,
    current_plan: Option<PlanType>,
    is_subscription_unpaid: bool,
    table: &ChTableDescriptor,
    op: OperationKind,
) -> Result<(), ScopeError> {
    if !is_billing_enabled || is_root_or_master_admin {
        return Ok(());
    }
    if is_subscription_unpaid && !table.allow_access_if_subscription_is_unpaid {
        return Err(ScopeError::PaymentRequired(
            SUBSCRIPTION_UNPAID_MESSAGE.to_string(),
        ));
    }
    let required_plan = required_table_billing_plan(table, op);
    let Some(current_plan) = current_plan else {
        if has_tenant_id
            && (!table.allow_access_if_subscription_is_unpaid
                || required_plan.is_some_and(|required| !PlanType::Free.satisfies(required)))
        {
            return Err(ScopeError::NotAuthorized(PLAN_UNKNOWN_MESSAGE.to_string()));
        }
        return Ok(());
    };
    if let Some(required) = required_plan {
        if !current_plan.satisfies(required) {
            return Err(ScopeError::PaymentRequired(plan_required_message(required)));
        }
    }
    Ok(())
}

/// Extracts every column referenced by a ClickHouse wire `query`, recursively expanding
/// `MultiSearch.fields` (both top-level and inside operator arrays) and `QUERY_OR_GROUPS_KEY`
/// branches (`QueryColumnsCompared.ts:41-43`, `#16528`).
pub fn extract_query_columns(query: &Map<String, Value>) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    collect_query_columns(query, true, 0, &mut seen, &mut out);
    out
}

/// Like [`extract_query_columns`], skipping `null` filter values (used by `AuditLogHiddenReads`
/// so `{ "changes": null }` is treated as no filter).
pub(crate) fn extract_non_null_query_columns(query: &Map<String, Value>) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    collect_query_columns(query, false, 0, &mut seen, &mut out);
    out
}

fn push_unique_col(col: &str, seen: &mut BTreeSet<String>, out: &mut Vec<String>) {
    if !col.is_empty() && seen.insert(col.to_string()) {
        out.push(col.to_string());
    }
}

fn multi_search_fields(value: &Value) -> Option<&[Value]> {
    let obj = value.as_object()?;
    if obj.get("_type").and_then(Value::as_str) != Some("MultiSearch") {
        return None;
    }
    obj.get("fields")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
}

fn collect_query_columns(
    query: &Map<String, Value>,
    include_null_keys: bool,
    depth: usize,
    seen: &mut BTreeSet<String>,
    out: &mut Vec<String>,
) {
    if depth >= 16 {
        return;
    }
    for (key, value) in query {
        if !include_null_keys && value.is_null() {
            continue;
        }
        if key == QUERY_OR_GROUPS_KEY {
            if let Some(branches) = value.as_array() {
                for branch in branches {
                    if let Some(map) = branch.as_object() {
                        collect_query_columns(map, include_null_keys, depth + 1, seen, out);
                    }
                }
            }
            continue;
        }
        if let Some(fields) = multi_search_fields(value) {
            for field in fields.iter().filter_map(Value::as_str) {
                push_unique_col(field, seen, out);
            }
            if include_null_keys {
                push_unique_col(key, seen, out);
            }
            continue;
        }
        if let Some(items) = value.as_array() {
            let mut has_non_multi_search = false;
            for item in items {
                if let Some(fields) = multi_search_fields(item) {
                    for field in fields.iter().filter_map(Value::as_str) {
                        push_unique_col(field, seen, out);
                    }
                } else {
                    has_non_multi_search = true;
                }
            }
            if has_non_multi_search || items.is_empty() || include_null_keys {
                push_unique_col(key, seen, out);
            }
            continue;
        }
        push_unique_col(key, seen, out);
    }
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
    authorize_and_scope_query_with_columns(
        caller,
        table,
        op,
        query,
        CheckedColumns {
            query: &[],
            select: requested_columns,
            sort: &[],
        },
    )
}

/// Like [`authorize_and_scope_query`], taking columns separated by clause
/// (`query`, `select`/`groupBy`, `sort`) so refusals match Node's
/// `ColumnRefusalMessage` verbatim.
pub fn authorize_and_scope_query_with_columns(
    caller: &CallerContext,
    table: &ChTableDescriptor,
    op: OperationKind,
    query: &mut Map<String, Value>,
    checked: CheckedColumns<'_>,
) -> Result<TelemetryReadScope, ScopeError> {
    if query.contains_key(QUERY_OR_GROUPS_KEY) {
        return Err(ScopeError::BadData(format!(
            "Invalid query. Cannot query on {} - {QUERY_OR_GROUPS_KEY}. Column does not exist.",
            table.singular_name
        )));
    }
    if query
        .values()
        .any(crate::query_rewrites::contains_bound_watchlist_operator)
    {
        return Err(ScopeError::BadData(
            "Invalid query operator in request.".to_string(),
        ));
    }

    if op.is_write() && !caller.can_write {
        return Err(ScopeError::NotAuthorized(
            READ_ONLY_CREDENTIAL_MESSAGE.to_string(),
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
        return scope_to_audience(caller, table, op, query);
    }

    // Who the caller is comes before the project and what it may do, in
    // the analytics database's own words (`ModelPermission.checkIfUserIsLoggedIn`):
    // no analytics table is public, and nothing before it asks for credentials.
    if caller.is_anonymous() {
        return Err(ScopeError::NotAuthenticated(format!(
            "Authenticated user or a valid API key is needed to {} record of {}.",
            op.as_str(),
            table.singular_name
        )));
    }

    // Extract all columns compared by `query` (including `MultiSearch.fields`) BEFORE
    // mutating `query` with tenant/scope predicates so no caller can bypass column RBAC.
    let compared = checked.query.iter().cloned();
    let merged_query_cols = each_once(compared.chain(extract_query_columns(query)));
    let checked = CheckedColumns {
        query: &merged_query_cols,
        select: checked.select,
        sort: checked.sort,
    };

    if caller.is_multi_tenant_query {
        return authorize_and_scope_multi_tenant_read(caller, table, query, checked);
    }

    // Single-tenant scoping
    let Some(ref tenant) = caller.tenant_id else {
        return Err(ScopeError::BadData(
            "Project ID is required. Please pass the project ID in the 'tenantid' header."
                .to_string(),
        ));
    };
    query.insert("projectId".to_string(), Value::String(tenant.clone()));

    let held = held_permissions_for_caller(caller, Some(tenant.as_str()));

    // Table-level RBAC check (`ModelPermission.checkModelLevelPermissions`)
    check_table_level_permissions(&held, table, op)?;

    // Table-level billing plan gate & unpaid subscription lockout (`#16529`)
    check_table_billing_permissions(
        caller.is_billing_enabled,
        caller.is_root || caller.is_master_admin,
        true,
        caller.effective_current_plan(),
        caller.effective_is_subscription_unpaid(),
        table,
        op,
    )?;

    // A write requires read access too (`ModelPermission.checkModelLevelReadForWrite`).
    // For Create, Node checks it on @OwnedThrough models; for Update/Delete, always.
    let owned = owned_through_for_table(table.table_name);
    if matches!(op, OperationKind::Update | OperationKind::Delete)
        || (op == OperationKind::Create && owned.is_some())
    {
        check_table_level_read_for_write(&held, table, op)?;
    }

    // Column-level RBAC check: merge schema-derived denials with any caller-level denials.
    let mut effective_denied = denied_columns_for_table(&held, table, op);
    effective_denied.extend(caller.denied_columns.iter().cloned());
    check_columns_against_denied(table, op, checked, &effective_denied)?;

    // Compute @OwnedThrough scope + LlmConversationPrivacy on SpanItemV3
    let mut read_scope = TelemetryReadScope {
        readable_ids: caller.readable_resource_ids.clone(),
        blocked_ids: caller.blocked_resource_ids.clone(),
    };

    if let Some(owned) = owned {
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
        leave_out_accounts(table, &caller.blocked_cloud_account_ids, query);
        return Ok(effective_scope);
    }

    Ok(read_scope)
}

/// Multi-tenant read authorization and per-project OR scoping
/// (`ModelPermission.addTenantScopeToQuery`).
fn authorize_and_scope_multi_tenant_read(
    caller: &CallerContext,
    table: &ChTableDescriptor,
    query: &mut Map<String, Value>,
    checked: CheckedColumns<'_>,
) -> Result<TelemetryReadScope, ScopeError> {
    let owned = owned_through_for_table(table.table_name);

    // Per-project scopes resolved by `ReadScopes::scope_across_projects`
    if !caller.project_scopes.is_empty() {
        let mut last_refusal = caller.multi_tenant_refusal.clone();
        let mut surviving: Vec<(&String, &ProjectReadScope)> = Vec::new();
        for project_id in &caller.allowed_project_ids {
            let Some(proj_scope) = caller.project_scopes.get(project_id) else {
                continue;
            };
            let (plan, unpaid) = caller.project_plans.get(project_id).copied().unwrap_or((
                caller.effective_current_plan(),
                caller.effective_is_subscription_unpaid(),
            ));
            if let Err(err) = check_table_billing_permissions(
                caller.is_billing_enabled,
                false,
                true,
                plan,
                unpaid,
                table,
                OperationKind::Read,
            ) {
                last_refusal = Some(err.to_string());
                continue;
            }
            let mut denied = proj_scope.denied_columns.clone();
            denied.extend(caller.denied_columns.iter().cloned());
            if let Err(err) =
                check_columns_against_denied(table, OperationKind::Read, checked, &denied)
            {
                last_refusal = Some(err.to_string());
                continue;
            }
            surviving.push((project_id, proj_scope));
        }

        if surviving.is_empty() {
            return Err(ScopeError::NotAuthorized(last_refusal.unwrap_or_else(
                || format!("Does not have permission to read {}", table.singular_name),
            )));
        }

        let surviving_ids: Vec<String> = surviving.iter().map(|(p, _)| (*p).clone()).collect();
        query.insert(
            "projectId".to_string(),
            serde_json::json!({ "_type": "Includes", "value": surviving_ids }),
        );

        let all_project_wide = surviving.iter().all(|(_, s)| {
            s.as_telemetry_scope().is_project_wide() && s.blocked_cloud_account_ids.is_empty()
        });
        if all_project_wide || owned.is_none() {
            return Ok(TelemetryReadScope::unrestricted());
        }

        let Some(owned) = owned else {
            return Ok(TelemetryReadScope::unrestricted());
        };

        // Scope each surviving project independently and OR the branches, so
        // whole-project reads are never dropped when sibling projects are narrowed.
        let caller_fk_filter = query.remove(owned.fk_column);
        let caller_exception_scope = query.remove("exceptionScope");
        let caller_start_time = query.get("startTime").cloned();
        let caller_time = query.get("time").cloned();

        let mut or_branches: Vec<Value> = Vec::with_capacity(surviving.len());
        let mut union_blocked: BTreeSet<String> = BTreeSet::new();
        let mut any_project_wide = false;
        let mut union_readable: BTreeSet<String> = BTreeSet::new();

        for (project_id, proj_scope) in &surviving {
            let scope = proj_scope.as_telemetry_scope();
            union_blocked.extend(scope.normalized_blocked_ids());
            match scope.normalized_readable_ids() {
                None => any_project_wide = true,
                Some(ids) => union_readable.extend(ids),
            }

            let mut branch = Map::new();
            branch.insert(
                "projectId".to_string(),
                Value::String((*project_id).clone()),
            );
            if let Some(ref fk_val) = caller_fk_filter {
                branch.insert(owned.fk_column.to_string(), fk_val.clone());
            }
            if let Some(ref exc_scope) = caller_exception_scope {
                branch.insert("exceptionScope".to_string(), exc_scope.clone());
                if let Some(ref st) = caller_start_time {
                    branch.insert("startTime".to_string(), st.clone());
                } else if let Some(ref t) = caller_time {
                    branch.insert("time".to_string(), t.clone());
                }
            }
            scope.apply_to_query(&mut branch, owned.fk_column)?;
            leave_out_accounts(table, &proj_scope.blocked_cloud_account_ids, &mut branch);
            or_branches.push(Value::Object(branch));
        }

        query.insert(QUERY_OR_GROUPS_KEY.to_string(), Value::Array(or_branches));
        return Ok(TelemetryReadScope {
            readable_ids: if any_project_wide {
                None
            } else {
                Some(union_readable.into_iter().collect())
            },
            blocked_ids: union_blocked.into_iter().collect(),
        });
    }

    // If `scope_across_projects` refused every project, surface the last project's refusal.
    if caller.allowed_project_ids.is_empty() {
        if let Some(ref refusal) = caller.multi_tenant_refusal {
            return Err(ScopeError::NotAuthorized(refusal.clone()));
        }
    }

    // Flat multi-tenant caller (e.g. constructed directly without `ReadScopes`).
    let held = held_permissions_for_caller(caller, None);
    check_table_level_permissions(&held, table, OperationKind::Read)?;
    let surviving_projects: Vec<String> = if caller.project_plans.is_empty() {
        check_table_billing_permissions(
            caller.is_billing_enabled,
            false,
            !caller.allowed_project_ids.is_empty(),
            caller.effective_current_plan(),
            caller.effective_is_subscription_unpaid(),
            table,
            OperationKind::Read,
        )?;
        caller.allowed_project_ids.clone()
    } else {
        let mut last_refusal = caller.multi_tenant_refusal.clone();
        let mut kept = Vec::new();
        for project_id in &caller.allowed_project_ids {
            let (plan, unpaid) = caller.project_plans.get(project_id).copied().unwrap_or((
                caller.effective_current_plan(),
                caller.effective_is_subscription_unpaid(),
            ));
            if let Err(err) = check_table_billing_permissions(
                caller.is_billing_enabled,
                false,
                true,
                plan,
                unpaid,
                table,
                OperationKind::Read,
            ) {
                last_refusal = Some(err.to_string());
                continue;
            }
            kept.push(project_id.clone());
        }
        if kept.is_empty() && !caller.allowed_project_ids.is_empty() {
            return Err(ScopeError::NotAuthorized(last_refusal.unwrap_or_else(
                || format!("Does not have permission to read {}", table.singular_name),
            )));
        }
        kept
    };

    let mut effective_denied = denied_columns_for_table(&held, table, OperationKind::Read);
    effective_denied.extend(caller.denied_columns.iter().cloned());
    check_columns_against_denied(table, OperationKind::Read, checked, &effective_denied)?;

    if surviving_projects.is_empty() {
        query.insert(
            "projectId".to_string(),
            serde_json::json!({ "_type": "Includes", "value": [NO_RESOURCE_ID] }),
        );
    } else {
        query.insert(
            "projectId".to_string(),
            serde_json::json!({ "_type": "Includes", "value": surviving_projects }),
        );
    }

    let mut read_scope = TelemetryReadScope {
        readable_ids: caller.readable_resource_ids.clone(),
        blocked_ids: caller.blocked_resource_ids.clone(),
    };
    if let Some(owned) = owned {
        if owned.llm_privacy && !caller.may_read_llm_restricted() {
            read_scope = read_scope.with_blocked_services(&caller.llm_restricted_service_ids);
        }
        read_scope.apply_to_query(query, owned.fk_column)?;
        leave_out_accounts(table, &caller.blocked_cloud_account_ids, query);
    }
    Ok(read_scope)
}

/// Whether `held`'s grants for `op` on `table` reach rows that name no owning
/// resource (`ModelPermission.reachesRowsOfNoResource`): a project-wide grant
/// or an Owned grant does; a grant limited to labels never does.
pub fn reaches_rows_of_no_resource(
    held: &HeldPermissions,
    table: &ChTableDescriptor,
    op: OperationKind,
) -> bool {
    if check_table_level_permissions(held, table, op).is_err() {
        return false;
    }
    let blocked: BTreeSet<String> = held.blocked.iter().cloned().collect();
    let granting = granting_table_permissions(table, op, &blocked);
    held.rows
        .iter()
        .filter(|row| !row.is_block_row() && granting.contains(&row.permission))
        .any(|row| row.is_project_wide() || row.scope == Some(PermissionScope::Owned))
}

/// Checks `@OwnedThrough` scope on a row being created (`ModelPermission.checkCreateScope`),
/// including `reachesRowsOfNoResource` when the table's `@OwnedThrough` spec sets
/// `include_unattributed`.
pub fn check_create_row_scope(
    caller: &CallerContext,
    table: &ChTableDescriptor,
    row: &Map<String, Value>,
) -> Result<(), ScopeError> {
    let Some(owned) = owned_through_for_table(table.table_name) else {
        return Ok(());
    };
    check_create_row_scope_with_spec(caller, table, owned, row)
}

/// Checks `@OwnedThrough` scope on a row being created against an explicit
/// [`OwnedThroughSpec`].
pub fn check_create_row_scope_with_spec(
    caller: &CallerContext,
    table: &ChTableDescriptor,
    owned: &OwnedThroughSpec,
    row: &Map<String, Value>,
) -> Result<(), ScopeError> {
    if caller.is_root || caller.is_master_admin {
        return Ok(());
    }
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
            let held = held_permissions_for_caller(caller, caller.tenant_id.as_deref());
            let allowed_unattributed = owned.include_unattributed
                && reaches_rows_of_no_resource(&held, table, OperationKind::Read)
                && reaches_rows_of_no_resource(&held, table, OperationKind::Create);
            if !allowed_unattributed {
                return Err(ScopeError::NotAuthorized(format!(
                    "{reach}, and not for one that names no {}: that belongs to the whole project.",
                    owned.fk_title
                )));
            }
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

#[cfg(test)]
mod debug_redaction_tests {
    use super::*;

    #[test]
    fn caller_context_redacts_api_key_in_debug() {
        let ctx = CallerContext {
            tenant_id: Some("t-1".into()),
            api_key: Some("secret-analytics-api-key-999".into()),
            ..CallerContext::default()
        };
        let printed = format!("{ctx:?}");
        assert!(printed.contains("[REDACTED]"));
        assert!(!printed.contains("secret-analytics-api-key-999"));
    }
}
