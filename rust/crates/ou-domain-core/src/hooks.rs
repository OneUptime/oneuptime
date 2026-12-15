//! The hooks of the models this crate's routes serve: what Node's
//! `FileService`, `ProjectService` and `TableViewService` override when they
//! read, and what `FileService` and `TableViewService` refuse when they
//! write, run by `PgService` where Node's `DatabaseService` runs them, so a
//! read or write through the CRUD API answers what it answers in Node.
//!
//! [`register_model_hooks`] registers them; the server calls it, as it calls
//! each crate's, into the one `PgHookRegistry` it hands every `PgService`.

use crate::billing_projects::{
    recharge_if_balance_is_low, AI_AUTO_RECHARGE_FAILED_PREFIX, DIRECT_PLAN_UPDATE_REFUSED_MESSAGE,
    SMS_OR_CALL_AUTO_RECHARGE_FAILED_PREFIX,
};
use crate::monitors_parity::validate_monitor_steps_sync_fields;
use crate::monitors_probes::{
    KEPT_STATUS_HISTORY_DAYS, MONITOR_STATUS_OLDEST_WITHIN_90_DAYS_DELETE_MESSAGE,
    MONITOR_STATUS_ONLY_EVENT_DELETE_MESSAGE,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_auth::default_notification_settings::seed_default_notification_settings_via_service;
use ou_billing::{
    BillingError, BillingProvider, BillingService, BillingSettings, MeteredPlanPrice,
    MeteredPlanReportOptions, NewCustomer, ProductType, ServerMeteredPlan, SubscribeToPlan,
    SubscriptionPlans, Trial,
};
use ou_cache::CacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    AccessChange, AccessChangeAnnouncer, AccessChangeRelay, CarryForward, CreateBy, DbError,
    DeleteBy, FindBy, HookContext, HookRegistryError, InteractionProps, ModelHooks, OnCreate,
    OnDelete, OnFind, OnUpdate, PermissionRefreshRelay, PermissionRefresher, PgHookRegistry, PgRow,
    PlanType, UpdateBy,
};
use ou_security::malware_scan::MalwareScanner;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tracing::warn;
use uuid::Uuid;

/// The ID that names no record (Node's `ObjectID.getZeroObjectID()`).
const ZERO_ID: &str = "00000000-0000-0000-0000-000000000000";

/// The facet of a view shared with its project (`TABLE_VIEW_SHARED_KEY`).
const SHARED_WITH_PROJECT: &str = "_isSharedWithProject";

/// Who but OneUptime itself updates a file is refused, in Node's words.
pub const FILE_UPDATE_REFUSED_MESSAGE: &str = "Not authorized to update a file.";

/// Who but OneUptime itself deletes a file is refused, in Node's words.
pub const FILE_DELETE_REFUSED_MESSAGE: &str = "Not authorized to delete a file.";

/// Sharing a view with the project, refused to whoever may not manage the
/// project's shared views.
pub const VIEW_SHARE_REFUSED_MESSAGE: &str =
    "Only a Project Owner or Project Admin can share a saved view with the project.";

/// Changing a view that is someone else's, or one shared with the project
/// without the right to manage those.
pub const VIEW_EDIT_REFUSED_MESSAGE: &str = "You can only edit your own personal saved views.";

/// Deleting a view that is someone else's, or one shared with the project
/// without the right to manage those.
pub const VIEW_DELETE_REFUSED_MESSAGE: &str = "You can only delete your own personal saved views.";

/// How many distinct people a Free plan project may hold (`ALLOWED_PEOPLE_IN_FREE_PLAN`).
pub const ALLOWED_PEOPLE_IN_FREE_PLAN: usize = 1;

/// Refusal when a project reaches its configured `seatLimit` (`Errors.TeamMemberService.LIMIT_REACHED`).
pub const TEAM_MEMBER_LIMIT_REACHED_MESSAGE: &str = "You have reached the user limit. You cannot invite any more users to this project. Please contact billing@oneuptime.com to increase your user limit.";

/// Refusal when a Free plan project tries to invite more than one person
/// (`Errors.TeamMemberService.LIMIT_REACHED_FOR_FREE_PLAN`).
pub const TEAM_MEMBER_LIMIT_REACHED_FOR_FREE_PLAN_MESSAGE: &str = "You have reached the user limit for the free plan. To invite more people, change the plan to Growth in Project Settings > Billing and Invoices > Billing.";

/// Refusal when inviting a user who is already on the same team
/// (`Errors.TeamMemberService.ALREADY_INVITED`).
pub const TEAM_MEMBER_ALREADY_INVITED_MESSAGE: &str =
    "This user has already been invited to this team.";

/// Refusal when turning on `Project.requireSsoForLogin` while no enabled SSO
/// provider can sign people in to the project (`SsoRequirementChanges.ts`).
pub const NO_SSO_PROVIDER_TO_REQUIRE_MESSAGE: &str =
    "No SSO provider can sign people in to this project yet, so requiring SSO would lock everyone out of it, you included. Turn on an SSO provider for it and test it first.";

/// Refusal when pinning `Project.requireSsoWithSsoProviderId` to a provider
/// that is disabled, deleted, or does not reach the project (`SsoRequirementChanges.ts`).
pub const REQUIRED_PROVIDER_CANNOT_SIGN_IN_MESSAGE: &str =
    "The SSO provider this project would require cannot sign people in to it: it is off, it was deleted, or it does not sign people in to this project. Turn it on first, or require another provider.";

/// Registers the hooks of `File`, `Project`, `TableView`, `MonitorStatusTimeline`,
/// `TeamMember`, and `TeamPermission` into `registry`.
pub fn register_model_hooks(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    register_model_hooks_with_relays(
        registry,
        PermissionRefreshRelay::new(),
        AccessChangeRelay::new(),
    )
}

/// Same as [`register_model_hooks`], wiring `permissions` so project creation,
/// team membership changes, and team permission changes refresh or invalidate
/// cached permission snapshots (`AccessTokenService.refreshUserAllPermissions` /
/// `TeamMemberService.refreshTokens`).
pub fn register_model_hooks_with_permissions(
    registry: &mut PgHookRegistry,
    permissions: PermissionRefreshRelay,
) -> Result<(), HookRegistryError> {
    register_model_hooks_with_relays(registry, permissions, AccessChangeRelay::new())
}

/// Billing configuration wired into [`ProjectHooks`] so project creation,
/// updates, and deletion execute the SaaS billing lifecycle.
#[derive(Clone, Default)]
pub struct ProjectBillingConfig {
    /// Whether `BILLING_ENABLED=true`.
    pub billing_enabled: bool,
    /// Payment provider settings (`BILLING_ENABLED`, test key flag, watched-table price).
    pub billing_settings: BillingSettings,
    /// Configured subscription plans (`SUBSCRIPTION_PLAN_*`).
    pub subscription_plans: SubscriptionPlans,
    /// Live (or relay-backed) payment provider.
    pub billing_provider: Option<Arc<dyn BillingProvider>>,
    /// Shared cache backend (Valkey or single-node local cache).
    pub cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for ProjectBillingConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectBillingConfig")
            .field("billing_enabled", &self.billing_enabled)
            .field("billing_settings", &self.billing_settings)
            .field("plans_count", &self.subscription_plans.plans().len())
            .field("has_billing_provider", &self.billing_provider.is_some())
            .field("has_cache", &self.cache.is_some())
            .finish()
    }
}

/// Same as [`register_model_hooks_with_permissions`], also wiring `access_changes`
/// so `Project` sign-in rule and block updates immediately invalidate cached
/// project standing (`RealtimeAccessChanges`).
pub fn register_model_hooks_with_relays(
    registry: &mut PgHookRegistry,
    permissions: PermissionRefreshRelay,
    access_changes: AccessChangeRelay,
) -> Result<(), HookRegistryError> {
    register_model_hooks_with_billing(
        registry,
        permissions,
        access_changes,
        ProjectBillingConfig::default(),
    )
}

/// Same as [`register_model_hooks_with_relays`], also wiring `billing` so
/// `Project` creates, updates, and deletes execute the SaaS billing lifecycle
/// (`ProjectService.onBeforeCreate` / `onCreateSuccess` / `onBeforeUpdate` /
/// `onBeforeDelete` / `onDeleteSuccess`).
pub fn register_model_hooks_with_billing(
    registry: &mut PgHookRegistry,
    permissions: PermissionRefreshRelay,
    access_changes: AccessChangeRelay,
    billing: ProjectBillingConfig,
) -> Result<(), HookRegistryError> {
    registry.register("File", Arc::new(FileHooks::from_process_env()))?;
    registry.register(
        "Project",
        Arc::new(
            ProjectHooks::with_billing_config(billing)
                .with_permissions(permissions.clone())
                .with_access_changes(access_changes),
        ),
    )?;
    registry.register("TableView", Arc::new(TableViewHooks))?;
    registry.register(
        "MonitorStatusTimeline",
        Arc::new(MonitorStatusTimelineHooks),
    )?;
    registry.register_additional("MonitorTemplate", Arc::new(MonitorTemplateHooks))?;
    registry.register(
        "TeamMember",
        Arc::new(TeamMemberHooks::default().with_permissions(permissions.clone())),
    )?;
    registry.register(
        "TeamPermission",
        Arc::new(TeamPermissionHooks::new(permissions)),
    )?;
    Ok(())
}

/// `File`'s hooks (Node's `FileService`), scanning uploads with their
/// malware scanner.
#[derive(Debug, Clone)]
pub struct FileHooks {
    scanner: MalwareScanner,
}

impl FileHooks {
    /// The hooks, scanning uploads with the ClamAV daemon the process's
    /// environment names (`CLAMAV_HOST`, `CLAMAV_PORT`), as Node's
    /// `MalwareScanner` reads it: without one, nothing is scanned.
    pub fn from_process_env() -> Self {
        Self::with_scanner(MalwareScanner::from_process_env())
    }

    /// The hooks, scanning uploads with `scanner`.
    pub fn with_scanner(scanner: MalwareScanner) -> Self {
        Self { scanner }
    }
}

#[async_trait]
impl ModelHooks for FileHooks {
    /// An upload is of a type OneUptime takes, private, in the project it
    /// was sent from, and scanned when the installation scans files
    /// (`FileService.onBeforeCreate`, [`crate::file_uploads`]).
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        crate::file_uploads::on_before_create(&self.scanner, create_by).await
    }

    /// Whoever is not OneUptime itself reads public files only, whatever
    /// the query asks of `isPublic` (`FileService.onBeforeFind`).
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        if !find_by.props.is_root {
            find_by
                .query
                .insert("isPublic".to_string(), Value::Bool(true));
        }
        Ok(OnFind::new(find_by))
    }

    /// Only OneUptime itself updates a file (`FileService.onBeforeUpdate`).
    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.is_root {
            return Err(DbError::NotAuthorized(
                FILE_UPDATE_REFUSED_MESSAGE.to_string(),
            ));
        }
        Ok(OnUpdate::new(update_by))
    }

    /// Only OneUptime itself deletes a file (`FileService.onBeforeDelete`).
    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if !delete_by.props.is_root {
            return Err(DbError::NotAuthorized(
                FILE_DELETE_REFUSED_MESSAGE.to_string(),
            ));
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// `Project`'s hooks (Node's `ProjectService`).
#[derive(Clone, Default)]
pub struct ProjectHooks {
    billing_enabled: bool,
    billing_settings: BillingSettings,
    subscription_plans: SubscriptionPlans,
    billing_provider: Option<Arc<dyn BillingProvider>>,
    cache: Option<Arc<dyn CacheBackend>>,
    permissions: PermissionRefreshRelay,
    access_changes: AccessChangeRelay,
}

impl std::fmt::Debug for ProjectHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectHooks")
            .field("billing_enabled", &self.billing_enabled)
            .field("billing_settings", &self.billing_settings)
            .field("plans_count", &self.subscription_plans.plans().len())
            .field("has_billing_provider", &self.billing_provider.is_some())
            .field("has_cache", &self.cache.is_some())
            .finish()
    }
}

impl ProjectHooks {
    /// Builds `ProjectHooks` wired with a payment provider and cache so turning on
    /// Auto Recharge triggers an immediate top-up when the balance is below threshold
    /// (`ProjectService.onBeforeUpdate` -> `rechargeIfBalanceIsLow`, #14264).
    pub fn with_billing(
        billing_enabled: bool,
        billing_provider: Option<Arc<dyn BillingProvider>>,
        cache: Option<Arc<dyn CacheBackend>>,
    ) -> Self {
        Self::with_billing_config(ProjectBillingConfig {
            billing_enabled,
            billing_settings: BillingSettings {
                enabled: billing_enabled,
                ..BillingSettings::default()
            },
            subscription_plans: SubscriptionPlans::default(),
            billing_provider,
            cache,
        })
    }

    /// Builds `ProjectHooks` from a full [`ProjectBillingConfig`] (plans, settings,
    /// payment provider, and cache) for SaaS project billing lifecycle hooks.
    pub fn with_billing_config(config: ProjectBillingConfig) -> Self {
        Self {
            billing_enabled: config.billing_enabled,
            billing_settings: config.billing_settings,
            subscription_plans: config.subscription_plans,
            billing_provider: config.billing_provider,
            cache: config.cache,
            permissions: PermissionRefreshRelay::new(),
            access_changes: AccessChangeRelay::new(),
        }
    }

    /// Attaches a `PermissionRefreshRelay` so new project creators immediately see
    /// their `Owners` team permissions in cached snapshots.
    pub fn with_permissions(mut self, permissions: PermissionRefreshRelay) -> Self {
        self.permissions = permissions;
        self
    }

    /// Attaches an `AccessChangeRelay` so `requireSsoForLogin`,
    /// `requireSsoWithSsoProviderId`, and `isBlocked` updates invalidate cached
    /// project standing immediately across replicas.
    pub fn with_access_changes(mut self, access_changes: AccessChangeRelay) -> Self {
        self.access_changes = access_changes;
        self
    }

    async fn cancel_deleted_project_subscriptions(
        &self,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) {
        if !self.billing_enabled {
            return;
        }
        let Some(provider) = self.billing_provider.as_ref() else {
            return;
        };
        let Some(DeletedProjectBillingCarry(snapshots)) =
            on_delete.carry_forward.take::<DeletedProjectBillingCarry>()
        else {
            return;
        };
        let deleted_set: HashSet<String> = deleted_ids
            .iter()
            .map(|id| id.to_string().to_ascii_lowercase())
            .collect();
        for snapshot in snapshots {
            if !deleted_set.contains(&snapshot.id.to_ascii_lowercase()) {
                continue;
            }
            if let Some(sub_id) = snapshot.subscription_id.as_deref() {
                if let Err(err) = provider.cancel_subscription(sub_id).await {
                    warn!(
                        project_id = %snapshot.id,
                        subscription_id = %sub_id,
                        error = %err,
                        "failed to cancel flat-fee subscription after project deletion"
                    );
                }
            }
            if let Some(metered_sub_id) = snapshot.metered_subscription_id.as_deref() {
                if let Err(err) = provider.cancel_subscription(metered_sub_id).await {
                    warn!(
                        project_id = %snapshot.id,
                        subscription_id = %metered_sub_id,
                        error = %err,
                        "failed to cancel metered subscription after project deletion"
                    );
                }
            }
        }
    }
}

/// Static [`ServerMeteredPlan`] carrying a product's metered price for initial
/// project subscription creation (`ProjectService.onCreateSuccess`): a new
/// project has no usage yet, so `report_quantity_to_billing_provider` is a no-op.
#[derive(Debug, Clone)]
struct InitialMeteredPlan {
    price: MeteredPlanPrice,
}

#[async_trait]
impl ServerMeteredPlan for InitialMeteredPlan {
    fn price(&self) -> MeteredPlanPrice {
        self.price.clone()
    }

    async fn report_quantity_to_billing_provider(
        &self,
        _project_id: &str,
        _options: MeteredPlanReportOptions<'_>,
    ) -> Result<(), BillingError> {
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct DeletedProjectBillingSnapshot {
    id: String,
    subscription_id: Option<String>,
    metered_subscription_id: Option<String>,
}

#[derive(Debug)]
struct DeletedProjectBillingCarry(Vec<DeletedProjectBillingSnapshot>);

fn billing_error_to_db_error(err: BillingError) -> DbError {
    match err {
        BillingError::NotEnabled => DbError::BadData(ou_billing::BILLING_NOT_ENABLED.to_string()),
        BillingError::BadData(msg) | BillingError::InvalidInput(msg) => DbError::BadData(msg),
        BillingError::PaymentRequired(msg) => DbError::PaymentRequired(msg),
        BillingError::ServiceUnavailable(msg) | BillingError::UsageWriteOutcomeUnknown(msg) => {
            DbError::ServiceUnavailable(msg)
        }
        BillingError::StripeApi { message, .. } => DbError::BadData(message),
        other => DbError::Database(other.to_string()),
    }
}

fn read_text_field(row: &PgRow, key: &str) -> Option<String> {
    let val = row.get(key)?;
    let raw = val
        .as_str()
        .or_else(|| val.as_object().and_then(|obj| obj.get("value")?.as_str()))?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Returns the lowercase UUIDs of every enabled SSO provider (`ProjectSSO`,
/// `ProjectOIDC`, `GlobalSSO`, `GlobalOIDC`) that can sign people in to
/// `project_id` (or to a brand-new project when `project_id` is `None`).
async fn reaching_sso_provider_ids(
    service: &ou_db_pg::PgService,
    project_id: Option<&str>,
) -> Result<HashSet<String>, DbError> {
    let mut ids: HashSet<String> = HashSet::new();
    let id_select: Map<String, Value> = [("_id".to_string(), Value::Bool(true))]
        .into_iter()
        .collect();
    let root = root_no_hooks();

    if let Some(pid) = project_id {
        for table_name in ["ProjectSSO", "ProjectOIDC"] {
            if let Some(table) = find_table(table_name) {
                let mut query = Map::new();
                query.insert("projectId".to_string(), Value::String(pid.to_string()));
                query.insert("isEnabled".to_string(), Value::Bool(true));
                let rows = service
                    .find_by(table, query, Some(&id_select), None, 0, 1_000, &root, false)
                    .await?
                    .rows;
                for row in rows {
                    if let Some(id) = row.get("_id").and_then(ou_db_pg::relation_id::read) {
                        ids.insert(id.to_ascii_lowercase());
                    }
                }
            }
        }
    }

    let global_select: Map<String, Value> = [
        ("_id".to_string(), Value::Bool(true)),
        ("restrictToAttachedProjects".to_string(), Value::Bool(true)),
    ]
    .into_iter()
    .collect();

    for (global_table_name, link_table_name, link_col) in [
        ("GlobalSSO", "GlobalSSOProject", "globalSsoId"),
        ("GlobalOIDC", "GlobalOIDCProject", "globalOidcId"),
    ] {
        let Some(global_table) = find_table(global_table_name) else {
            continue;
        };
        let mut query = Map::new();
        query.insert("isEnabled".to_string(), Value::Bool(true));
        let rows = service
            .find_by(
                global_table,
                query,
                Some(&global_select),
                None,
                0,
                1_000,
                &root,
                false,
            )
            .await?
            .rows;
        let mut restricted: HashSet<String> = HashSet::new();
        for row in rows {
            let Some(id) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
                continue;
            };
            let is_restricted = row
                .get("restrictToAttachedProjects")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if is_restricted {
                restricted.insert(id.to_ascii_lowercase());
            } else {
                ids.insert(id.to_ascii_lowercase());
            }
        }

        if !restricted.is_empty() {
            if let (Some(pid), Some(link_table)) = (project_id, find_table(link_table_name)) {
                let mut lq = Map::new();
                lq.insert("projectId".to_string(), Value::String(pid.to_string()));
                lq.insert("isEnabled".to_string(), Value::Bool(true));
                let link_select: Map<String, Value> = [(link_col.to_string(), Value::Bool(true))]
                    .into_iter()
                    .collect();
                let links = service
                    .find_by(
                        link_table,
                        lq,
                        Some(&link_select),
                        None,
                        0,
                        1_000,
                        &root,
                        false,
                    )
                    .await?
                    .rows;
                for link in links {
                    if let Some(gid) = link.get(link_col).and_then(ou_db_pg::relation_id::read) {
                        let key = gid.to_ascii_lowercase();
                        if restricted.contains(&key) {
                            ids.insert(key);
                        }
                    }
                }
            }
        }
    }

    Ok(ids)
}

/// Validates that requiring SSO (or pinning a required provider) will not lock
/// everyone out of the project (`SsoRequirementChanges.ts`).
async fn assert_project_sso_requirement_valid(
    service: &ou_db_pg::PgService,
    project_id: Option<&str>,
    require_sso: bool,
    required_provider_id: Option<&str>,
) -> Result<(), DbError> {
    if !require_sso {
        return Ok(());
    }
    let reaching = reaching_sso_provider_ids(service, project_id).await?;
    if let Some(req_id) = required_provider_id {
        if !reaching.contains(&req_id.to_ascii_lowercase()) {
            return Err(DbError::BadData(
                REQUIRED_PROVIDER_CANNOT_SIGN_IN_MESSAGE.to_string(),
            ));
        }
    } else if reaching.is_empty() {
        return Err(DbError::BadData(
            NO_SSO_PROVIDER_TO_REQUIRE_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

fn read_i64_field(row: &PgRow, key: &str) -> Option<i64> {
    row.get(key).and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_f64().map(|f| f.round() as i64))
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
    })
}

#[async_trait]
impl ModelHooks for ProjectHooks {
    /// Refuses creating a project with `requireSsoForLogin: true` when no enabled
    /// unrestricted global SSO provider can sign people in to it
    /// (`ProjectService.onBeforeCreate` -> `SsoRequirementChanges.beforeProjectCreate`).
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if self.billing_enabled && !create_by.props.is_root && !create_by.props.ignore_hooks {
            let plan_id =
                read_text_field(&create_by.data, "paymentProviderPlanId").ok_or_else(|| {
                    DbError::BadData("Plan required to create the project.".to_string())
                })?;
            let plan = self
                .subscription_plans
                .by_id(&plan_id)
                .ok_or_else(|| DbError::BadData("Invalid plan.".to_string()))?;
            if let Some(plan_type) = PlanType::parse(plan.name()) {
                create_by.props.current_plan = Some(plan_type);
            }
            create_by.props.is_subscription_unpaid = false;

            if let (Some(promo_code), Some(provider)) = (
                read_text_field(&create_by.data, "paymentProviderPromoCode"),
                self.billing_provider.as_ref(),
            ) {
                let valid = provider
                    .is_promo_code_valid(&promo_code)
                    .await
                    .map_err(billing_error_to_db_error)?;
                if !valid {
                    return Err(DbError::BadData("Invalid promo code.".to_string()));
                }
            }
        }
        if !create_by.props.is_root && !create_by.props.ignore_hooks {
            let require_sso = create_by
                .data
                .get("requireSsoForLogin")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let required_provider = create_by
                .data
                .get("requireSsoWithSsoProviderId")
                .and_then(ou_db_pg::relation_id::read);
            if require_sso || required_provider.is_some() {
                assert_project_sso_requirement_valid(
                    ctx.service,
                    None,
                    require_sso,
                    required_provider.as_deref(),
                )
                .await?;
            }
        }
        // Match ProjectService.onBeforeCreate (#6803): a new project never had the
        // checklist before this one, so it starts with `{ "startedWithOutcomes": true }`
        // and no caller-provided `goals`.
        if !create_by.props.is_root {
            create_by.data.insert(
                "welcomeChecklistState".to_string(),
                json!({ "startedWithOutcomes": true }),
            );
            create_by.data.remove("goals");
        } else if create_by
            .data
            .get("welcomeChecklistState")
            .is_none_or(Value::is_null)
        {
            create_by.data.insert(
                "welcomeChecklistState".to_string(),
                json!({ "startedWithOutcomes": true }),
            );
        }
        Ok(OnCreate::new(create_by))
    }

    /// A caller who belongs to no project reads none, unless OneUptime
    /// itself or a master admin: the read goes on as OneUptime's, for the
    /// project no ID names (`ProjectService.onBeforeFind`).
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        let props = &find_by.props;
        let in_no_project = props
            .user_global_access_permission
            .as_ref()
            .is_none_or(|global| global.project_ids.is_empty());
        if !props.is_root && !props.is_master_admin && in_no_project {
            find_by.props.is_root = true;
            find_by
                .query
                .insert("_id".to_string(), Value::String(ZERO_ID.to_string()));
        }
        Ok(OnFind::new(find_by))
    }

    /// Blocks direct `paymentProviderPlanId` updates when billing is enabled and
    /// triggers `rechargeIfBalanceIsLow` when SMS/Call or AI Auto Recharge is
    /// turned on (`ProjectService.onBeforeUpdate`, #14264).
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if self.billing_enabled
            && !update_by.props.is_root
            && !update_by.props.ignore_hooks
            && update_by
                .data
                .get("paymentProviderPlanId")
                .is_some_and(|v| !v.is_null())
        {
            return Err(DbError::BadData(
                DIRECT_PLAN_UPDATE_REFUSED_MESSAGE.to_string(),
            ));
        }

        if !update_by.props.is_root && !update_by.props.ignore_hooks {
            let sets_require_sso_true =
                update_by.data.get("requireSsoForLogin") == Some(&Value::Bool(true));
            let sets_required_provider = update_by
                .data
                .get("requireSsoWithSsoProviderId")
                .and_then(ou_db_pg::relation_id::read)
                .is_some();

            if sets_require_sso_true || sets_required_provider {
                let sso_select: Map<String, Value> = [
                    ("_id".to_string(), Value::Bool(true)),
                    ("requireSsoForLogin".to_string(), Value::Bool(true)),
                    ("requireSsoWithSsoProviderId".to_string(), Value::Bool(true)),
                ]
                .into_iter()
                .collect();
                let projects = ctx
                    .service
                    .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &sso_select)
                    .await?;

                let explicit_require_sso = update_by
                    .data
                    .get("requireSsoForLogin")
                    .and_then(Value::as_bool);
                let has_provider_key = update_by.data.contains_key("requireSsoWithSsoProviderId");
                let explicit_provider = update_by
                    .data
                    .get("requireSsoWithSsoProviderId")
                    .and_then(ou_db_pg::relation_id::read);

                for row in &projects {
                    let Some(project_id) = row.get("_id").and_then(ou_db_pg::relation_id::read)
                    else {
                        continue;
                    };
                    let effective_require_sso = explicit_require_sso.unwrap_or_else(|| {
                        row.get("requireSsoForLogin")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                    });
                    let effective_provider = if has_provider_key {
                        explicit_provider.clone()
                    } else {
                        row.get("requireSsoWithSsoProviderId")
                            .and_then(ou_db_pg::relation_id::read)
                    };
                    assert_project_sso_requirement_valid(
                        ctx.service,
                        Some(&project_id),
                        effective_require_sso,
                        effective_provider.as_deref(),
                    )
                    .await?;
                }
            }
        }

        let enable_sms =
            update_by.data.get("enableAutoRechargeSmsOrCallBalance") == Some(&Value::Bool(true));
        let enable_ai =
            update_by.data.get("enableAutoRechargeAiBalance") == Some(&Value::Bool(true));

        if self.billing_enabled && (enable_sms || enable_ai) {
            if let Some(provider) = self.billing_provider.as_ref() {
                let select: Map<String, Value> = [
                    "_id",
                    "paymentProviderCustomerId",
                    "smsOrCallCurrentBalanceInUSDCents",
                    "autoRechargeSmsOrCallByBalanceInUSD",
                    "autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD",
                    "aiCurrentBalanceInUSDCents",
                    "autoAiRechargeByBalanceInUSD",
                    "autoRechargeAiWhenCurrentBalanceFallsInUSD",
                ]
                .into_iter()
                .map(|c| (c.to_string(), Value::Bool(true)))
                .collect();

                let projects = ctx
                    .service
                    .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                    .await?;

                for row in &projects {
                    let Some(project_id) = row.get("_id").and_then(Value::as_str) else {
                        continue;
                    };
                    let customer_id = row.get("paymentProviderCustomerId").and_then(Value::as_str);

                    if enable_sms {
                        let current =
                            read_i64_field(row, "smsOrCallCurrentBalanceInUSDCents").unwrap_or(0);
                        let recharge_by =
                            read_i64_field(&update_by.data, "autoRechargeSmsOrCallByBalanceInUSD")
                                .or_else(|| {
                                    read_i64_field(row, "autoRechargeSmsOrCallByBalanceInUSD")
                                })
                                .unwrap_or(0);
                        let threshold = read_i64_field(
                            &update_by.data,
                            "autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD",
                        )
                        .or_else(|| {
                            read_i64_field(row, "autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD")
                        })
                        .unwrap_or(0);

                        if let Some(added) = recharge_if_balance_is_low(
                            provider.as_ref(),
                            self.cache.as_ref(),
                            project_id,
                            customer_id,
                            current,
                            recharge_by,
                            threshold,
                            "SMS & Call Balance Auto-Recharge",
                            SMS_OR_CALL_AUTO_RECHARGE_FAILED_PREFIX,
                            true,
                        )
                        .await
                        .map_err(|err| DbError::BadData(err.to_string()))?
                        {
                            let new_balance = current
                                .saturating_add(added)
                                .clamp(i64::from(i32::MIN), i64::from(i32::MAX));
                            let mut set_data = Map::new();
                            set_data.insert(
                                "smsOrCallCurrentBalanceInUSDCents".to_string(),
                                json!(new_balance),
                            );
                            set_data.insert(
                                "lowCallAndSMSBalanceNotificationSentToOwners".to_string(),
                                Value::Bool(false),
                            );
                            set_data.insert(
                                "failedCallAndSMSBalanceChargeNotificationSentToOwners".to_string(),
                                Value::Bool(false),
                            );
                            set_data.insert(
                                "notEnabledSmsOrCallNotificationSentToOwners".to_string(),
                                Value::Bool(false),
                            );
                            let mut q = Map::new();
                            q.insert("_id".to_string(), Value::String(project_id.to_string()));
                            let mut root_props = InteractionProps::root();
                            root_props.ignore_hooks = true;
                            let mut update = UpdateBy::new(q, set_data, root_props);
                            update.limit = 1;
                            ctx.service.update_by(ctx.table, update).await?;
                        }
                    }

                    if enable_ai {
                        let current =
                            read_i64_field(row, "aiCurrentBalanceInUSDCents").unwrap_or(0);
                        let recharge_by =
                            read_i64_field(&update_by.data, "autoAiRechargeByBalanceInUSD")
                                .or_else(|| read_i64_field(row, "autoAiRechargeByBalanceInUSD"))
                                .unwrap_or(0);
                        let threshold = read_i64_field(
                            &update_by.data,
                            "autoRechargeAiWhenCurrentBalanceFallsInUSD",
                        )
                        .or_else(|| {
                            read_i64_field(row, "autoRechargeAiWhenCurrentBalanceFallsInUSD")
                        })
                        .unwrap_or(0);

                        if let Some(added) = recharge_if_balance_is_low(
                            provider.as_ref(),
                            self.cache.as_ref(),
                            project_id,
                            customer_id,
                            current,
                            recharge_by,
                            threshold,
                            "AI Balance Auto-Recharge",
                            AI_AUTO_RECHARGE_FAILED_PREFIX,
                            true,
                        )
                        .await
                        .map_err(|err| DbError::BadData(err.to_string()))?
                        {
                            let new_balance = current
                                .saturating_add(added)
                                .clamp(i64::from(i32::MIN), i64::from(i32::MAX));
                            let mut set_data = Map::new();
                            set_data.insert(
                                "aiCurrentBalanceInUSDCents".to_string(),
                                json!(new_balance),
                            );
                            set_data.insert(
                                "lowAiBalanceNotificationSentToOwners".to_string(),
                                Value::Bool(false),
                            );
                            set_data.insert(
                                "failedAiBalanceChargeNotificationSentToOwners".to_string(),
                                Value::Bool(false),
                            );
                            set_data.insert(
                                "notEnabledAiNotificationSentToOwners".to_string(),
                                Value::Bool(false),
                            );
                            let mut q = Map::new();
                            q.insert("_id".to_string(), Value::String(project_id.to_string()));
                            let mut root_props = InteractionProps::root();
                            root_props.ignore_hooks = true;
                            let mut update = UpdateBy::new(q, set_data, root_props);
                            update.limit = 1;
                            ctx.service.update_by(ctx.table, update).await?;
                        }
                    }
                }
            }
        }

        Ok(OnUpdate::new(update_by))
    }

    /// Announces `SignInRulesChanged` / `ProjectBlockChanged` so cached project
    /// standing (`PgAuthResolver`) immediately reflects `requireSsoForLogin`,
    /// `requireSsoWithSsoProviderId`, and `isBlocked` updates.
    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let sign_in_changed = on_update.update_by.data.contains_key("requireSsoForLogin")
            || on_update
                .update_by
                .data
                .contains_key("requireSsoWithSsoProviderId");
        let block_changed = on_update.update_by.data.contains_key("isBlocked");

        if sign_in_changed || block_changed {
            for id in updated_ids {
                let project_id = id.to_string();
                if sign_in_changed {
                    self.access_changes
                        .announce(AccessChange::SignInRulesChanged {
                            project_id: Some(project_id.clone()),
                        })
                        .await;
                }
                if block_changed {
                    self.access_changes
                        .announce(AccessChange::ProjectBlockChanged { project_id })
                        .await;
                }
            }
        }
        Ok(())
    }

    /// Creates the Stripe customer & flat-fee/metered subscriptions when billing is
    /// enabled (`ProjectService.onCreateSuccess`), then seeds default project lookup
    /// rows (`MonitorStatus`, `IncidentState`, `IncidentSeverity`, `AlertState`,
    /// `AlertSeverity`, `ScheduledMaintenanceState`, `IncidentPostmortemStatus`,
    /// `IncidentRole`, `SecurityCasePriority`, `SecurityCaseStatus`), default
    /// `Team` / `TeamPermission` / creator `TeamMember` rows, and default
    /// `UserNotificationSetting` rows (`#14336`).
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        let project_id = created.get("_id").and_then(ou_db_pg::relation_id::read);
        let creator_id = created
            .get("createdByUserId")
            .and_then(ou_db_pg::relation_id::read);

        if self.billing_enabled {
            let billing_marketplace = read_text_field(&created, "billingMarketplace");
            let plan_id = read_text_field(&created, "paymentProviderPlanId");
            let plan = plan_id
                .as_deref()
                .and_then(|id| self.subscription_plans.by_id(id));

            if let (None, Some(project_id_str), Some(provider), Some(plan_id_str), Some(plan)) = (
                billing_marketplace.as_deref(),
                project_id.as_deref(),
                self.billing_provider.as_ref(),
                plan_id.as_deref(),
                plan,
            ) {
                let mut owner_email = read_text_field(&created, "createdOwnerEmail");
                let mut owner_name = read_text_field(&created, "createdOwnerName");
                let owner_user_id =
                    creator_id
                        .as_deref()
                        .or(on_create.create_by.props.user_id.as_deref());

                if let (true, Some(uid), Some(user_table)) = (
                    owner_email.is_none() || owner_name.is_none(),
                    owner_user_id,
                    find_table("User"),
                ) {
                    if let Ok(user_uuid) = Uuid::parse_str(uid) {
                        let mut uselect = Map::new();
                        uselect.insert("email".to_string(), Value::Bool(true));
                        uselect.insert("name".to_string(), Value::Bool(true));
                        if let Some(user_row) = ctx
                            .service
                            .find_one_by_id(user_table, user_uuid, Some(&uselect), &root_no_hooks())
                            .await?
                        {
                            if owner_email.is_none() {
                                owner_email = read_text_field(&user_row, "email");
                            }
                            if owner_name.is_none() {
                                owner_name = read_text_field(&user_row, "name");
                            }
                        }
                    }
                }

                let project_name = read_text_field(&created, "name").unwrap_or_default();
                let customer_id = provider
                    .create_customer(NewCustomer {
                        name: &project_name,
                        id: project_id_str,
                        email: owner_email.as_deref().unwrap_or_default(),
                    })
                    .await
                    .map_err(billing_error_to_db_error)?;

                let mut customer_update = Map::new();
                customer_update.insert(
                    "paymentProviderCustomerId".to_string(),
                    Value::String(customer_id.clone()),
                );
                customer_update.insert(
                    "planName".to_string(),
                    Value::String(plan.name().to_string()),
                );
                if let Some(ref email) = owner_email {
                    customer_update.insert(
                        "createdOwnerEmail".to_string(),
                        Value::String(email.clone()),
                    );
                }
                if let Some(ref name) = owner_name {
                    customer_update
                        .insert("createdOwnerName".to_string(), Value::String(name.clone()));
                }
                let mut q1 = Map::new();
                q1.insert("_id".to_string(), Value::String(project_id_str.to_string()));
                let mut u1 = UpdateBy::new(q1, customer_update, root_no_hooks());
                u1.limit = 1;
                ctx.service.update_by(ctx.table, u1).await?;

                let billing_service =
                    BillingService::new(self.billing_settings.clone(), Some(Arc::clone(provider)));
                let metered_plans: Vec<Arc<dyn ServerMeteredPlan>> = ProductType::ALL
                    .into_iter()
                    .map(|pt| {
                        Arc::new(InitialMeteredPlan {
                            price: billing_service.metered_plan(pt),
                        }) as Arc<dyn ServerMeteredPlan>
                    })
                    .collect();

                let promo_code = read_text_field(&created, "paymentProviderPromoCode");
                let is_yearly = plan.yearly_plan_id() == Some(plan_id_str);
                let subscription = provider
                    .subscribe_to_plan(SubscribeToPlan {
                        project_id: project_id_str,
                        customer_id: &customer_id,
                        server_metered_plans: &metered_plans,
                        plan,
                        quantity: 1,
                        is_yearly,
                        trial: Trial::PlansTrial,
                        default_payment_method_id: None,
                        promo_code: promo_code.as_deref(),
                    })
                    .await
                    .map_err(billing_error_to_db_error)?;

                let trial_ends_at_value = subscription
                    .trial_ends_at
                    .map(|dt| Value::String(dt.to_rfc3339()))
                    .unwrap_or(Value::Null);

                let mut sub_update = Map::new();
                sub_update.insert(
                    "paymentProviderCustomerId".to_string(),
                    Value::String(customer_id.clone()),
                );
                sub_update.insert(
                    "paymentProviderSubscriptionId".to_string(),
                    Value::String(subscription.subscription_id.clone()),
                );
                sub_update.insert(
                    "paymentProviderMeteredSubscriptionId".to_string(),
                    Value::String(subscription.metered_subscription_id.clone()),
                );
                sub_update.insert("paymentProviderSubscriptionSeats".to_string(), json!(1));
                sub_update.insert("trialEndsAt".to_string(), trial_ends_at_value.clone());
                sub_update.insert(
                    "planName".to_string(),
                    Value::String(plan.name().to_string()),
                );
                let mut q2 = Map::new();
                q2.insert("_id".to_string(), Value::String(project_id_str.to_string()));
                let mut u2 = UpdateBy::new(q2, sub_update, root_no_hooks());
                u2.limit = 1;
                ctx.service.update_by(ctx.table, u2).await?;

                created.insert(
                    "paymentProviderCustomerId".to_string(),
                    Value::String(customer_id),
                );
                created.insert(
                    "paymentProviderSubscriptionId".to_string(),
                    Value::String(subscription.subscription_id),
                );
                created.insert(
                    "paymentProviderMeteredSubscriptionId".to_string(),
                    Value::String(subscription.metered_subscription_id),
                );
                created.insert("paymentProviderSubscriptionSeats".to_string(), json!(1));
                created.insert("trialEndsAt".to_string(), trial_ends_at_value);
                created.insert(
                    "planName".to_string(),
                    Value::String(plan.name().to_string()),
                );
                if let Some(email) = owner_email {
                    created.insert("createdOwnerEmail".to_string(), Value::String(email));
                }
                if let Some(name) = owner_name {
                    created.insert("createdOwnerName".to_string(), Value::String(name));
                }
            }
        }

        if let Some(ref project_id) = project_id {
            crate::project_defaults::seed_project_defaults(
                ctx.service,
                project_id,
                creator_id.as_deref(),
                &self.permissions,
            )
            .await?;
        }
        if let (Some(project_id), Some(creator_id)) = (project_id, creator_id) {
            if let Err(err) = seed_default_notification_settings_via_service(
                ctx.service,
                &project_id,
                &creator_id,
            )
            .await
            {
                warn!(
                    project_id = %project_id,
                    user_id = %creator_id,
                    error = %err,
                    "failed to seed default notification settings on project creation"
                );
            }
        }
        Ok(created)
    }

    /// Snapshots subscription IDs on projects about to be deleted so
    /// [`Self::on_delete_success`] can cancel their Stripe subscriptions
    /// (`ProjectService.onBeforeDelete`).
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if !self.billing_enabled || self.billing_provider.is_none() {
            return Ok(OnDelete::new(delete_by));
        }
        let select: Map<String, Value> = [
            ("_id".to_string(), Value::Bool(true)),
            (
                "paymentProviderSubscriptionId".to_string(),
                Value::Bool(true),
            ),
            (
                "paymentProviderMeteredSubscriptionId".to_string(),
                Value::Bool(true),
            ),
        ]
        .into_iter()
        .collect();
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let snapshots: Vec<DeletedProjectBillingSnapshot> = rows
            .into_iter()
            .filter_map(|row| {
                let id = row.get("_id").and_then(ou_db_pg::relation_id::read)?;
                let subscription_id = read_text_field(&row, "paymentProviderSubscriptionId");
                let metered_subscription_id =
                    read_text_field(&row, "paymentProviderMeteredSubscriptionId");
                if subscription_id.is_none() && metered_subscription_id.is_none() {
                    return None;
                }
                Some(DeletedProjectBillingSnapshot {
                    id,
                    subscription_id,
                    metered_subscription_id,
                })
            })
            .collect();
        if snapshots.is_empty() {
            Ok(OnDelete::new(delete_by))
        } else {
            Ok(OnDelete::with_carry_forward(
                delete_by,
                CarryForward::new(DeletedProjectBillingCarry(snapshots)),
            ))
        }
    }

    /// Cancels flat-fee and metered subscriptions for deleted projects, logging
    /// any provider errors non-fatally so project deletion never gets stuck
    /// (`ProjectService.onDeleteSuccess`).
    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.cancel_deleted_project_subscriptions(on_delete, deleted_ids)
            .await;
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.cancel_deleted_project_subscriptions(on_delete, deleted_ids)
            .await;
        Ok(())
    }
}

/// `TableView`'s hooks (Node's `TableViewService`).
#[derive(Debug, Clone, Copy, Default)]
pub struct TableViewHooks;

/// The columns a person's read of views had added, to be taken off the
/// views again (Node's `FindVisibilityCarryForward`).
#[derive(Debug, Clone, Copy)]
struct AddedToSelect {
    created_by_user_id: bool,
    facets: bool,
}

/// The person `props` reads views as, unless OneUptime itself, a master
/// admin or a caller who is no person reads them: all of them.
fn reading_person(props: &InteractionProps) -> Option<&str> {
    if props.is_root || props.is_master_admin {
        return None;
    }
    props.user_id.as_deref()
}

/// Selects `column` unless `select` selects it already, saying whether it
/// had to (a column selected `false` or `null` is not read).
fn add_to_select(select: &mut Map<String, Value>, column: &str) -> bool {
    if select
        .get(column)
        .is_some_and(|value| value != &Value::Bool(false) && !value.is_null())
    {
        return false;
    }
    select.insert(column.to_string(), Value::Bool(true));
    true
}

/// Whether `view` is shared with its project: its facets say so, and say
/// it with `true` (`isTableViewSharedWithProject`).
fn is_shared_with_project(view: &PgRow) -> bool {
    view.get("facets")
        .and_then(Value::as_object)
        .and_then(|facets| facets.get(SHARED_WITH_PROJECT))
        == Some(&Value::Bool(true))
}

/// Whether `person` made `view`.
fn is_made_by(view: &PgRow, person: &str) -> bool {
    view.get("createdByUserId")
        .and_then(ou_db_pg::relation_id::read)
        .is_some_and(|maker| maker.eq_ignore_ascii_case(person))
}

/// Whether `props` may share views with the project, and change or delete
/// those shared with it: OneUptime itself, a master admin, or whoever holds
/// Project Owner, Project Admin or `action` in the project
/// (`canManageSharedViews`).
fn may_manage_shared_views(props: &InteractionProps, action: &str) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    props.normalized_tenant_id().is_some_and(|project| {
        crate::holds_any_of(props, &project, &["ProjectOwner", "ProjectAdmin", action])
    })
}

/// Whether a caller may change or delete `view`: a view shared with the
/// project if they may manage those, any other if they made it.
fn may_write_view(view: &PgRow, person: Option<&str>, may_manage_shared: bool) -> bool {
    if is_shared_with_project(view) {
        return may_manage_shared;
    }
    person.is_some_and(|person| is_made_by(view, person))
}

/// What a check of the views a write would touch reads of them.
fn view_owner_select() -> Map<String, Value> {
    ["_id", "createdByUserId", "facets"]
        .into_iter()
        .map(|column| (column.to_string(), Value::Bool(true)))
        .collect()
}

#[async_trait]
impl ModelHooks for TableViewHooks {
    /// A person's read of views also reads who made each and its facets,
    /// which say whether it is shared (`TableViewService.onBeforeFind`).
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        if reading_person(&find_by.props).is_none() {
            return Ok(OnFind::new(find_by));
        }
        let Some(select) = find_by.select.as_mut() else {
            return Ok(OnFind::new(find_by));
        };
        let added = AddedToSelect {
            created_by_user_id: add_to_select(select, "createdByUserId"),
            facets: add_to_select(select, "facets"),
        };
        Ok(OnFind::with_carry_forward(
            find_by,
            CarryForward::new(added),
        ))
    }

    /// A person is handed the views shared with the project and their own,
    /// without the columns their read did not ask for
    /// (`TableViewService.onFindSuccess`).
    async fn on_find_success(
        &self,
        _ctx: HookContext<'_>,
        on_find: &mut OnFind,
        rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        let Some(person) = reading_person(&on_find.find_by.props) else {
            return Ok(rows);
        };
        let added = on_find.carry_forward.get::<AddedToSelect>().copied();
        Ok(rows
            .into_iter()
            .filter(|view| is_shared_with_project(view) || is_made_by(view, person))
            .map(|mut view| {
                if let Some(added) = added {
                    if added.created_by_user_id {
                        view.remove("createdByUserId");
                    }
                    if added.facets {
                        view.remove("facets");
                    }
                }
                view
            })
            .collect())
    }

    /// A view is created shared with the project only by whoever may manage
    /// the project's shared views (`TableViewService.onBeforeCreate`).
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if is_shared_with_project(&create_by.data)
            && !may_manage_shared_views(&create_by.props, "CreateTableView")
        {
            return Err(DbError::NotAuthorized(
                VIEW_SHARE_REFUSED_MESSAGE.to_string(),
            ));
        }
        Ok(OnCreate::new(create_by))
    }

    /// A person shares a view, or changes one shared with the project, only
    /// if they may manage those; any other view only if they made it. The
    /// update is held to the views checked (`TableViewService.onBeforeUpdate`).
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.props.is_root || update_by.props.is_master_admin {
            return Ok(OnUpdate::new(update_by));
        }
        let may_manage_shared = may_manage_shared_views(&update_by.props, "EditTableView");
        if is_shared_with_project(&update_by.data) && !may_manage_shared {
            return Err(DbError::NotAuthorized(
                VIEW_SHARE_REFUSED_MESSAGE.to_string(),
            ));
        }
        let views = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &view_owner_select())
            .await?;
        let person = update_by.props.user_id.as_deref();
        if !views
            .iter()
            .all(|view| may_write_view(view, person, may_manage_shared))
        {
            return Err(DbError::NotAuthorized(
                VIEW_EDIT_REFUSED_MESSAGE.to_string(),
            ));
        }
        Ok(OnUpdate::new(update_by))
    }

    /// A person deletes a view shared with the project only if they may
    /// manage those, any other only if they made it. The delete is held to
    /// the views checked (`TableViewService.onBeforeDelete`).
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if delete_by.props.is_root || delete_by.props.is_master_admin {
            return Ok(OnDelete::new(delete_by));
        }
        let may_manage_shared = may_manage_shared_views(&delete_by.props, "DeleteTableView");
        let views = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &view_owner_select())
            .await?;
        let person = delete_by.props.user_id.as_deref();
        if !views
            .iter()
            .all(|view| may_write_view(view, person, may_manage_shared))
        {
            return Err(DbError::NotAuthorized(
                VIEW_DELETE_REFUSED_MESSAGE.to_string(),
            ));
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// Carried from `MonitorStatusTimelineHooks::on_before_delete` to `on_delete_success`
/// when a single timeline row is deleted by `_id` (#14073).
#[derive(Debug, Clone)]
struct SingleTimelineDeleteCarry {
    event_id: Uuid,
    monitor_id: String,
    previous_id: Option<String>,
    /// Next `endsAt` written to `previous_id` (`None` writes SQL `NULL`, reopening predecessor).
    next_ends_at: Option<Value>,
}

fn root_no_hooks() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

fn single_row_id_in_query(query: &Map<String, Value>) -> Option<Uuid> {
    match query.get("_id") {
        Some(Value::String(s)) => Uuid::parse_str(s.trim()).ok(),
        Some(Value::Object(obj)) => obj
            .get("value")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok()),
        _ => None,
    }
}

fn row_uuid_str(row: &PgRow, key: &str) -> Option<String> {
    match row.get(key) {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Some(Value::Object(obj)) => obj
            .get("_id")
            .or_else(|| obj.get("value"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string()),
        _ => None,
    }
}

fn row_timestamp_ms(row: &PgRow, key: &str) -> Option<i64> {
    match row.get(key) {
        Some(Value::String(s)) => DateTime::parse_from_rfc3339(s.trim())
            .ok()
            .map(|dt| dt.timestamp_millis()),
        Some(Value::Object(obj)) => obj
            .get("value")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
            .map(|dt| dt.timestamp_millis()),
        _ => None,
    }
}

fn timeline_event_select() -> Map<String, Value> {
    let mut sel = Map::new();
    sel.insert("_id".to_string(), Value::Bool(true));
    sel.insert("monitorId".to_string(), Value::Bool(true));
    sel.insert("monitorStatusId".to_string(), Value::Bool(true));
    sel.insert("projectId".to_string(), Value::Bool(true));
    sel.insert("startsAt".to_string(), Value::Bool(true));
    sel.insert("endsAt".to_string(), Value::Bool(true));
    sel
}

/// `MonitorStatusTimeline` hooks implementing Node's `MonitorStatusTimelineService`
/// single-row neighbour re-chaining & delete-by-query history protection (#14073).
#[derive(Debug, Default, Clone, Copy)]
pub struct MonitorStatusTimelineHooks;

#[async_trait]
impl ModelHooks for MonitorStatusTimelineHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &timeline_event_select())
            .await?;
        if rows.is_empty() {
            return Ok(OnDelete::new(delete_by));
        }

        // Mode 1: Single-row delete by `_id` (`MonitorStatusEventDelete.decide`).
        if let Some(target_id) = single_row_id_in_query(&delete_by.query) {
            if rows.len() == 1 {
                let target = &rows[0];
                let Some(monitor_id) = row_uuid_str(target, "monitorId") else {
                    return Ok(OnDelete::new(delete_by));
                };
                let mut m_query = Map::new();
                m_query.insert("monitorId".to_string(), Value::String(monitor_id.clone()));
                let mut sort = Map::new();
                sort.insert("startsAt".to_string(), Value::String("ASC".to_string()));
                let mut all_events = ctx
                    .service
                    .find_by(
                        ctx.table,
                        m_query,
                        Some(&timeline_event_select()),
                        Some(&sort),
                        0,
                        10_000,
                        &root_no_hooks(),
                        false,
                    )
                    .await?
                    .rows;
                all_events.sort_by(|a, b| {
                    row_timestamp_ms(a, "startsAt")
                        .unwrap_or_default()
                        .cmp(&row_timestamp_ms(b, "startsAt").unwrap_or_default())
                        .then_with(|| {
                            row_uuid_str(a, "_id")
                                .unwrap_or_default()
                                .cmp(&row_uuid_str(b, "_id").unwrap_or_default())
                        })
                });

                if all_events.len() <= 1 {
                    return Err(DbError::BadData(
                        MONITOR_STATUS_ONLY_EVENT_DELETE_MESSAGE.to_string(),
                    ));
                }

                let target_id_str = target_id.to_string();
                let Some(pos) = all_events.iter().position(|r| {
                    row_uuid_str(r, "_id").is_some_and(|id| id.eq_ignore_ascii_case(&target_id_str))
                }) else {
                    return Ok(OnDelete::new(delete_by));
                };

                let now_ms = Utc::now().timestamp_millis();
                let kept_from = now_ms - KEPT_STATUS_HISTORY_DAYS * 86_400_000;
                let (previous_id, next_ends_at) = if pos == 0 {
                    let after_starts = all_events
                        .get(1)
                        .and_then(|r| row_timestamp_ms(r, "startsAt"));
                    let in_effect_until = row_timestamp_ms(target, "endsAt").or(after_starts);
                    if in_effect_until.is_none_or(|until| until > kept_from) {
                        return Err(DbError::BadData(
                            MONITOR_STATUS_OLDEST_WITHIN_90_DAYS_DELETE_MESSAGE.to_string(),
                        ));
                    }
                    (None, None)
                } else {
                    let prev_id = row_uuid_str(&all_events[pos - 1], "_id");
                    let next_ends = if let Some(after) = all_events.get(pos + 1) {
                        after.get("startsAt").cloned()
                    } else {
                        target.get("endsAt").cloned().filter(|v| !v.is_null())
                    };
                    (prev_id, next_ends)
                };

                let carry = SingleTimelineDeleteCarry {
                    event_id: target_id,
                    monitor_id,
                    previous_id,
                    next_ends_at,
                };
                return Ok(OnDelete::with_carry_forward(
                    delete_by,
                    CarryForward::new(carry),
                ));
            }
        }

        // Mode 2: Delete-by-query (`StateTimelineRowsKept`: keep newest row per monitor
        // AND every row covering any part of the last 90 days).
        let now_ms = Utc::now().timestamp_millis();
        let kept_from = now_ms - KEPT_STATUS_HISTORY_DAYS * 86_400_000;
        let mut monitors: HashSet<String> = HashSet::new();
        for row in &rows {
            if let Some(mid) = row_uuid_str(row, "monitorId") {
                monitors.insert(mid);
            }
        }

        let mut protected_ids: HashSet<String> = HashSet::new();
        for monitor_id in monitors {
            let mut m_query = Map::new();
            m_query.insert("monitorId".to_string(), Value::String(monitor_id));
            let mut all_events = ctx
                .service
                .find_by(
                    ctx.table,
                    m_query,
                    Some(&timeline_event_select()),
                    None,
                    0,
                    10_000,
                    &root_no_hooks(),
                    false,
                )
                .await?
                .rows;
            all_events.sort_by(|a, b| {
                row_timestamp_ms(a, "startsAt")
                    .unwrap_or_default()
                    .cmp(&row_timestamp_ms(b, "startsAt").unwrap_or_default())
                    .then_with(|| {
                        row_timestamp_ms(a, "endsAt")
                            .unwrap_or(i64::MAX)
                            .cmp(&row_timestamp_ms(b, "endsAt").unwrap_or(i64::MAX))
                    })
                    .then_with(|| {
                        row_uuid_str(a, "_id")
                            .unwrap_or_default()
                            .cmp(&row_uuid_str(b, "_id").unwrap_or_default())
                    })
            });
            // Keep newest row.
            if let Some(last_id) = all_events.last().and_then(|r| row_uuid_str(r, "_id")) {
                protected_ids.insert(last_id.to_ascii_lowercase());
            }
            // Keep any row whose endsAt > kept_from or open orphan whose next row starts > kept_from.
            for (idx, ev) in all_events.iter().enumerate() {
                let ends_ms = row_timestamp_ms(ev, "endsAt").or_else(|| {
                    all_events
                        .get(idx + 1)
                        .and_then(|next| row_timestamp_ms(next, "startsAt"))
                });
                if ends_ms.is_none_or(|until| until > kept_from) {
                    if let Some(eid) = row_uuid_str(ev, "_id") {
                        protected_ids.insert(eid.to_ascii_lowercase());
                    }
                }
            }
        }

        let deletable_ids: Vec<Value> = rows
            .iter()
            .filter_map(|r| row_uuid_str(r, "_id"))
            .filter(|id| !protected_ids.contains(&id.to_ascii_lowercase()))
            .map(Value::String)
            .collect();

        let mut narrowed: HashMap<String, Value> = HashMap::new();
        narrowed.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": deletable_ids }),
        );
        delete_by.query = narrowed.into_iter().collect();
        Ok(OnDelete::new(delete_by))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_delete.carry_forward.take::<SingleTimelineDeleteCarry>() else {
            return Ok(());
        };
        if !deleted_ids.contains(&carry.event_id) {
            return Ok(());
        }

        // 1. Re-chain predecessor's `endsAt` (explicit NULL if deleted row was current).
        if let Some(prev_id) = &carry.previous_id {
            let mut q = Map::new();
            q.insert("_id".to_string(), Value::String(prev_id.clone()));
            let mut data = Map::new();
            data.insert(
                "endsAt".to_string(),
                carry.next_ends_at.clone().unwrap_or(Value::Null),
            );
            let mut upd = UpdateBy::new(q, data, root_no_hooks());
            upd.limit = 1;
            ctx.service.update_by(ctx.table, upd).await?;
        }

        // 2. Refresh Monitor.currentMonitorStatusId from the surviving latest timeline row.
        let mut m_query = Map::new();
        m_query.insert(
            "monitorId".to_string(),
            Value::String(carry.monitor_id.clone()),
        );
        let mut sort = Map::new();
        sort.insert("startsAt".to_string(), Value::String("DESC".to_string()));
        let latest = ctx
            .service
            .find_by(
                ctx.table,
                m_query,
                Some(&timeline_event_select()),
                Some(&sort),
                0,
                1,
                &root_no_hooks(),
                false,
            )
            .await?
            .rows;

        if let Some(surviving_status_id) = latest
            .first()
            .and_then(|r| row_uuid_str(r, "monitorStatusId"))
        {
            if let Some(monitor_table) = find_table("Monitor") {
                let mut mq = Map::new();
                mq.insert("_id".to_string(), Value::String(carry.monitor_id));
                let mut mdata = Map::new();
                mdata.insert(
                    "currentMonitorStatusId".to_string(),
                    Value::String(surviving_status_id),
                );
                let mut upd = UpdateBy::new(mq, mdata, root_no_hooks());
                upd.limit = 1;
                ctx.service.update_by(monitor_table, upd).await?;
            }
        }
        Ok(())
    }
}

/// `TeamMember`'s Community hooks (Node's `TeamMemberService`):
/// - Resolves `miscDataProps.email` (or `inviteeEmail`) to an existing or newly
///   created placeholder `User`, stamping `userId` before insert.
/// - Enforces duplicate `(userId, teamId)` rejection, `Project.seatLimit`, and
///   the Free-plan 1-seat cap when billing is enabled (#14332).
/// - Auto-accepts invitations for users who already hold an accepted membership
///   in the project; otherwise forces `hasAcceptedInvitation = false` for non-root
///   / non-master-admin callers.
/// - Refreshes cached user permissions via [`PermissionRefreshRelay`] on create,
///   update, and delete, and seeds all 55 default `UserNotificationSetting` rows
///   when a membership is created already accepted or transitions to accepted (#14336).
#[derive(Debug, Clone, Default)]
pub struct TeamMemberHooks {
    billing_enabled: Option<bool>,
    permissions: PermissionRefreshRelay,
}

impl TeamMemberHooks {
    /// Overrides the billing-enabled check (defaults to `ctx.service.rbac().is_billing_enabled`).
    pub fn with_billing_enabled(billing_enabled: bool) -> Self {
        Self {
            billing_enabled: Some(billing_enabled),
            permissions: PermissionRefreshRelay::new(),
        }
    }

    /// Attaches a `PermissionRefreshRelay` so membership changes immediately update
    /// cached permission snapshots.
    pub fn with_permissions(mut self, permissions: PermissionRefreshRelay) -> Self {
        self.permissions = permissions;
        self
    }
}

struct TeamMemberUpdateCarry {
    pairs: Vec<(String, String)>,
    became_accepted: bool,
}

struct TeamMemberDeleteCarry(Vec<(String, String)>);

fn extract_wrapped_text(val: Option<&Value>) -> Option<String> {
    match val? {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Object(obj) => obj
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        _ => None,
    }
}

fn is_free_plan_for_team_member(project: &PgRow, props: &InteractionProps) -> bool {
    if props.is_master_admin {
        return false;
    }
    if props.current_plan == Some(PlanType::Free) {
        return true;
    }
    if project
        .get("planName")
        .and_then(Value::as_str)
        .is_some_and(|name| name.eq_ignore_ascii_case("Free"))
    {
        return true;
    }
    if let Some(plan_id) = project
        .get("paymentProviderPlanId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let plans = SubscriptionPlans::from_env(std::env::vars());
        if plans
            .by_id(plan_id)
            .is_some_and(|p| p.name().eq_ignore_ascii_case("Free"))
        {
            return true;
        }
    }
    false
}

#[async_trait]
impl ModelHooks for TeamMemberHooks {
    fn relations_checked_by_service(
        &self,
        _write: ou_db_pg::ProjectReferenceWrite<'_>,
    ) -> Vec<&'static str> {
        vec!["user"]
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = create_by
            .data
            .get("projectId")
            .and_then(ou_db_pg::relation_id::read)
            .or_else(|| create_by.props.normalized_tenant_id());

        let team_id = create_by
            .data
            .get("teamId")
            .and_then(ou_db_pg::relation_id::read)
            .or_else(|| {
                create_by
                    .data
                    .get("team")
                    .and_then(ou_db_pg::relation_id::read)
            });

        let invited_email = extract_wrapped_text(create_by.misc_data_props.get("email"))
            .or_else(|| extract_wrapped_text(create_by.data.get("inviteeEmail")))
            .or_else(|| extract_wrapped_text(create_by.data.get("userEmail")))
            .map(|e| e.to_ascii_lowercase());

        let invited_name = extract_wrapped_text(create_by.misc_data_props.get("name"));
        if let Some(ref name) = invited_name {
            if !create_by
                .data
                .get("inviteeName")
                .is_some_and(|v| !v.is_null() && v.as_str().is_some_and(|s| !s.trim().is_empty()))
            {
                create_by
                    .data
                    .insert("inviteeName".to_string(), Value::String(name.clone()));
            }
        }

        let mut target_user_id = create_by
            .data
            .get("userId")
            .and_then(ou_db_pg::relation_id::read)
            .or_else(|| {
                create_by
                    .data
                    .get("user")
                    .and_then(ou_db_pg::relation_id::read)
            });

        // Look up existing user by email BEFORE seat-limit checks (so refused invites
        // never leave an orphan User row behind, matching `TeamMemberService.onBeforeCreate`).
        if target_user_id.is_none() {
            if let Some(ref email) = invited_email {
                if let Some(user_table) = find_table("User") {
                    let mut uq = Map::new();
                    uq.insert("email".to_string(), Value::String(email.clone()));
                    let mut uselect = Map::new();
                    uselect.insert("_id".to_string(), Value::Bool(true));
                    if let Some(user_row) = ctx
                        .service
                        .find_by(
                            user_table,
                            uq,
                            Some(&uselect),
                            None,
                            0,
                            1,
                            &InteractionProps::root(),
                            false,
                        )
                        .await?
                        .rows
                        .into_iter()
                        .next()
                    {
                        target_user_id = user_row.get("_id").and_then(ou_db_pg::relation_id::read);
                    }
                }
            }
        }

        let billing_enabled = self
            .billing_enabled
            .unwrap_or_else(|| ctx.service.rbac().is_billing_enabled);

        if billing_enabled {
            if let Some(ref project_id) = project_id {
                if let Some(project_table) = find_table("Project") {
                    let mut pq = Map::new();
                    pq.insert("_id".to_string(), Value::String(project_id.clone()));
                    let mut pselect = Map::new();
                    pselect.insert("_id".to_string(), Value::Bool(true));
                    pselect.insert("seatLimit".to_string(), Value::Bool(true));
                    pselect.insert("planName".to_string(), Value::Bool(true));
                    pselect.insert("paymentProviderPlanId".to_string(), Value::Bool(true));

                    let project_opt = if let Ok(pid) = Uuid::parse_str(project_id) {
                        ctx.service
                            .find_one_by_id(
                                project_table,
                                pid,
                                Some(&pselect),
                                &InteractionProps::root(),
                            )
                            .await?
                    } else {
                        ctx.service
                            .find_by(
                                project_table,
                                pq,
                                Some(&pselect),
                                None,
                                0,
                                1,
                                &InteractionProps::root(),
                                false,
                            )
                            .await?
                            .rows
                            .into_iter()
                            .next()
                    };
                    if let Some(project) = project_opt {
                        let seat_limit = read_i64_field(&project, "seatLimit")
                            .filter(|&n| n > 0)
                            .and_then(|n| usize::try_from(n).ok());
                        let is_free_plan = is_free_plan_for_team_member(&project, &create_by.props);

                        if seat_limit.is_some() || is_free_plan {
                            let mut mq = Map::new();
                            mq.insert("projectId".to_string(), Value::String(project_id.clone()));
                            let mut mselect = Map::new();
                            mselect.insert("_id".to_string(), Value::Bool(true));
                            mselect.insert("userId".to_string(), Value::Bool(true));
                            let existing = ctx
                                .service
                                .find_by(
                                    ctx.table,
                                    mq,
                                    Some(&mselect),
                                    None,
                                    0,
                                    10_000,
                                    &InteractionProps::root(),
                                    false,
                                )
                                .await?
                                .rows;

                            let mut distinct_users: HashSet<String> = HashSet::new();
                            for row in &existing {
                                if let Some(uid) =
                                    row.get("userId").and_then(ou_db_pg::relation_id::read)
                                {
                                    distinct_users.insert(uid.to_ascii_lowercase());
                                }
                            }

                            let already_counted = target_user_id.as_deref().is_some_and(|uid| {
                                distinct_users.contains(&uid.to_ascii_lowercase())
                            });

                            if !already_counted {
                                let people = distinct_users.len();
                                if seat_limit.is_some_and(|limit| people >= limit) {
                                    return Err(DbError::BadData(
                                        TEAM_MEMBER_LIMIT_REACHED_MESSAGE.to_string(),
                                    ));
                                }
                                if is_free_plan && people >= ALLOWED_PEOPLE_IN_FREE_PLAN {
                                    return Err(DbError::BadData(
                                        TEAM_MEMBER_LIMIT_REACHED_FOR_FREE_PLAN_MESSAGE.to_string(),
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }

        // Create a placeholder User account if invited by email and no account exists yet.
        if target_user_id.is_none() {
            if let Some(ref email) = invited_email {
                if let Some(user_table) = find_table("User") {
                    let mut user_data = Map::new();
                    user_data.insert("email".to_string(), Value::String(email.clone()));
                    user_data.insert("isEmailVerified".to_string(), Value::Bool(false));
                    user_data.insert("isMasterAdmin".to_string(), Value::Bool(false));
                    if let Some(ref name) = invited_name {
                        user_data.insert("name".to_string(), Value::String(name.clone()));
                    }
                    let slug_base: String = invited_name
                        .as_deref()
                        .unwrap_or_else(|| email.split('@').next().unwrap_or("user"))
                        .chars()
                        .map(|c| {
                            if c.is_ascii_alphanumeric() {
                                c.to_ascii_lowercase()
                            } else {
                                '-'
                            }
                        })
                        .collect::<String>()
                        .trim_matches('-')
                        .to_string();
                    let rand_suffix = Uuid::new_v4().simple().to_string();
                    let slug = if slug_base.is_empty() {
                        format!("user-{}", &rand_suffix[..10])
                    } else {
                        format!("{slug_base}-{}", &rand_suffix[..10])
                    };
                    user_data.insert("slug".to_string(), Value::String(slug));
                    let created_user = ctx
                        .service
                        .create_with(
                            user_table,
                            CreateBy::new(user_data, InteractionProps::root()),
                        )
                        .await?
                        .record;
                    target_user_id = created_user
                        .get("_id")
                        .and_then(ou_db_pg::relation_id::read);
                }
            }
        }

        if let Some(ref uid) = target_user_id {
            create_by
                .data
                .insert("userId".to_string(), Value::String(uid.clone()));
            create_by.data.remove("user");
        }

        // Reject duplicate (userId, teamId) membership.
        if let (Some(ref uid), Some(ref tid)) = (&target_user_id, &team_id) {
            let mut dup_q = Map::new();
            dup_q.insert("userId".to_string(), Value::String(uid.clone()));
            dup_q.insert("teamId".to_string(), Value::String(tid.clone()));
            let mut dup_sel = Map::new();
            dup_sel.insert("_id".to_string(), Value::Bool(true));
            let dup = ctx
                .service
                .find_by(
                    ctx.table,
                    dup_q,
                    Some(&dup_sel),
                    None,
                    0,
                    1,
                    &InteractionProps::root(),
                    false,
                )
                .await?;
            if !dup.rows.is_empty() {
                return Err(DbError::BadData(
                    TEAM_MEMBER_ALREADY_INVITED_MESSAGE.to_string(),
                ));
            }
        }

        // Only root and master admins may create pre-accepted invitations for users not
        // yet in the project; anyone already accepted in the project is auto-accepted
        // into additional teams.
        let can_create_accepted = create_by.props.is_root || create_by.props.is_master_admin;
        if !can_create_accepted {
            create_by
                .data
                .insert("hasAcceptedInvitation".to_string(), Value::Bool(false));
        }
        if create_by.data.get("hasAcceptedInvitation") != Some(&Value::Bool(true)) {
            if let (Some(ref pid), Some(ref uid)) = (&project_id, &target_user_id) {
                let mut acc_q = Map::new();
                acc_q.insert("projectId".to_string(), Value::String(pid.clone()));
                acc_q.insert("userId".to_string(), Value::String(uid.clone()));
                acc_q.insert("hasAcceptedInvitation".to_string(), Value::Bool(true));
                let mut acc_sel = Map::new();
                acc_sel.insert("_id".to_string(), Value::Bool(true));
                let existing_accepted = ctx
                    .service
                    .find_by(
                        ctx.table,
                        acc_q,
                        Some(&acc_sel),
                        None,
                        0,
                        1,
                        &InteractionProps::root(),
                        false,
                    )
                    .await?;
                if !existing_accepted.rows.is_empty() {
                    create_by
                        .data
                        .insert("hasAcceptedInvitation".to_string(), Value::Bool(true));
                }
            }
        }

        if create_by.data.get("hasAcceptedInvitation") == Some(&Value::Bool(true))
            && create_by
                .data
                .get("invitationAcceptedAt")
                .is_none_or(Value::is_null)
        {
            create_by.data.insert(
                "invitationAcceptedAt".to_string(),
                Value::String(Utc::now().to_rfc3339()),
            );
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let project_id = created
            .get("projectId")
            .and_then(ou_db_pg::relation_id::read);
        let user_id = created.get("userId").and_then(ou_db_pg::relation_id::read);
        if let (Some(ref project_id), Some(ref user_id)) = (&project_id, &user_id) {
            if let Err(err) = self
                .permissions
                .refresh_permissions_in_project(user_id, project_id)
                .await
            {
                warn!(
                    project_id = %project_id,
                    user_id = %user_id,
                    error = %err,
                    "failed to refresh permissions after TeamMember creation"
                );
            }
            if created.get("hasAcceptedInvitation") == Some(&Value::Bool(true)) {
                if let Err(err) =
                    seed_default_notification_settings_via_service(ctx.service, project_id, user_id)
                        .await
                {
                    warn!(
                        project_id = %project_id,
                        user_id = %user_id,
                        error = %err,
                        "failed to seed default notification settings for accepted team member"
                    );
                }
            }
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let became_accepted =
            update_by.data.get("hasAcceptedInvitation") == Some(&Value::Bool(true));
        let affects_permissions = update_by.data.contains_key("hasAcceptedInvitation")
            || update_by.data.contains_key("teamId")
            || update_by.data.contains_key("team");
        if became_accepted || affects_permissions {
            let mut select = Map::new();
            select.insert("_id".to_string(), Value::Bool(true));
            select.insert("projectId".to_string(), Value::Bool(true));
            select.insert("userId".to_string(), Value::Bool(true));
            if let Ok(found) = ctx
                .service
                .find_by(
                    ctx.table,
                    update_by.query.clone(),
                    Some(&select),
                    None,
                    0,
                    1_000,
                    &InteractionProps::root(),
                    false,
                )
                .await
            {
                let pairs: Vec<(String, String)> = found
                    .rows
                    .iter()
                    .filter_map(|row| {
                        let project_id =
                            row.get("projectId").and_then(ou_db_pg::relation_id::read)?;
                        let user_id = row.get("userId").and_then(ou_db_pg::relation_id::read)?;
                        Some((project_id, user_id))
                    })
                    .collect();
                if !pairs.is_empty() {
                    return Ok(OnUpdate::with_carry_forward(
                        update_by,
                        CarryForward::new(TeamMemberUpdateCarry {
                            pairs,
                            became_accepted,
                        }),
                    ));
                }
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(carry) = on_update.carry_forward.take::<TeamMemberUpdateCarry>() {
            let mut seen: HashSet<(String, String)> = HashSet::new();
            for (project_id, user_id) in carry.pairs {
                let key = (
                    project_id.to_ascii_lowercase(),
                    user_id.to_ascii_lowercase(),
                );
                if !seen.insert(key) {
                    continue;
                }
                if let Err(err) = self
                    .permissions
                    .refresh_permissions_in_project(&user_id, &project_id)
                    .await
                {
                    warn!(
                        project_id = %project_id,
                        user_id = %user_id,
                        error = %err,
                        "failed to refresh permissions after TeamMember update"
                    );
                }
                if carry.became_accepted {
                    if let Err(err) = seed_default_notification_settings_via_service(
                        ctx.service,
                        &project_id,
                        &user_id,
                    )
                    .await
                    {
                        warn!(
                            project_id = %project_id,
                            user_id = %user_id,
                            error = %err,
                            "failed to seed default notification settings on invitation acceptance"
                        );
                    }
                }
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        select.insert("userId".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let pairs: Vec<(String, String)> = rows
            .into_iter()
            .filter_map(|row| {
                let project_id = row.get("projectId").and_then(ou_db_pg::relation_id::read)?;
                let user_id = row.get("userId").and_then(ou_db_pg::relation_id::read)?;
                Some((project_id, user_id))
            })
            .collect();
        if pairs.is_empty() {
            Ok(OnDelete::new(delete_by))
        } else {
            Ok(OnDelete::with_carry_forward(
                delete_by,
                CarryForward::new(TeamMemberDeleteCarry(pairs)),
            ))
        }
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(TeamMemberDeleteCarry(pairs)) =
            on_delete.carry_forward.take::<TeamMemberDeleteCarry>()
        {
            let mut seen: HashSet<(String, String)> = HashSet::new();
            for (project_id, user_id) in pairs {
                let key = (
                    project_id.to_ascii_lowercase(),
                    user_id.to_ascii_lowercase(),
                );
                if !seen.insert(key) {
                    continue;
                }
                if let Err(err) = self
                    .permissions
                    .refresh_permissions_in_project(&user_id, &project_id)
                    .await
                {
                    warn!(
                        project_id = %project_id,
                        user_id = %user_id,
                        error = %err,
                        "failed to refresh permissions after TeamMember deletion"
                    );
                }
            }
        }
        Ok(())
    }
}

/// `TeamPermission`'s hooks: invalidates cached project permission snapshots for
/// members of any affected team whenever team permissions are added, updated, or
/// deleted (`TeamPermissionService`).
#[derive(Debug, Clone, Default)]
pub struct TeamPermissionHooks {
    permissions: PermissionRefreshRelay,
}

impl TeamPermissionHooks {
    /// Builds `TeamPermissionHooks` wired to `permissions`.
    pub fn new(permissions: PermissionRefreshRelay) -> Self {
        Self { permissions }
    }

    async fn invalidate_team_members(
        &self,
        ctx: HookContext<'_>,
        project_teams: &[(String, String)],
    ) {
        let Some(tm_table) = find_table("TeamMember") else {
            return;
        };
        let mut owned_pairs: Vec<(String, String)> = Vec::new();
        let mut seen_teams: HashSet<(String, String)> = HashSet::new();
        for (project_id, team_id) in project_teams {
            let key = (
                project_id.to_ascii_lowercase(),
                team_id.to_ascii_lowercase(),
            );
            if !seen_teams.insert(key) {
                continue;
            }
            let mut q = Map::new();
            q.insert("projectId".to_string(), Value::String(project_id.clone()));
            q.insert("teamId".to_string(), Value::String(team_id.clone()));
            let mut select = Map::new();
            select.insert("userId".to_string(), Value::Bool(true));
            if let Ok(found) = ctx
                .service
                .find_by(
                    tm_table,
                    q,
                    Some(&select),
                    None,
                    0,
                    10_000,
                    &InteractionProps::root(),
                    false,
                )
                .await
            {
                for row in found.rows {
                    if let Some(uid) = row.get("userId").and_then(ou_db_pg::relation_id::read) {
                        owned_pairs.push((uid, project_id.clone()));
                    }
                }
            }
        }
        if !owned_pairs.is_empty() {
            let refs: Vec<(&str, &str)> = owned_pairs
                .iter()
                .map(|(uid, pid)| (uid.as_str(), pid.as_str()))
                .collect();
            self.permissions.forget_permissions_in_projects(&refs).await;
        }
    }
}

struct TeamPermissionTeamsCarry(Vec<(String, String)>);

#[async_trait]
impl ModelHooks for TeamPermissionHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(pid), Some(tid)) = (
            created
                .get("projectId")
                .and_then(ou_db_pg::relation_id::read),
            created.get("teamId").and_then(ou_db_pg::relation_id::read),
        ) {
            self.invalidate_team_members(ctx, &[(pid, tid)]).await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let mut select = Map::new();
        select.insert("projectId".to_string(), Value::Bool(true));
        select.insert("teamId".to_string(), Value::Bool(true));
        if let Ok(found) = ctx
            .service
            .find_by(
                ctx.table,
                update_by.query.clone(),
                Some(&select),
                None,
                0,
                1_000,
                &InteractionProps::root(),
                false,
            )
            .await
        {
            let teams: Vec<(String, String)> = found
                .rows
                .into_iter()
                .filter_map(|row| {
                    let pid = row.get("projectId").and_then(ou_db_pg::relation_id::read)?;
                    let tid = row.get("teamId").and_then(ou_db_pg::relation_id::read)?;
                    Some((pid, tid))
                })
                .collect();
            if !teams.is_empty() {
                return Ok(OnUpdate::with_carry_forward(
                    update_by,
                    CarryForward::new(TeamPermissionTeamsCarry(teams)),
                ));
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(TeamPermissionTeamsCarry(teams)) =
            on_update.carry_forward.take::<TeamPermissionTeamsCarry>()
        {
            self.invalidate_team_members(ctx, &teams).await;
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        select.insert("teamId".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let teams: Vec<(String, String)> = rows
            .into_iter()
            .filter_map(|row| {
                let pid = row.get("projectId").and_then(ou_db_pg::relation_id::read)?;
                let tid = row.get("teamId").and_then(ou_db_pg::relation_id::read)?;
                Some((pid, tid))
            })
            .collect();
        if teams.is_empty() {
            Ok(OnDelete::new(delete_by))
        } else {
            Ok(OnDelete::with_carry_forward(
                delete_by,
                CarryForward::new(TeamPermissionTeamsCarry(teams)),
            ))
        }
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(TeamPermissionTeamsCarry(teams)) =
            on_delete.carry_forward.take::<TeamPermissionTeamsCarry>()
        {
            self.invalidate_team_members(ctx, &teams).await;
        }
        Ok(())
    }
}

/// `MonitorTemplate` hooks validating per-step `doNotSyncFields` against the template's
/// `monitorType` on create and update (`MonitorTemplateService.validateSyncFields`).
#[derive(Debug, Clone, Default)]
pub struct MonitorTemplateHooks;

#[async_trait]
impl ModelHooks for MonitorTemplateHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let monitor_type = create_by.data.get("monitorType").and_then(Value::as_str);
        let monitor_steps = create_by.data.get("monitorSteps");
        validate_monitor_steps_sync_fields(monitor_steps, monitor_type)
            .map_err(|err| DbError::BadData(err.to_string()))?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let updates_steps = update_by.data.contains_key("monitorSteps");
        let updates_type = update_by.data.contains_key("monitorType");
        if !updates_steps && !updates_type {
            return Ok(OnUpdate::new(update_by));
        }

        let select: Map<String, Value> = [
            ("_id".to_string(), Value::Bool(true)),
            ("monitorSteps".to_string(), Value::Bool(true)),
            ("monitorType".to_string(), Value::Bool(true)),
        ]
        .into_iter()
        .collect();
        let templates = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        let updated_steps = update_by.data.get("monitorSteps");
        let updated_type = update_by.data.get("monitorType").and_then(Value::as_str);
        for row in &templates {
            let effective_steps = if updates_steps {
                updated_steps
            } else {
                row.get("monitorSteps")
            };
            let effective_type =
                updated_type.or_else(|| row.get("monitorType").and_then(Value::as_str));
            validate_monitor_steps_sync_fields(effective_steps, effective_type)
                .map_err(|err| DbError::BadData(err.to_string()))?;
        }
        Ok(OnUpdate::new(update_by))
    }
}
