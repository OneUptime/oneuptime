//! Caller context, permission models, subscription plans, and structured database/RBAC errors
//! matching OneUptime's `DatabaseCommonInteractionProps` and `Permission.ts`.

use crate::metadata::is_scope_exempt_permission;
use crate::read_audience::ReadAudience;
use crate::record_actor::RecordActorType;
use ou_wire::{build_error_response, ErrorField, ExceptionCode, WireErrorResponse};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map};
use std::collections::HashMap;
use thiserror::Error;
use uuid::Uuid;

/// What a connection that may only read is told of a change
/// (`DatabaseCommonInteractionPropsUtil.READ_ONLY_CREDENTIAL_MESSAGE`): only an MCP client is
/// ever connected that way.
pub const READ_ONLY_CREDENTIAL_MESSAGE: &str = "This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access.";

/// What somebody is told whose project asks for single sign-on, and who signed in another way
/// (`SsoAuthorizationException`): the Dashboard offers the single sign-on by it.
pub const SSO_REQUIRED_MESSAGE: &str = "SSO Authorization Required";

/// CRUD operation kind evaluated by the permission and query layers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DatabaseRequestType {
    /// Insert a new row.
    Create,
    /// Query, count, or fetch rows.
    Read,
    /// Modify existing row(s).
    Update,
    /// Delete row(s).
    Delete,
}

impl DatabaseRequestType {
    /// Lowercase operation verb for refusal messages and audit events.
    pub const fn verb(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Read => "read",
            Self::Update => "update",
            Self::Delete => "delete",
        }
    }

    /// Returns `true` for Create, Update, and Delete.
    pub const fn is_write(self) -> bool {
        !matches!(self, Self::Read)
    }
}

/// Caller identity class matching `packages/Common/Types/UserType.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UserType {
    /// Project API key credential.
    #[serde(rename = "API")]
    Api,
    /// Interactive signed-in user or MCP OAuth delegated user.
    User,
    /// Instance-wide master administrator or master API key.
    MasterAdmin,
    /// Unauthenticated public caller.
    Public,
    /// Automated workflow step executing as a project principal.
    Workflow,
}

/// Narrowing scope attached to a `UserPermission` row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PermissionScope {
    /// Reaches all records in the project (unless narrowed by labels).
    All,
    /// Reaches only records owned by the caller or the granting team.
    Owned,
    /// Reaches only records carrying one of the row's labels.
    Labels,
}

/// Billing subscription plan tier ordered from lowest (`Free`) to highest (`Enterprise`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum PlanType {
    /// Free tier (rank 0).
    Free = 0,
    /// Growth tier (rank 1).
    Growth = 1,
    /// Scale tier (rank 2).
    Scale = 2,
    /// Enterprise tier (rank 3).
    Enterprise = 3,
}

impl PlanType {
    /// Parses a plan tier name case-insensitively.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "free" => Some(Self::Free),
            "growth" => Some(Self::Growth),
            "scale" => Some(Self::Scale),
            "enterprise" => Some(Self::Enterprise),
            _ => None,
        }
    }

    /// Returns `true` if `self` satisfies a gate requiring `required`.
    pub const fn satisfies(self, required: Self) -> bool {
        (self as u8) >= (required as u8)
    }

    /// Canonical display name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Free => "Free",
            Self::Growth => "Growth",
            Self::Scale => "Scale",
            Self::Enterprise => "Enterprise",
        }
    }
}

/// Single allow or block permission row granted on a team or API key.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(not(test), derive(Clone))]
#[serde(rename_all = "camelCase")]
pub struct UserPermission {
    /// OneUptime `Permission` enum name (e.g. `"ReadIncident"`, `"ProjectAdmin"`).
    pub permission: String,
    /// Label UUIDs narrowing this allow or block row (empty = unlabelled / table-wide).
    #[serde(default)]
    pub label_ids: Vec<String>,
    /// When `true`, revokes `permission` (table-wide if `label_ids` is empty, or for matching labels).
    #[serde(default)]
    pub is_block_permission: bool,
    /// Optional grant scope (`All`, `Owned`, `Labels`).
    #[serde(default)]
    pub scope: Option<PermissionScope>,
    /// Team ID that granted or blocked this permission row, if from a team membership.
    #[serde(default)]
    pub team_id: Option<String>,
    /// Human-readable team name for refusal messages when blocked.
    #[serde(default)]
    pub team_name: Option<String>,
}

#[cfg(test)]
thread_local! {
    /// How many permission rows this thread copied. Somebody may hold very many.
    pub(crate) static ROWS_COPIED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// As derived, and counted in this crate's own tests.
#[cfg(test)]
impl Clone for UserPermission {
    fn clone(&self) -> Self {
        ROWS_COPIED.set(ROWS_COPIED.get() + 1);
        Self {
            permission: self.permission.clone(),
            label_ids: self.label_ids.clone(),
            is_block_permission: self.is_block_permission,
            scope: self.scope,
            team_id: self.team_id.clone(),
            team_name: self.team_name.clone(),
        }
    }
}

impl UserPermission {
    /// Creates an allow permission row with no labels and `All` scope.
    pub fn allow(permission: impl Into<String>) -> Self {
        Self {
            permission: permission.into(),
            label_ids: Vec::new(),
            is_block_permission: false,
            scope: Some(PermissionScope::All),
            team_id: None,
            team_name: None,
        }
    }

    /// Creates a block permission row (table-wide unless labels are added).
    pub fn block(permission: impl Into<String>) -> Self {
        Self {
            permission: permission.into(),
            label_ids: Vec::new(),
            is_block_permission: true,
            scope: None,
            team_id: None,
            team_name: None,
        }
    }

    /// Attaches label IDs (normalized to trimmed lowercase) to this permission row.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_labels<I, S>(mut self, labels: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.label_ids = labels
            .into_iter()
            .map(|s| s.into().trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        self
    }

    /// Sets the `PermissionScope` on this row.
    pub const fn with_scope(mut self, scope: PermissionScope) -> Self {
        self.scope = Some(scope);
        self
    }

    /// Attaches the granting/blocking team ID and optional human-readable team name.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_team(
        mut self,
        team_id: impl Into<String>,
        team_name: Option<impl Into<String>>,
    ) -> Self {
        self.team_id = Some(team_id.into().trim().to_ascii_lowercase());
        self.team_name = team_name.map(Into::into);
        self
    }

    /// Returns `true` if this row is a block row.
    pub const fn is_block_row(&self) -> bool {
        self.is_block_permission
    }

    /// Returns `true` if this row is an allow row.
    pub const fn is_allow_row(&self) -> bool {
        !self.is_block_permission
    }

    /// Returns `true` if this row carries one or more label IDs.
    pub fn has_labels(&self) -> bool {
        !self.label_ids.is_empty()
    }

    /// Exact parity with `isLimitedToLabels` in `Permission.ts`:
    /// labels narrow any row except an `Owned` row or an `All` row of a scope-exempt role.
    pub fn is_limited_to_labels(&self) -> bool {
        if self.label_ids.is_empty() {
            return false;
        }
        if self.scope == Some(PermissionScope::Owned) {
            return false;
        }
        !(self.scope == Some(PermissionScope::All) && is_scope_exempt_permission(&self.permission))
    }

    /// Exact parity with `HeldPermissionsUtil.isProjectWideRow`:
    /// whether this allow row reaches every record of the project.
    pub fn is_project_wide(&self) -> bool {
        if self.is_block_permission {
            return false;
        }
        if self.scope == Some(PermissionScope::Owned) {
            return is_scope_exempt_permission(&self.permission);
        }
        !self.is_limited_to_labels()
    }

    /// Returns `true` if this allow row is actively scoped to owned records.
    pub fn is_owned_scoped(&self) -> bool {
        self.is_allow_row()
            && self.scope == Some(PermissionScope::Owned)
            && !is_scope_exempt_permission(&self.permission)
    }
}

/// Whether `rows` hold one of `accepted` for every record of the project
/// (`HeldPermissionsUtil.holdsAnyOf` with `projectWideOnly` and `labelledBlocksRefuse`): what
/// hands out something of the whole project, its events say, asks for that. A grant limited to
/// labels or to what its holder owns is not held so, and a block on any of them refuses, one for
/// some labels too.
pub fn holds_project_wide(rows: &[UserPermission], accepted: &[&str]) -> bool {
    let mut is_granted = false;
    for row in rows {
        if !accepted.contains(&row.permission.as_str()) {
            continue;
        }
        if row.is_block_row() {
            return false;
        }
        is_granted |= row.is_project_wide();
    }
    is_granted
}

/// Global user access metadata across all projects the user belongs to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserGlobalAccessPermission {
    /// Project UUIDs the user belongs to.
    #[serde(default)]
    pub project_ids: Vec<String>,
    /// Global permissions held everywhere (e.g. `"CurrentUser"`, `"User"`).
    #[serde(default)]
    pub global_permissions: Vec<String>,
}

/// Per-project permission snapshot for a user or API key.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserTenantAccessPermission {
    /// Allow and block permission rows in this project.
    #[serde(default)]
    pub permissions: Vec<UserPermission>,
    /// `true` when the project requires SSO sign-in that this request has not satisfied yet.
    #[serde(default)]
    pub is_sso_sign_in_awaited: bool,
}

/// The plan a project is on, as Node's `ProjectService.getCurrentPlan` reads it (`CurrentPlan`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPlan {
    /// The plan.
    pub plan: PlanType,
    /// Whether its subscription, or its metered one, is unpaid.
    pub is_subscription_unpaid: bool,
}

/// Where a write came from, when it was not made by the person's own hand (Node's `WriteSource`).
/// For attribution only: no permission check reads it, and the write is the person's - made with
/// their permissions, under their name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WriteSource {
    /// Ask AI, acting for the person: a change they asked for and approved.
    AskAi,
    /// The postmortem editor writing back what people wrote together (#12071): the edits of an
    /// editing session, last made by the person. The incident's feed says the postmortem was
    /// updated once the session closes, not at each write-back.
    PostmortemEditor,
}

/// Where a request came from (Node's `RequestOrigin`), as the email about a change to an account
/// tells its owner: enough to know a phone of their own from somebody else's.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestOrigin {
    /// The client's address, as the trusted proxies tell it.
    pub ip_address: Option<String>,
    /// The place a CDN in front of the server names, when the server is set up to read it.
    pub location: Option<String>,
    /// The device, as its browser or app names it.
    pub device: Option<String>,
}

/// What a workflow's step ran as, for the audit log (Node's `WorkflowRunAsAudit`, #9766): Default,
/// Project Owner or a custom role by its name, and for the last two whose permissions it ran with -
/// the person's or the project API key's that gave them, by name - as the run checked them when it
/// started.
///
/// For the audit trail only: no permission check reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunAsAudit {
    /// The Run As, as stored: `Default`, `ProjectOwner` or `CustomRole`.
    pub run_as: String,
    /// The custom role's name when the run started (`CustomRole` only).
    #[serde(default)]
    pub custom_role_name: Option<String>,
    /// The person who gave the permissions, when a person did.
    #[serde(default)]
    pub given_by_user_id: Option<String>,
    /// The project API key that gave them, when a key did.
    #[serde(default)]
    pub given_by_api_key_id: Option<String>,
    /// The person's name (or email), or the key's name, when the run started.
    #[serde(default)]
    pub given_by_name: Option<String>,
}

/// Complete caller context matching OneUptime's `DatabaseCommonInteractionProps`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InteractionProps {
    /// Internal server root bypass (skips RBAC, edition, plan, and tenant isolation).
    #[serde(default)]
    pub is_root: bool,
    /// Master admin bypass (still enforces `EditionPermissions` on creates/updates).
    #[serde(default)]
    pub is_master_admin: bool,
    /// Identity class of the caller.
    pub user_type: UserType,
    /// Signed-in user's UUID, if any.
    #[serde(default)]
    pub user_id: Option<String>,
    /// Active session UUID, if any.
    #[serde(default)]
    pub session_id: Option<String>,
    /// Single-tenant project UUID, if scoped to one tenant.
    #[serde(default)]
    pub tenant_id: Option<String>,
    /// `true` when the request spans multiple tenants (`is-multi-tenant-query: true`).
    #[serde(default)]
    pub is_multi_tenant_request: bool,
    /// When `true`, skips the table's hooks (`ModelHooks`).
    #[serde(default)]
    pub ignore_hooks: bool,
    /// When `true` (e.g. read-only MCP OAuth grant or read-only credential), refuses all writes with 422.
    #[serde(default)]
    pub is_read_only_credential: bool,
    /// Global permissions and accessible project list.
    #[serde(default)]
    pub user_global_access_permission: Option<UserGlobalAccessPermission>,
    /// Per-project permissions keyed by lowercase project UUID.
    #[serde(default)]
    pub user_tenant_access_permission: HashMap<String, UserTenantAccessPermission>,
    /// Team UUIDs the caller is an accepted member of in the active tenant.
    #[serde(default)]
    pub user_team_ids: Vec<String>,
    /// Active subscription plan for the tenant, if billing is enabled.
    #[serde(default)]
    pub current_plan: Option<PlanType>,
    /// `true` when the tenant's subscription is unpaid/past-due.
    #[serde(default)]
    pub is_subscription_unpaid: bool,
    /// The plans of the caller's projects, by lowercase project UUID, for a read across them: each
    /// project's rows are read on its own plan.
    #[serde(default)]
    pub project_plans: HashMap<String, ProjectPlan>,
    /// Whether the running instance has an active Enterprise Edition license.
    #[serde(default = "default_true")]
    pub is_enterprise_edition: bool,
    /// Project API key UUID for audit attribution.
    #[serde(default)]
    pub api_key_id: Option<String>,
    /// Project API key or `"Master API Key"` label for audit attribution.
    #[serde(default)]
    pub api_key_name: Option<String>,
    /// MCP OAuth grant UUID for audit attribution.
    #[serde(default)]
    pub mcp_oauth_grant_id: Option<String>,
    /// MCP OAuth client name for audit attribution.
    #[serde(default)]
    pub mcp_client_name: Option<String>,
    /// Workflow UUID for audit attribution.
    #[serde(default)]
    pub workflow_id: Option<String>,
    /// Workflow name for audit attribution.
    #[serde(default)]
    pub workflow_name: Option<String>,
    /// What the workflow whose step this is ran as, and with whose permissions, for audit
    /// attribution. The workflow engine sets it on a step's props; a request's props are built from
    /// its credential, never read from its body or headers, so no request sets it.
    #[serde(default)]
    pub workflow_run_as_audit: Option<WorkflowRunAsAudit>,
    /// Workflow IDs that led to this write through record triggers (oldest first, including the
    /// currently running workflow). Used by [`crate::WorkflowTriggerEmitter`] to stop recursive
    /// workflow-write-workflow loops (#21709). Set only by the workflow engine and preserved across
    /// [`Self::on_behalf_of`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workflow_trigger_chain: Vec<String>,
    /// Where the write came from, when it was not the person's own hand. The server sets it on the
    /// write it makes; no request does, so a hook can rely on it (a request's `miscDataProps`, which
    /// reach the hooks as they were sent, cannot say so).
    #[serde(default)]
    pub write_source: Option<WriteSource>,
    /// Where the request came from, for the email a change to an account sends its owner. Read
    /// from the request by the route that writes; none on a write OneUptime makes itself.
    #[serde(default)]
    pub request_origin: Option<RequestOrigin>,
    /// Inbound request correlation ID.
    #[serde(default)]
    pub request_id: Option<String>,
    /// Whether read queries may route to a read replica.
    #[serde(default)]
    pub use_read_replica: bool,
    /// Who reads what a run of OneUptime's own writes, when it reads for them
    /// ([`ReadAudience::read_props`]): each read of these props is narrowed to what all of them
    /// may read. Only with `is_root` ([`Self::audience`]), never a person's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_audience: Option<Box<ReadAudience>>,
}

const fn default_true() -> bool {
    true
}

impl Default for InteractionProps {
    fn default() -> Self {
        Self::public()
    }
}

impl InteractionProps {
    /// Creates an internal root context (`is_root: true`).
    pub fn root() -> Self {
        Self {
            is_root: true,
            is_master_admin: false,
            user_type: UserType::MasterAdmin,
            user_id: None,
            session_id: None,
            tenant_id: None,
            is_multi_tenant_request: false,
            ignore_hooks: false,
            is_read_only_credential: false,
            user_global_access_permission: None,
            user_tenant_access_permission: HashMap::new(),
            user_team_ids: Vec::new(),
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            project_plans: HashMap::new(),
            is_enterprise_edition: true,
            api_key_id: None,
            api_key_name: None,
            mcp_oauth_grant_id: None,
            mcp_client_name: None,
            workflow_id: None,
            workflow_name: None,
            workflow_run_as_audit: None,
            workflow_trigger_chain: Vec::new(),
            write_source: None,
            request_origin: None,
            request_id: None,
            use_read_replica: false,
            read_audience: None,
        }
    }

    /// Creates an internal root context that skips model hooks (`is_root: true, ignore_hooks: true`).
    pub fn root_no_hooks() -> Self {
        Self {
            ignore_hooks: true,
            ..Self::root()
        }
    }

    /// Creates a master-admin context (`is_master_admin: true`, subject to `EditionPermissions`).
    pub fn master_admin(user_id: Option<impl Into<String>>) -> Self {
        Self {
            is_root: false,
            is_master_admin: true,
            user_type: UserType::MasterAdmin,
            user_id: user_id.map(Into::into),
            ..Self::public()
        }
    }

    /// Creates an unauthenticated public caller context.
    pub fn public() -> Self {
        Self {
            is_root: false,
            is_master_admin: false,
            user_type: UserType::Public,
            user_id: None,
            session_id: None,
            tenant_id: None,
            is_multi_tenant_request: false,
            ignore_hooks: false,
            is_read_only_credential: false,
            user_global_access_permission: None,
            user_tenant_access_permission: HashMap::new(),
            user_team_ids: Vec::new(),
            current_plan: None,
            is_subscription_unpaid: false,
            project_plans: HashMap::new(),
            is_enterprise_edition: true,
            api_key_id: None,
            api_key_name: None,
            mcp_oauth_grant_id: None,
            mcp_client_name: None,
            workflow_id: None,
            workflow_name: None,
            workflow_run_as_audit: None,
            workflow_trigger_chain: Vec::new(),
            write_source: None,
            request_origin: None,
            request_id: None,
            use_read_replica: false,
            read_audience: None,
        }
    }

    /// Creates a signed-in user context scoped to a single tenant (or tenantless if `None`).
    pub fn for_user(user_id: impl Into<String>, tenant_id: Option<impl Into<String>>) -> Self {
        Self {
            user_type: UserType::User,
            user_id: Some(user_id.into().trim().to_ascii_lowercase()),
            tenant_id: tenant_id.map(|t| t.into().trim().to_ascii_lowercase()),
            ..Self::public()
        }
    }

    /// Creates a project API key context pinned to `tenant_id`.
    pub fn for_api_key(
        tenant_id: impl Into<String>,
        api_key_id: impl Into<String>,
        api_key_name: Option<impl Into<String>>,
    ) -> Self {
        Self {
            user_type: UserType::Api,
            tenant_id: Some(tenant_id.into().trim().to_ascii_lowercase()),
            api_key_id: Some(api_key_id.into().trim().to_ascii_lowercase()),
            api_key_name: api_key_name.map(Into::into),
            ..Self::public()
        }
    }

    /// The audience these props read for (`ReadAudiencePermission.getAudience`): only OneUptime's
    /// own reads have one.
    pub fn audience(&self) -> Option<&ReadAudience> {
        self.read_audience.as_deref().filter(|_| self.is_root)
    }

    /// Whether these props read every record there is: OneUptime's own and a server admin's,
    /// unless they read for an audience.
    pub fn reads_everything(&self) -> bool {
        (self.is_root || self.is_master_admin) && self.audience().is_none()
    }

    /// Returns `true` when the request carries no authenticated identity.
    pub fn is_anonymous(&self) -> bool {
        !self.is_root
            && !self.is_master_admin
            && self.user_type == UserType::Public
            && self.user_id.is_none()
            && self.api_key_id.is_none()
            && self.workflow_id.is_none()
            && self.mcp_oauth_grant_id.is_none()
    }

    /// The person who makes the request: signed in, or at an MCP client they connected. Nobody for
    /// a visitor, a step of a workflow, a run of OneUptime's own, and an API key: the master key
    /// acts as the server's admin, and is no person either.
    pub fn signed_in_person(&self) -> Option<&str> {
        let is_a_key = self.user_type == UserType::Api
            || self.api_key_id.is_some()
            || self.api_key_name.is_some();
        let is_a_workflow = self.user_type == UserType::Workflow || self.workflow_id.is_some();
        self.user_id
            .as_deref()
            .filter(|id| !is_a_key && !is_a_workflow && !id.trim().is_empty())
    }

    /// The teams that person is in, in the request's project: an empty list for somebody in no
    /// team, and `None` where there is no such person, or no one project to be in a team of.
    pub(crate) fn teams_of_person(&self) -> Option<&[String]> {
        let in_one_project = self.tenant_id.is_some() && !self.is_multi_tenant_request;
        self.signed_in_person()
            .filter(|_| in_one_project || !self.user_team_ids.is_empty())
            .map(|_| self.user_team_ids.as_slice())
    }

    /// Whether OneUptime makes the write itself: root, in no project - a job, or a service that
    /// acts for someone it names in code. Root with a project on it, an engine that writes the
    /// project's records, is held to what holds a request made there (Node's
    /// `isWriteOneUptimeMakesItself`).
    pub(crate) fn is_oneuptimes_own_write(&self) -> bool {
        self.is_root && self.tenant_id.as_deref().is_none_or(str::is_empty)
    }

    /// Returns the normalized (lowercase) tenant ID if present.
    pub fn normalized_tenant_id(&self) -> Option<String> {
        self.tenant_id
            .as_deref()
            .map(|t| t.trim().to_ascii_lowercase())
            .filter(|t| !t.is_empty())
    }

    /// Returns the tenant permission snapshot for `tenant_id` (case-insensitive lookup).
    pub fn tenant_access(&self, tenant_id: &str) -> Option<&UserTenantAccessPermission> {
        let lower = tenant_id.trim().to_ascii_lowercase();
        self.user_tenant_access_permission
            .get(&lower)
            .or_else(|| self.user_tenant_access_permission.get(tenant_id))
    }

    /// Refuses a change by a connection that may only read, whoever is connected; OneUptime's own
    /// writes pass (`assertCredentialCanWrite`).
    pub fn assert_credential_can_write(&self) -> Result<(), DbError> {
        if self.is_read_only_credential && !self.is_root {
            return Err(DbError::NotAuthorized(
                READ_ONLY_CREDENTIAL_MESSAGE.to_string(),
            ));
        }
        Ok(())
    }

    /// Refuses somebody who has yet to sign in with the single sign-on `tenant_id` asks for. A
    /// request that names one project is refused before it reaches its route; this is for one
    /// across projects.
    pub fn assert_sso_signed_in(&self, tenant_id: &str) -> Result<(), DbError> {
        let access = self.tenant_access(tenant_id);
        if access.is_some_and(|access| access.is_sso_sign_in_awaited) {
            return Err(DbError::SsoRequired(SSO_REQUIRED_MESSAGE.to_string()));
        }
        Ok(())
    }

    /// Returns a cloned `InteractionProps` pinned to a single tenant (for multi-tenant fan-out),
    /// on that tenant's plan where it is known (`project_plans`).
    pub fn pinned_to_tenant(&self, tenant_id: &str) -> Self {
        let mut copy = self.clone();
        copy.pin_to_tenant(tenant_id, self);
        copy
    }

    /// Makes `self`, a copy of `of`, [`Self::pinned_to_tenant`] of `of`. Who goes through many
    /// projects copies what is held in all of them once, and pins that copy to each.
    pub(crate) fn pin_to_tenant(&mut self, tenant_id: &str, of: &Self) {
        let tenant_id = tenant_id.trim().to_ascii_lowercase();
        let on = of.project_plans.get(&tenant_id);
        self.current_plan = on.map_or(of.current_plan, |on| Some(on.plan));
        self.is_subscription_unpaid =
            on.map_or(of.is_subscription_unpaid, |on| on.is_subscription_unpaid);
        self.is_multi_tenant_request = false;
        self.tenant_id = Some(tenant_id);
    }

    /// Node's `OnBehalfOfProps.get`: a write OneUptime makes because `self` asked for it, recorded
    /// as theirs. It is root, with no project on the request, and carries who acted - the person,
    /// or the API key, MCP client or workflow (with what it ran as) they acted through, and where
    /// the write came from - and none of their permissions. A server admin's stays a server
    /// admin's, which gives a root write nothing it does not have.
    pub fn on_behalf_of(&self) -> Self {
        Self {
            is_master_admin: self.is_master_admin,
            user_type: self.user_type,
            user_id: self.user_id.clone(),
            api_key_id: self.api_key_id.clone(),
            api_key_name: self.api_key_name.clone(),
            mcp_oauth_grant_id: self.mcp_oauth_grant_id.clone(),
            mcp_client_name: self.mcp_client_name.clone(),
            workflow_id: self.workflow_id.clone(),
            workflow_name: self.workflow_name.clone(),
            workflow_run_as_audit: self.workflow_run_as_audit.clone(),
            workflow_trigger_chain: self.workflow_trigger_chain.clone(),
            write_source: self.write_source,
            ..Self::root()
        }
    }

    /// Workflow IDs that led to a write made with these props (oldest first), used to bound
    /// recursive record-triggered workflow chains (#21709).
    pub fn effective_workflow_trigger_chain(&self) -> Vec<String> {
        if !self.workflow_trigger_chain.is_empty() {
            return self.workflow_trigger_chain.clone();
        }
        self.workflow_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(|id| vec![id.to_ascii_lowercase()])
            .unwrap_or_default()
    }

    /// A write OneUptime makes for the person `user_id`, recorded as theirs, where nothing is known
    /// of them but who they are: who started a run of a runbook, who signed in to a project's teams.
    /// Where their request is at hand, it is [`on_behalf_of`](Self::on_behalf_of) that says more.
    pub fn root_for_person(user_id: Uuid) -> Self {
        Self {
            user_type: UserType::User,
            user_id: Some(user_id.to_string()),
            ..Self::root()
        }
    }

    /// Who a write with these props is by, for the audit log: the kind of caller, as a record
    /// holds it (`Public` for no one OneUptime can name), and the ID it goes by - the API key's,
    /// the workflow's or the MCP client's connection's, else the person's own.
    ///
    /// A root write that only names a person is OneUptime's own there: one they asked for is made
    /// on their behalf (`on_behalf_of`), and says what kind of caller they are.
    pub fn actor_attribution(&self) -> (&'static str, Option<String>) {
        let Some(actor) = self.record_actor() else {
            return ("Public", None);
        };
        let is_own_write = actor.kind == RecordActorType::User
            && self.is_root
            && self.user_type == UserType::MasterAdmin;
        let kind = if is_own_write {
            RecordActorType::System
        } else {
            actor.kind
        };
        (kind.as_str(), actor.actor_id.or(actor.user_id))
    }

    /// Who a read or a write is by, if anyone: the key of their mark of recent writes
    /// (`ReadReplicaRouter`), as Node's `ReadReplicaRouting.getActorKey` names it - a person,
    /// then an API key, an MCP client, a workflow. Every process names one the same, as the
    /// marks are shared in Valkey.
    pub fn writer_key(&self) -> Option<String> {
        if let Some(uid) = &self.user_id {
            return Some(format!("user:{}", uid.to_ascii_lowercase()));
        }
        if let Some(key_id) = &self.api_key_id {
            return Some(format!("api-key:{}", key_id.to_ascii_lowercase()));
        }
        if let Some(grant_id) = &self.mcp_oauth_grant_id {
            return Some(format!("mcp:{}", grant_id.to_ascii_lowercase()));
        }
        if let Some(wf_id) = &self.workflow_id {
            return Some(format!("workflow:{}", wf_id.to_ascii_lowercase()));
        }
        None
    }
}

/// Who holds a taken name or value (Node's `NameHolder`, `NameTakenBy.getHolder`): whether the
/// record that holds it is archived - so asking again cannot help - and its id, where the caller
/// may read it (#10761, #11019, #11397).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TakenBy {
    /// Only an archived record holds it (`name_taken_by_archived`, `value_taken_by_archived`).
    pub is_archived: bool,
    /// The holder's id, where the caller may read it (`takenById`).
    pub id: Option<String>,
}

/// Unified database, query compilation, RBAC, and service error with exact `ExceptionCode` mapping.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum DbError {
    /// Invalid request data, malformed UUID, bad filter/sort/select, or SQLSTATE 23503/22P02 (`400`).
    #[error("{0}")]
    BadData(String),
    /// Sensitive action requires recent reauthentication confirmation (`400` with
    /// `refusalCode: "reauthentication_required"` and `reauthenticationPurpose`).
    #[error("{message}")]
    ReauthenticationRequired {
        /// Human-readable message shown to the user.
        message: String,
        /// Reauthentication purpose key (`OwnSignIn`, `AdminChange`, etc.).
        purpose: String,
    },
    /// A unique index holding a record's `name` refused a write (`400`, answered as
    /// `NameTakenException`: `refusalCode: "name_taken"`, or `"name_taken_by_archived"` when only
    /// an archived record holds it, with `takenById` where the caller may read the holder).
    #[error("{message}")]
    NameTaken {
        /// Human-readable message (never echoing conflicting values).
        message: String,
        /// The index's columns, for the server's own use: never sent (Node's `postgresKeyColumns`).
        key_columns: Vec<String>,
        /// The index or constraint, for the server's own use: never sent (Node's `postgresConstraintName`).
        constraint: Option<String>,
        /// Who holds the name, when the refusal knows (Node's `NameHolder`).
        taken_by: Option<Box<TakenBy>>,
    },
    /// A unique index refused any other value (`400`, answered as `ValueTakenException`:
    /// `refusalCode: "value_taken"`, or `"value_taken_by_archived"` when only an archived record
    /// holds it, and `field` when the value is one field's; Node named no holder here).
    #[error("{message}")]
    ValueTaken {
        /// Human-readable message (never echoing conflicting values).
        message: String,
        /// The index's columns, for the server's own use: never sent (Node's `postgresKeyColumns`).
        key_columns: Vec<String>,
        /// The index or constraint, for the server's own use: never sent (Node's `postgresConstraintName`).
        constraint: Option<String>,
        /// The field whose value is taken, as the API names it (`field` in the answer), when the
        /// index holds one beside the project.
        field: Option<String>,
        /// Who holds the value, when the refusal knows (Node's `TakenValue`).
        taken_by: Option<Box<TakenBy>>,
    },
    /// Missing, expired, or invalid credentials (`401`).
    #[error("{0}")]
    NotAuthenticated(String),
    /// Unpaid subscription, insufficient billing plan, or missing Enterprise license (`402`).
    #[error("{0}")]
    PaymentRequired(String),
    /// Blocked project or forbidden operation (`403`).
    #[error("{0}")]
    Forbidden(String),
    /// Record missing, cross-tenant, or unreadable by caller (`404`).
    #[error("{0}")]
    NotFound(String),
    /// Requested tenant/project does not exist (`405`).
    #[error("{0}")]
    TenantNotFound(String),
    /// Project requires SSO sign-in (`406`).
    #[error("{0}")]
    SsoRequired(String),
    /// Resource conflict (`409`).
    #[error("{0}")]
    Conflict(String),
    /// Authenticated caller lacks permission or is blocked (`422` in OneUptime!).
    #[error("{0}")]
    NotAuthorized(String),
    /// Rate limit exceeded (`429`), with when to try again (`Retry-After`).
    #[error("{message}")]
    TooManyRequestsWithRetryAfter {
        /// Human-readable message shown to the user.
        message: String,
        /// Whole seconds until the caller may try again.
        retry_after_secs: u64,
    },
    /// Rate limit exceeded (`429`).
    #[error("{0}")]
    TooManyRequests(String),
    /// A failure of the database's, or of the code (`500`). Its words are the driver's or a
    /// developer's: a route's answer does not have them, and its log does.
    #[error("{0}")]
    Database(String),
    /// PostgreSQL refused the data itself (SQLSTATE class `22` data exception, or `54000`
    /// program limit exceeded such as an overlong index key). Stays HTTP `500` so raw driver text
    /// is never sent to callers, while [`Self::is_refusal`] returns `true` so retry loops do not
    /// replay an unwriteable row.
    #[error("{0}")]
    DatabaseRefusal(String),
    /// A failure of the server's own in words meant for the person (`500`), as Node's
    /// `ServerException` and `APIException` have them.
    #[error("{0}")]
    Failed(String),
    /// Transient service unavailability (`503`).
    #[error("{0}")]
    ServiceUnavailable(String),
    /// Database statement timeout (`504`).
    #[error("{0}")]
    QueryTimeout(String),
}

impl DbError {
    /// Whether it says no to what was asked, as it would to another try. Anything else may pass:
    /// the database, too many requests, a write at the same time.
    pub const fn is_refusal(&self) -> bool {
        !matches!(
            self,
            Self::Conflict(_)
                | Self::TooManyRequests(_)
                | Self::Database(_)
                | Self::Failed(_)
                | Self::ServiceUnavailable(_)
                | Self::QueryTimeout(_)
        )
    }

    /// Exact OneUptime `ExceptionCode` for this error.
    pub const fn exception_code(&self) -> ExceptionCode {
        match self {
            Self::BadData(_)
            | Self::ReauthenticationRequired { .. }
            | Self::NameTaken { .. }
            | Self::ValueTaken { .. } => ExceptionCode::BadDataException,
            Self::NotAuthenticated(_) => ExceptionCode::NotAuthenticatedException,
            Self::PaymentRequired(_) => ExceptionCode::PaymentRequiredException,
            Self::Forbidden(_) => ExceptionCode::ForbiddenException,
            Self::NotFound(_) => ExceptionCode::NotFoundException,
            Self::TenantNotFound(_) => ExceptionCode::TenantNotFoundException,
            Self::SsoRequired(_) => ExceptionCode::SsoAuthorizationException,
            Self::Conflict(_) => ExceptionCode::ConflictException,
            Self::NotAuthorized(_) => ExceptionCode::NotAuthorizedException,
            Self::TooManyRequestsWithRetryAfter { .. } => ExceptionCode::TooManyRequestsException,
            Self::TooManyRequests(_) => ExceptionCode::TooManyRequestsException,
            Self::Database(_) | Self::DatabaseRefusal(_) | Self::Failed(_) => {
                ExceptionCode::ServerException
            }
            Self::ServiceUnavailable(_) => ExceptionCode::ServiceUnavailableException,
            Self::QueryTimeout(_) => ExceptionCode::QueryTimeoutException,
        }
    }

    /// HTTP status code matching OneUptime wire conventions.
    pub const fn http_status(&self) -> u16 {
        self.exception_code().http_status()
    }

    /// Builds an exact OneUptime HTTP wire error envelope via `ou_wire::build_error_response`.
    pub fn to_wire_error(&self, field: ErrorField, request_id: Option<&str>) -> WireErrorResponse {
        let mut details = Map::new();
        match self {
            // NameTakenException / ValueTakenException: the code a program tells a taken
            // name or value by; the index and its columns stay on the server.
            Self::ReauthenticationRequired { purpose, .. } => {
                details.insert(
                    "refusalCode".to_string(),
                    json!("reauthentication_required"),
                );
                details.insert("reauthenticationPurpose".to_string(), json!(purpose));
            }
            Self::NameTaken { taken_by, .. } => {
                let by_archived = taken_by.as_ref().is_some_and(|holder| holder.is_archived);
                details.insert(
                    "refusalCode".to_string(),
                    json!(if by_archived {
                        "name_taken_by_archived"
                    } else {
                        "name_taken"
                    }),
                );
                if let Some(id) = taken_by.as_ref().and_then(|holder| holder.id.as_deref()) {
                    details.insert("takenById".to_string(), json!(id));
                }
            }
            Self::ValueTaken {
                field, taken_by, ..
            } => {
                let by_archived = taken_by.as_ref().is_some_and(|holder| holder.is_archived);
                details.insert(
                    "refusalCode".to_string(),
                    json!(if by_archived {
                        "value_taken_by_archived"
                    } else {
                        "value_taken"
                    }),
                );
                // Node's ValueTakenException names the field, never the holder.
                if let Some(field) = field {
                    details.insert("field".to_string(), json!(field));
                }
            }
            _ => {}
        }
        let details_opt = if details.is_empty() {
            None
        } else {
            Some(&details)
        };
        let retry_after = matches!(self, Self::ServiceUnavailable(_)).then_some(5.0);
        let mut answer = build_error_response(
            self.exception_code(),
            &self.to_string(),
            field,
            details_opt,
            request_id,
            retry_after,
        );
        if let Self::TooManyRequestsWithRetryAfter {
            retry_after_secs, ..
        } = self
        {
            answer.retry_after = Some(retry_after_secs.to_string());
        }
        answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn props_plans_permissions_and_error_mappings_work() {
        assert_eq!(DatabaseRequestType::Create.verb(), "create");
        assert_eq!(DatabaseRequestType::Read.verb(), "read");
        assert_eq!(DatabaseRequestType::Update.verb(), "update");
        assert_eq!(DatabaseRequestType::Delete.verb(), "delete");
        assert!(!DatabaseRequestType::Read.is_write());
        assert!(DatabaseRequestType::Create.is_write());
        assert!(DatabaseRequestType::Update.is_write());
        assert!(DatabaseRequestType::Delete.is_write());

        // Plan ordering & parsing
        assert_eq!(PlanType::parse("free"), Some(PlanType::Free));
        assert_eq!(PlanType::parse("GROWTH"), Some(PlanType::Growth));
        assert_eq!(PlanType::parse("Scale"), Some(PlanType::Scale));
        assert_eq!(PlanType::parse("enterprise"), Some(PlanType::Enterprise));
        assert_eq!(PlanType::parse("unknown"), None);
        assert!(PlanType::Enterprise.satisfies(PlanType::Scale));
        assert!(PlanType::Growth.satisfies(PlanType::Growth));
        assert!(!PlanType::Free.satisfies(PlanType::Growth));
        assert_eq!(PlanType::Free.as_str(), "Free");
        assert_eq!(PlanType::Growth.as_str(), "Growth");
        assert_eq!(PlanType::Scale.as_str(), "Scale");
        assert_eq!(PlanType::Enterprise.as_str(), "Enterprise");

        // UserPermission label & scope semantics
        let wide = UserPermission::allow("ReadIncident");
        assert!(wide.is_allow_row());
        assert!(!wide.is_block_row());
        assert!(!wide.has_labels());
        assert!(!wide.is_limited_to_labels());
        assert!(wide.is_project_wide());
        assert!(!wide.is_owned_scoped());

        let labelled = UserPermission::allow("ReadIncident").with_labels(["LBL-1"]);
        assert!(labelled.has_labels());
        assert!(labelled.is_limited_to_labels());
        assert!(!labelled.is_project_wide());

        let owned = UserPermission::allow("ReadIncident")
            .with_scope(PermissionScope::Owned)
            .with_labels(["lbl-ignored"])
            .with_team("TEAM-1", Some("SRE"));
        assert!(!owned.is_limited_to_labels());
        assert!(!owned.is_project_wide());
        assert!(owned.is_owned_scoped());
        assert_eq!(owned.team_id.as_deref(), Some("team-1"));
        assert_eq!(owned.team_name.as_deref(), Some("SRE"));

        // Scope-exempt role stays project-wide even with Owned or labels+All
        let admin_owned = UserPermission::allow("ProjectAdmin").with_scope(PermissionScope::Owned);
        assert!(admin_owned.is_project_wide());
        assert!(!admin_owned.is_owned_scoped());
        let owner_labels = UserPermission::allow("ProjectOwner").with_labels(["lbl-1"]);
        assert!(!owner_labels.is_limited_to_labels());
        assert!(owner_labels.is_project_wide());

        let blk = UserPermission::block("DeleteIncident");
        assert!(blk.is_block_row());
        assert!(!blk.is_project_wide());

        // What reaches the whole project is held by a whole grant that no block touches.
        let accepted = ["ReadIncident", "ProjectMember"];
        let member = UserPermission::allow("ProjectMember");
        let block = UserPermission::block("ReadIncident");
        assert!(holds_project_wide(std::slice::from_ref(&wide), &accepted));
        assert!(holds_project_wide(
            &[labelled.clone(), member.clone()],
            &accepted
        ));
        for rows in [
            vec![],
            vec![labelled],
            vec![owned],
            vec![UserPermission::allow("ReadMonitor")],
            vec![member.clone(), block.clone()],
            vec![block.with_labels(["lbl-1"]), member],
        ] {
            assert!(!holds_project_wide(&rows, &accepted), "{rows:?}");
        }

        // InteractionProps constructors & attribution
        let pub_props = InteractionProps::default();
        assert!(pub_props.is_anonymous());
        assert_eq!(pub_props.actor_attribution(), ("Public", None));
        assert_eq!(pub_props.writer_key(), None);

        let root = InteractionProps::root();
        assert!(!root.is_anonymous());
        assert_eq!(root.actor_attribution(), ("System", None));

        let mut user = InteractionProps::for_user("U-1", Some("P-1"));
        assert!(!user.is_anonymous());
        assert_eq!(user.normalized_tenant_id().as_deref(), Some("p-1"));
        assert_eq!(user.actor_attribution(), ("User", Some("u-1".into())));
        let person = Uuid::new_v4();
        let theirs = InteractionProps::root_for_person(person);
        assert!(theirs.is_root);
        let by_person = ("User", Some(person.to_string()));
        assert_eq!(theirs.actor_attribution(), by_person);
        assert_eq!(user.writer_key().as_deref(), Some("user:u-1"));
        user.user_tenant_access_permission.insert(
            "p-1".to_string(),
            UserTenantAccessPermission {
                permissions: vec![wide],
                is_sso_sign_in_awaited: false,
            },
        );
        assert!(user.tenant_access("P-1").is_some());
        let pinned = user.pinned_to_tenant("P-2");
        assert_eq!(pinned.tenant_id.as_deref(), Some("p-2"));
        assert!(!pinned.is_multi_tenant_request);

        let key = InteractionProps::for_api_key("P-1", "K-1", Some("CI Key"));
        assert_eq!(key.actor_attribution(), ("ApiKey", Some("k-1".into())));
        assert_eq!(key.writer_key().as_deref(), Some("api-key:k-1"));

        let mut wf = InteractionProps::public();
        wf.user_type = UserType::Workflow;
        wf.workflow_id = Some("wf-1".into());
        assert_eq!(wf.actor_attribution(), ("Workflow", Some("wf-1".into())));
        assert_eq!(wf.writer_key().as_deref(), Some("workflow:wf-1"));

        let mut mcp = InteractionProps::public();
        mcp.user_type = UserType::User;
        mcp.mcp_oauth_grant_id = Some("g-1".into());
        assert_eq!(mcp.writer_key().as_deref(), Some("mcp:g-1"));
        // An MCP client's workflow write is the client's, as Node keys it.
        mcp.workflow_id = Some("wf-1".into());
        assert_eq!(mcp.writer_key().as_deref(), Some("mcp:g-1"));

        // DbError HTTP status & wire envelopes
        let cases = [
            (DbError::BadData("bad".into()), 400),
            (
                DbError::NameTaken {
                    message: "Name taken".into(),
                    key_columns: vec!["name".into()],
                    constraint: Some("uq_name".into()),
                    taken_by: None,
                },
                400,
            ),
            (
                DbError::ValueTaken {
                    message: "Value taken".into(),
                    key_columns: vec!["email".into()],
                    constraint: Some("uq_email".into()),
                    field: Some("email".into()),
                    taken_by: None,
                },
                400,
            ),
            (DbError::NotAuthenticated("login".into()), 401),
            (DbError::PaymentRequired("upgrade".into()), 402),
            (DbError::Forbidden("blocked".into()), 403),
            (DbError::NotFound("missing".into()), 404),
            (DbError::TenantNotFound("no tenant".into()), 405),
            (DbError::SsoRequired("sso".into()), 406),
            (DbError::Conflict("conflict".into()), 409),
            (DbError::NotAuthorized("denied".into()), 422),
            (DbError::TooManyRequests("slow down".into()), 429),
            (DbError::Database("db boom".into()), 500),
            (DbError::Failed("no owner".into()), 500),
            (DbError::ServiceUnavailable("down".into()), 503),
            (DbError::QueryTimeout("timeout".into()), 504),
        ];
        for (err, expected_status) in cases {
            assert_eq!(err.http_status(), expected_status);
            let wire = err.to_wire_error(ErrorField::Message, Some("deadbeef-1234"));
            assert_eq!(wire.status, expected_status);
        }
        // One that says when to try again.
        let wire = DbError::TooManyRequestsWithRetryAfter {
            message: "slow down".into(),
            retry_after_secs: 90,
        }
        .to_wire_error(ErrorField::Error, None);
        assert_eq!(
            (wire.status, wire.retry_after.as_deref()),
            (429, Some("90"))
        );
        assert_eq!(Value::Object(wire.body), json!({ "error": "slow down" }));
        // The answers Node sends (NameTakenException, ValueTakenException): the
        // code, the field when there is one, and never the index or its columns.
        let nt_wire = DbError::NameTaken {
            message: "Name taken".into(),
            key_columns: vec!["projectId".into(), "name".into()],
            constraint: Some("uq_name".into()),
            taken_by: None,
        }
        .to_wire_error(ErrorField::Message, None);
        assert_eq!(
            Value::Object(nt_wire.body),
            json!({"refusalCode": "name_taken", "message": "Name taken"})
        );
        let vt_wire = DbError::ValueTaken {
            message: "Value taken".into(),
            key_columns: vec!["projectId".into(), "email".into()],
            constraint: Some("uq_email".into()),
            field: Some("email".into()),
            taken_by: None,
        }
        .to_wire_error(ErrorField::Error, None);
        assert_eq!(
            Value::Object(vt_wire.body),
            json!({"refusalCode": "value_taken", "field": "email", "error": "Value taken"})
        );
        let several_wire = DbError::ValueTaken {
            message: "Values taken".into(),
            key_columns: vec!["a".into(), "b".into()],
            constraint: None,
            field: None,
            taken_by: None,
        }
        .to_wire_error(ErrorField::Message, None);
        assert_eq!(
            Value::Object(several_wire.body),
            json!({"refusalCode": "value_taken", "message": "Values taken"})
        );
        // Who holds it (NameTakenBy.getHolder): only an archived record says so in the code, and
        // a holder the caller may read is named by its id.
        let archived_wire = DbError::NameTaken {
            message: "Name taken".into(),
            key_columns: vec!["name".into()],
            constraint: None,
            taken_by: Some(Box::new(TakenBy {
                is_archived: true,
                id: Some("7f0b1d7e-0000-4000-8000-000000011397".into()),
            })),
        }
        .to_wire_error(ErrorField::Error, None);
        assert_eq!(
            Value::Object(archived_wire.body),
            json!({"refusalCode": "name_taken_by_archived", "takenById": "7f0b1d7e-0000-4000-8000-000000011397", "error": "Name taken"})
        );
        let unreadable_wire = DbError::ValueTaken {
            message: "Value taken".into(),
            key_columns: vec!["projectId".into(), "hostIdentifier".into()],
            constraint: None,
            field: Some("hostIdentifier".into()),
            taken_by: Some(Box::new(TakenBy {
                is_archived: true,
                id: None,
            })),
        }
        .to_wire_error(ErrorField::Message, None);
        assert_eq!(
            Value::Object(unreadable_wire.body),
            json!({"refusalCode": "value_taken_by_archived", "field": "hostIdentifier", "message": "Value taken"})
        );
        let in_service_wire = DbError::ValueTaken {
            message: "Value taken".into(),
            key_columns: vec!["email".into()],
            constraint: None,
            field: Some("email".into()),
            taken_by: Some(Box::new(TakenBy {
                is_archived: false,
                id: Some("a-1".into()),
            })),
        }
        .to_wire_error(ErrorField::Message, None);
        assert_eq!(
            Value::Object(in_service_wire.body),
            json!({"refusalCode": "value_taken", "field": "email", "message": "Value taken"})
        );
    }

    /// A step's props with the workflow they belong to, and what it ran as.
    fn step_props(ran_as: WorkflowRunAsAudit) -> InteractionProps {
        InteractionProps {
            workflow_id: Some("66666666-6666-4666-8666-666666666666".to_string()),
            workflow_name: Some("Rotate keys".to_string()),
            workflow_run_as_audit: Some(ran_as),
            ..InteractionProps::public()
        }
    }

    #[test]
    fn a_write_made_for_a_workflow_step_says_what_the_workflow_ran_as() {
        let ran_as = WorkflowRunAsAudit {
            run_as: "CustomRole".to_string(),
            custom_role_name: Some("Deploy Bot".to_string()),
            given_by_user_id: Some("77777777-7777-4777-8777-777777777777".to_string()),
            given_by_api_key_id: None,
            given_by_name: Some("Alice Admin".to_string()),
        };
        let mut step = step_props(ran_as.clone());
        step.is_read_only_credential = true;

        let on_behalf = step.on_behalf_of();
        assert!(on_behalf.is_root);
        assert_eq!(on_behalf.workflow_id, step.workflow_id);
        assert_eq!(on_behalf.workflow_name, step.workflow_name);
        assert_eq!(on_behalf.workflow_run_as_audit, Some(ran_as));
        // Who acted, and nothing of what they may do.
        assert!(!on_behalf.is_read_only_credential);

        // Nobody's write says a workflow ran as anything.
        for props in [
            InteractionProps::root(),
            InteractionProps::root_no_hooks(),
            InteractionProps::public(),
            InteractionProps::for_user("u", Some("p")),
            InteractionProps::for_api_key("p", "k", Some("CI")),
            InteractionProps::master_admin(Some("u")),
        ] {
            assert_eq!(props.workflow_run_as_audit, None);
            assert_eq!(props.on_behalf_of().workflow_run_as_audit, None);
        }
    }

    #[test]
    fn what_a_workflow_ran_as_is_written_with_the_names_node_uses() -> Result<(), serde_json::Error>
    {
        let props = step_props(WorkflowRunAsAudit {
            run_as: "ProjectOwner".to_string(),
            given_by_api_key_id: Some("88888888-8888-4888-8888-888888888888".to_string()),
            given_by_name: Some("CI key".to_string()),
            ..WorkflowRunAsAudit::default()
        });
        let written = serde_json::to_value(&props)?;
        assert_eq!(
            written["workflowRunAsAudit"],
            json!({
                "runAs": "ProjectOwner",
                "customRoleName": null,
                "givenByUserId": null,
                "givenByApiKeyId": "88888888-8888-4888-8888-888888888888",
                "givenByName": "CI key",
            })
        );
        assert_eq!(serde_json::from_value::<InteractionProps>(written)?, props);

        // Props written before the field existed are read as having none.
        let older: InteractionProps = serde_json::from_value(json!({ "userType": "Public" }))?;
        assert_eq!(older.workflow_run_as_audit, None);
        Ok(())
    }

    #[test]
    fn a_write_made_for_another_keeps_where_it_came_from() -> Result<(), serde_json::Error> {
        for (source, name) in [
            (WriteSource::AskAi, "AskAi"),
            (WriteSource::PostmortemEditor, "PostmortemEditor"),
        ] {
            let props = InteractionProps {
                write_source: Some(source),
                ..InteractionProps::for_user("u", Some("p"))
            };
            assert_eq!(props.on_behalf_of().write_source, Some(source));
            // Named as Node names it.
            assert_eq!(serde_json::to_value(&props)?["writeSource"], json!(name));
        }

        // A write a person, a key or OneUptime makes came from nowhere else.
        for props in [
            InteractionProps::root(),
            InteractionProps::root_no_hooks(),
            InteractionProps::public(),
            InteractionProps::for_user("u", Some("p")),
            InteractionProps::for_api_key("p", "k", Some("CI")),
            InteractionProps::master_admin(Some("u")),
        ] {
            assert_eq!(props.write_source, None);
            assert_eq!(props.on_behalf_of().write_source, None);
        }
        Ok(())
    }

    #[test]
    fn root_no_hooks_sets_root_and_ignore_hooks() {
        let props = InteractionProps::root_no_hooks();
        assert!(props.is_root);
        assert!(props.ignore_hooks);
        assert!(!props.is_master_admin);
        assert_eq!(props.user_type, UserType::MasterAdmin);
    }
}
