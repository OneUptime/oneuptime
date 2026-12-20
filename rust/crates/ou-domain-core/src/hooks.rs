//! The hooks of the models this crate's routes serve: what Node's
//! `FileService`, `ProjectService` and `TableViewService` override when they
//! read, and what `FileService` and `TableViewService` refuse when they
//! write, run by `PgService` where Node's `DatabaseService` runs them, so a
//! read or write through the CRUD API answers what it answers in Node.
//!
//! [`register_model_hooks`] registers them; the server calls it, as it calls
//! each crate's, into the one `PgHookRegistry` it hands every `PgService`.

use crate::account_emails::AccountEmailHooks;
use crate::billing_projects::{
    recharge_if_balance_is_low, AI_AUTO_RECHARGE_FAILED_PREFIX, DIRECT_PLAN_UPDATE_REFUSED_MESSAGE,
    SMS_OR_CALL_AUTO_RECHARGE_FAILED_PREFIX,
};
use crate::monitors_parity::validate_monitor_steps_sync_fields;
use crate::monitors_probes::{
    KEPT_STATUS_HISTORY_DAYS, MONITOR_STATUS_OLDEST_WITHIN_90_DAYS_DELETE_MESSAGE,
    MONITOR_STATUS_ONLY_EVENT_DELETE_MESSAGE,
};
use crate::saas_analytics::{
    register_product_analytics_hooks, AttributionRow, SaasAnalytics, SubscriptionStartedInput,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::default_notification_settings::seed_default_notification_settings_via_service;
use ou_auth::invitation_sso_sign_in::{
    sign_expiring_invitation_token, INVITATION_SSO_SIGN_IN_EXPIRY_DAYS,
};
use ou_auth::message_limits::{InvitationPermit, MessageLimits};
use ou_auth::AuthError;
use ou_billing::{
    BillingError, BillingProvider, BillingService, BillingSettings, MeteredPlanPrice,
    MeteredPlanReportOptions, NewCustomer, ProductType, ServerMeteredPlan, SubscribeToPlan,
    SubscriptionPlans, Trial,
};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::grant_ceiling::{self, PermissionHolder};
use ou_db_pg::metadata::find_table;
use ou_db_pg::relation_id;
use ou_db_pg::{
    AccessChange, AccessChangeAnnouncer, AccessChangeRelay, CarryForward, CreateBy, DbError,
    DeleteBy, FailedStatement, FindBy, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnFind, OnUpdate, PermissionRefreshRelay, PermissionRefresher,
    PgHookRegistry, PgRow, PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy,
};
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_senders::{send_team_member_invitation, TeamInvitationEmail};
use ou_notifications::email_service::{EmailSendOptions, MailService, ProviderMailTransports};
use ou_notifications::email_settings::{
    read_server_email_environment, SERVER_EMAIL_ENVIRONMENT_VARIABLES,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::operator_slack::{
    OperatorSlackWebhooks, ProjectCreatedNotice, ProjectDeletedNotice,
};
use ou_notifications::smtp_egress::EgressPolicy;
use ou_security::malware_scan::MalwareScanner;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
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

/// Refusal when deleting a built-in project team (`BuiltInTeam.BUILT_IN_TEAM_DELETE_MESSAGE`).
pub const BUILT_IN_TEAM_DELETE_MESSAGE: &str =
    "This team comes with every project and can't be deleted.";

/// Refusal when adding owners to a built-in project team (`BuiltInTeam.BUILT_IN_TEAM_OWNERS_MESSAGE`).
pub const BUILT_IN_TEAM_OWNERS_MESSAGE: &str =
    "This team comes with every project and can't have owners.";

/// Refusal when removing the last accepted member of a team with
/// `shouldHaveAtLeastOneMember = true` (`Errors.TeamMemberService.ONE_MEMBER_REQUIRED`).
pub const TEAM_MEMBER_ONE_MEMBER_REQUIRED_MESSAGE: &str =
    "This team should have at least 1 member who has accepted the invitation.";

/// Refusal of an update that marks a membership not accepted (Node's
/// `TeamMemberService.onBeforeUpdate`): leaving goes through the delete, which ends what the
/// membership gave.
pub const TEAM_MEMBER_LEAVE_THROUGH_DELETE_MESSAGE: &str =
    "An accepted team membership must be removed through the leave flow.";

/// Refusal of an update that accepts somebody else's invitation (Node's
/// `TeamMemberService.onBeforeUpdate`).
pub const TEAM_MEMBER_ONLY_INVITEE_ACCEPTS_MESSAGE: &str =
    "Only the person invited can accept an invitation to a team.";

/// Refusal when mutating teams while SCIM Push Groups manages the project.
pub const SCIM_PUSH_GROUPS_CREATE_TEAM_MESSAGE: &str =
    "Cannot create teams while SCIM Push Groups is enabled for this project. Disable Push Groups to manage teams from OneUptime.";

/// Refusal when deleting teams while SCIM Push Groups manages the project.
pub const SCIM_PUSH_GROUPS_DELETE_TEAM_MESSAGE: &str =
    "Cannot delete teams while SCIM Push Groups is enabled for this project. Disable Push Groups to manage teams from OneUptime.";

/// Refusal when deleting team members while SCIM Push Groups manages the project.
pub const SCIM_PUSH_GROUPS_DELETE_MEMBER_MESSAGE: &str =
    "Cannot delete team members while SCIM Push Groups is enabled for this project. Disable Push Groups to manage members from OneUptime.";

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
    /// Optional PostgreSQL pool for background analytics / marketing event enqueueing.
    pub pool: Option<PgPool>,
    /// Server-side product analytics & outbound marketing event facade (`#14695`, `#15568`).
    pub saas_analytics: Arc<SaasAnalytics>,
    /// Operator Slack incoming webhooks (`NOTIFICATION_SLACK_WEBHOOK_ON_*`, #14691).
    pub operator_slack: OperatorSlackWebhooks,
}

impl std::fmt::Debug for ProjectBillingConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectBillingConfig")
            .field("billing_enabled", &self.billing_enabled)
            .field("billing_settings", &self.billing_settings)
            .field("plans_count", &self.subscription_plans.plans().len())
            .field("has_billing_provider", &self.billing_provider.is_some())
            .field("has_cache", &self.cache.is_some())
            .field("has_pool", &self.pool.is_some())
            .field("operator_slack", &self.operator_slack)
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
    register_model_hooks_with_billing_and_limits(
        registry,
        permissions,
        access_changes,
        billing,
        None,
    )
}

/// Same as [`register_model_hooks_with_billing`], also wiring `message_limits`
/// so `TeamMember` creates enforce Node's per-project and global invitation
/// rate limits (`PublicMessageRateLimit.assertTeamMaySend`).
pub fn register_model_hooks_with_billing_and_limits(
    registry: &mut PgHookRegistry,
    permissions: PermissionRefreshRelay,
    access_changes: AccessChangeRelay,
    billing: ProjectBillingConfig,
    message_limits: Option<Arc<MessageLimits>>,
) -> Result<(), HookRegistryError> {
    let analytics_pool = billing.pool.clone();
    let saas_analytics = Arc::clone(&billing.saas_analytics);
    let operator_slack = billing.operator_slack.clone();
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
    registry.register_additional(
        "User",
        Arc::new(AccountEmailHooks::default().with_operator_slack(operator_slack)),
    )?;
    let mut team_member_hooks = TeamMemberHooks::default().with_permissions(permissions.clone());
    if let Some(limits) = message_limits {
        team_member_hooks = team_member_hooks.with_message_limits(limits);
    }
    registry.register("TeamMember", Arc::new(team_member_hooks))?;
    registry.register(
        "TeamPermission",
        Arc::new(TeamPermissionHooks::new(permissions)),
    )?;
    // A cloud budget checked and tidied as it is written, and checked again right after.
    registry.register_additional(
        "CloudBudget",
        Arc::new(crate::cloud_budgets::hooks::CloudBudgetHooks),
    )?;
    // A cost group checked as it is written, and a view whose groups OneUptime makes given
    // them right after it is saved (its own columns are `ou_model_hooks::views`').
    registry.register_additional(
        "CloudCostGroup",
        Arc::new(crate::cloud_cost_groups::hooks::CloudCostGroupHooks),
    )?;
    registry.register_additional(
        "CloudCostView",
        Arc::new(crate::cloud_cost_groups::hooks::CloudCostViewMakesGroups),
    )?;
    // Wire connection & credential hooks (`cloud_parity.rs`), then compose
    // delete-guard, cascade, and icon-publishing hooks on top via `register_additional`.
    crate::cloud_parity::register_connection_and_credential_hooks(registry)?;
    register_delete_and_media_hooks(registry)?;
    register_product_analytics_hooks(registry, analytics_pool, saas_analytics)?;
    Ok(())
}

/// Registers table-driven "refuse while in use" delete hooks (`#14406` Finding 3),
/// `MonitorGroup` status-page resource cleanup (`#14406` Finding 1), and
/// `Probe`/`AIAgent` public icon hooks (`#14421` Finding 7) via `register_additional`.
pub fn register_delete_and_media_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    registry.register_additional(
        "NetworkSnmpCredentialProfile",
        Arc::new(NetworkSnmpCredentialProfileDeleteHooks),
    )?;
    registry.register_additional(
        "NetworkDeviceOidTemplate",
        Arc::new(NetworkDeviceOidTemplateDeleteHooks),
    )?;
    registry.register_additional(
        "IncomingRequestSecret",
        Arc::new(IncomingRequestSecretGuardHooks),
    )?;
    registry.register_additional("NetworkSiteType", Arc::new(NetworkSiteTypeDeleteHooks))?;
    registry.register_additional("NetworkSite", Arc::new(NetworkSiteDeleteHooks))?;
    registry.register_additional(
        "DatabaseServerEndpoint",
        Arc::new(DatabaseServerEndpointDeleteHooks),
    )?;
    registry.register_additional("CloudConnection", Arc::new(CloudConnectionDeleteHooks))?;
    registry.register_additional("BackupRun", Arc::new(BackupRunWriteHooks))?;
    registry.register_additional("DataCheck", Arc::new(DataCheckDeleteHooks))?;
    registry.register_additional(
        "DataReconciliation",
        Arc::new(DataReconciliationDeleteHooks),
    )?;
    registry.register_additional("MonitorGroup", Arc::new(MonitorGroupDeleteHooks))?;
    registry.register_additional(
        "Probe",
        Arc::new(PublicIconHooks {
            table_name: "Probe",
        }),
    )?;
    registry.register_additional(
        "AIAgent",
        Arc::new(PublicIconHooks {
            table_name: "AIAgent",
        }),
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
    pool: Option<PgPool>,
    saas_analytics: Arc<SaasAnalytics>,
    permissions: PermissionRefreshRelay,
    access_changes: AccessChangeRelay,
    operator_slack: OperatorSlackWebhooks,
}

impl std::fmt::Debug for ProjectHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectHooks")
            .field("billing_enabled", &self.billing_enabled)
            .field("billing_settings", &self.billing_settings)
            .field("plans_count", &self.subscription_plans.plans().len())
            .field("has_billing_provider", &self.billing_provider.is_some())
            .field("has_cache", &self.cache.is_some())
            .field("operator_slack", &self.operator_slack)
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
            pool: None,
            saas_analytics: Arc::new(SaasAnalytics::default()),
            operator_slack: OperatorSlackWebhooks::default(),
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
            pool: config.pool,
            saas_analytics: config.saas_analytics,
            permissions: PermissionRefreshRelay::new(),
            access_changes: AccessChangeRelay::new(),
            operator_slack: config.operator_slack,
        }
    }

    /// Wires operator Slack webhooks (`NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_PROJECT`,
    /// `NOTIFICATION_SLACK_WEBHOOK_ON_DELETED_PROJECT`, #14691).
    pub fn with_operator_slack(mut self, operator_slack: OperatorSlackWebhooks) -> Self {
        self.operator_slack = operator_slack;
        self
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
        let Some(DeletedProjectBillingCarry {
            snapshots,
            deletion_reason,
        }) = on_delete.carry_forward.take::<DeletedProjectBillingCarry>()
        else {
            return;
        };
        let deleted_set: HashSet<String> = deleted_ids
            .iter()
            .map(|id| id.to_string().to_ascii_lowercase())
            .collect();
        let notify_slack = self.operator_slack.on_deleted_project.is_some();
        let provider = self
            .billing_enabled
            .then_some(self.billing_provider.as_ref())
            .flatten();

        for snapshot in snapshots {
            if !deleted_set.contains(&snapshot.id.to_ascii_lowercase()) {
                continue;
            }
            if notify_slack {
                // Read subscription status BEFORE cancelling so Slack sees what the customer was
                // paying for (`ProjectService.sendProjectDeletedSlackNotification`, #14691).
                let mut subscription_status = snapshot.subscription_status.clone();
                if let (Some(provider), Some(sub_id)) =
                    (provider, snapshot.subscription_id.as_deref())
                {
                    match provider.get_subscription_status(sub_id).await {
                        Ok(status) => {
                            let s = status.as_str();
                            if !s.is_empty() {
                                subscription_status = Some(s.to_owned());
                            }
                        }
                        Err(err) => {
                            warn!(
                                project_id = %snapshot.id,
                                error = %err,
                                "Could not read the subscription status of deleted project for its Slack message"
                            );
                        }
                    }
                }
                self.operator_slack
                    .notify_project_deleted(&ProjectDeletedNotice {
                        project_id: Some(snapshot.id.clone()),
                        project_name: snapshot.name.clone(),
                        created_at: snapshot.created_at,
                        plan_name: snapshot.plan_name.clone(),
                        subscription_status,
                        created_by_name: snapshot.created_by_name.clone(),
                        created_by_email: snapshot.created_by_email.clone(),
                        deletion_reason: deletion_reason.clone(),
                    });
            }
            let Some(provider) = provider else {
                continue;
            };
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
    name: Option<String>,
    created_at: Option<DateTime<Utc>>,
    plan_name: Option<String>,
    subscription_id: Option<String>,
    metered_subscription_id: Option<String>,
    subscription_status: Option<String>,
    created_by_name: Option<String>,
    created_by_email: Option<String>,
}

#[derive(Debug)]
struct DeletedProjectBillingCarry {
    snapshots: Vec<DeletedProjectBillingSnapshot>,
    deletion_reason: Option<String>,
}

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
        let billing_enabled = self.billing_enabled || ctx.service.rbac().is_billing_enabled;

        // Validate project settings and normalize fields before create (`ProjectService.onBeforeCreate`).
        crate::project_defaults::validate_project_settings(
            &mut create_by.data,
            billing_enabled,
            true,
        )?;
        crate::project_defaults::apply_call_voice_rules(
            ctx.service,
            &mut create_by.data,
            &create_by.props,
            billing_enabled,
        )
        .await?;
        crate::project_defaults::assert_project_telemetry_retention_within_limit(
            ctx.service,
            ctx.table,
            &create_by.data,
            None,
            create_by.props.is_root,
        )
        .await?;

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

        // Refuse missing name, check creator existence & disableUserProjectCreation,
        // refuse duplicate project name for the same creator, and copy creator contact
        // & UTM attribution fields onto the new project.
        crate::project_defaults::apply_creator_checks_and_contact(
            ctx.service,
            ctx.table,
            &mut create_by.data,
            &create_by.props,
        )
        .await?;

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
                create_by.data.insert(
                    "planName".to_string(),
                    Value::String(plan.name().to_string()),
                );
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

        // Apply new-project defaults (INC-/IE-/ALT-/AE-/SM-/CASE- prefixes, 8 AI switches ON,
        // enableSecurityRiskCases = true, securityTrustPrivateAddresses = false,
        // requireUniqueNames = true).
        crate::project_defaults::apply_new_project_defaults(&mut create_by.data);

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
        let billing_enabled = self.billing_enabled || ctx.service.rbac().is_billing_enabled;

        // Validate and normalize project settings on update (`ProjectService.onBeforeUpdate`).
        crate::project_defaults::validate_project_settings(
            &mut update_by.data,
            billing_enabled,
            false,
        )?;
        crate::project_defaults::apply_call_voice_rules(
            ctx.service,
            &mut update_by.data,
            &update_by.props,
            billing_enabled,
        )
        .await?;

        // Three "can turn on" safety checks (public note approval, required on-call policy,
        // required incoming request secret), plus project-owned postmortem status, next-number
        // counter, AI hold priority, and telemetry retention maximum checks.
        crate::project_defaults::assert_public_note_approval_can_turn_on(
            ctx.service,
            ctx.table,
            &mut update_by,
        )
        .await?;
        crate::project_defaults::assert_require_on_call_policy_can_turn_on(
            ctx.service,
            ctx.table,
            &mut update_by,
        )
        .await?;
        crate::project_defaults::assert_incoming_request_secret_can_turn_on(
            ctx.service,
            ctx.table,
            &mut update_by,
        )
        .await?;
        crate::project_defaults::assert_kept_postmortem_statuses_are_the_projects(
            ctx.service,
            ctx.table,
            &mut update_by,
        )
        .await?;
        let patch_snapshot = update_by.data.clone();
        let is_root = update_by.props.is_root;
        crate::project_defaults::assert_project_telemetry_retention_within_limit(
            ctx.service,
            ctx.table,
            &patch_snapshot,
            Some(&mut update_by),
            is_root,
        )
        .await?;
        crate::project_defaults::check_numbers_start_above_highest(
            ctx.service,
            ctx.table,
            &mut update_by,
        )
        .await?;
        crate::project_defaults::check_security_case_ai_hold_priority(
            ctx.service,
            ctx.table,
            &mut update_by,
        )
        .await?;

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
                            if let (Some(pool), Ok(pid)) =
                                (ctx.service.primary_pool(), Uuid::parse_str(project_id))
                            {
                                sqlx::query(
                                    r#"UPDATE "Project"
                                       SET "smsOrCallCurrentBalanceInUSDCents" = LEAST(2147483647, GREATEST(-2147483648, COALESCE("smsOrCallCurrentBalanceInUSDCents", 0)::bigint + $2))::int4,
                                           "lowCallAndSMSBalanceNotificationSentToOwners" = false,
                                           "failedCallAndSMSBalanceChargeNotificationSentToOwners" = false,
                                           "notEnabledSmsOrCallNotificationSentToOwners" = false,
                                           "version" = "version" + 1,
                                           "updatedAt" = now()
                                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                                )
                                .bind(pid)
                                .bind(added)
                                .execute(pool)
                                .await
                                .map_err(|e| DbError::Database(e.to_string()))?;
                            } else {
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
                                    "failedCallAndSMSBalanceChargeNotificationSentToOwners"
                                        .to_string(),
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
                            if let (Some(pool), Ok(pid)) =
                                (ctx.service.primary_pool(), Uuid::parse_str(project_id))
                            {
                                sqlx::query(
                                    r#"UPDATE "Project"
                                       SET "aiCurrentBalanceInUSDCents" = LEAST(2147483647, GREATEST(-2147483648, COALESCE("aiCurrentBalanceInUSDCents", 0)::bigint + $2))::int4,
                                           "lowAiBalanceNotificationSentToOwners" = false,
                                           "failedAiBalanceChargeNotificationSentToOwners" = false,
                                           "notEnabledAiNotificationSentToOwners" = false,
                                           "version" = "version" + 1,
                                           "updatedAt" = now()
                                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                                )
                                .bind(pid)
                                .bind(added)
                                .execute(pool)
                                .await
                                .map_err(|e| DbError::Database(e.to_string()))?;
                            } else {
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
        }

        Ok(OnUpdate::new(update_by))
    }

    /// Announces `SignInRulesChanged` / `ProjectBlockChanged` so cached project
    /// standing (`PgAuthResolver`) immediately reflects `requireSsoForLogin`,
    /// `requireSsoWithSsoProviderId`, and `isBlocked` updates. A project's
    /// ingestion budgets, or whether it publishes its usage as metrics, apply at
    /// once to this server's ingest, and within a minute on every other's
    /// (`clearProjectCache`, `forgetProject`).
    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let data = &on_update.update_by.data;
        let budgets_changed = ou_telemetry::PROJECT_BUDGET_COLUMNS
            .iter()
            .any(|column| data.contains_key(*column));
        let usage_metrics_changed = data.contains_key("publishTelemetryUsageMetrics");
        for id in updated_ids {
            let project_id = id.to_string();
            if budgets_changed {
                ou_telemetry::forget_project_budgets(&project_id);
            } else if usage_metrics_changed {
                ou_telemetry::forget_project_attribution(&project_id);
            }
        }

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
                if let Some(email) = owner_email.clone() {
                    created.insert("createdOwnerEmail".to_string(), Value::String(email));
                }
                if let Some(name) = owner_name {
                    created.insert("createdOwnerName".to_string(), Value::String(name));
                }

                if let Some(email) = owner_email.as_deref() {
                    let created_at = read_text_field(&created, "createdAt")
                        .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
                        .map(|dt| dt.with_timezone(&Utc))
                        .unwrap_or_else(Utc::now);
                    let attribution = AttributionRow::from_pg_row(&created);
                    self.saas_analytics.on_subscription_started(
                        self.pool.as_ref().or(ctx.service.primary_pool()),
                        SubscriptionStartedInput {
                            project_id: project_id_str,
                            owner_email: email,
                            plan,
                            plan_id: plan_id_str,
                            seats: 1,
                            trial_ends_at: subscription.trial_ends_at,
                            created_at,
                            attribution: &attribution,
                        },
                    );
                }
            }
        }

        if let Some(ref project_id) = project_id {
            let reseller_id = created
                .get("resellerId")
                .and_then(ou_db_pg::relation_id::read);
            crate::project_defaults::seed_project_defaults_with_reseller(
                ctx.service,
                project_id,
                creator_id.as_deref(),
                reseller_id.as_deref(),
                &self.permissions,
            )
            .await?;

            // Copy server-configured default incident, alert, and telemetry retention
            // from GlobalConfig onto the new project (`ProjectService.applyServerRetentionDefaults`).
            let retention_applied = crate::project_defaults::apply_server_retention_defaults(
                ctx.service,
                ctx.table,
                project_id,
            )
            .await;
            for (k, v) in retention_applied {
                created.insert(k, v);
            }
        }
        if let (Some(ref project_id), Some(ref creator_id)) = (&project_id, &creator_id) {
            if let Err(err) =
                seed_default_notification_settings_via_service(ctx.service, project_id, creator_id)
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
        if let (Some(project_id_str), Some(owner_email)) = (
            project_id.as_deref(),
            read_text_field(&created, "createdOwnerEmail"),
        ) {
            let plan_name = read_text_field(&created, "planName").unwrap_or_default();
            let attribution = AttributionRow::from_pg_row(&created);
            self.saas_analytics.on_project_created(
                project_id_str,
                &owner_email,
                &plan_name,
                &attribution,
            );
        }
        if self.operator_slack.on_created_project.is_some() {
            let mut owner_name = read_text_field(&created, "createdOwnerName");
            let mut owner_email = read_text_field(&created, "createdOwnerEmail");
            let owner_user_id =
                creator_id
                    .as_deref()
                    .or(on_create.create_by.props.user_id.as_deref());
            if let (true, Some(uid), Some(user_table)) = (
                owner_name.is_none() || owner_email.is_none(),
                owner_user_id,
                find_table("User"),
            ) {
                if let Ok(user_uuid) = Uuid::parse_str(uid) {
                    let mut uselect = Map::new();
                    uselect.insert("email".to_string(), Value::Bool(true));
                    uselect.insert("name".to_string(), Value::Bool(true));
                    if let Ok(Some(user_row)) = ctx
                        .service
                        .find_one_by_id(user_table, user_uuid, Some(&uselect), &root_no_hooks())
                        .await
                    {
                        if owner_name.is_none() {
                            owner_name = read_text_field(&user_row, "name");
                        }
                        if owner_email.is_none() {
                            owner_email = read_text_field(&user_row, "email");
                        }
                    }
                }
            }
            self.operator_slack
                .notify_project_created(&ProjectCreatedNotice {
                    project_id: project_id.clone(),
                    project_name: read_text_field(&created, "name"),
                    created_owner_name: owner_name,
                    created_owner_email: owner_email,
                    plan_name: read_text_field(&created, "planName"),
                    subscription_status: read_text_field(
                        &created,
                        "paymentProviderSubscriptionStatus",
                    ),
                    is_billing_enabled: self.billing_enabled,
                });
        }
        Ok(created)
    }

    /// Snapshots subscription IDs and project metadata on projects about to be deleted so
    /// [`Self::on_delete_success`] can notify Slack and cancel their Stripe subscriptions
    /// (`ProjectService.onBeforeDelete`).
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let needs_billing = self.billing_enabled && self.billing_provider.is_some();
        let needs_slack = self.operator_slack.on_deleted_project.is_some();
        if !needs_billing && !needs_slack {
            return Ok(OnDelete::new(delete_by));
        }
        let select: Map<String, Value> = [
            ("_id".to_string(), Value::Bool(true)),
            ("name".to_string(), Value::Bool(true)),
            ("createdAt".to_string(), Value::Bool(true)),
            ("planName".to_string(), Value::Bool(true)),
            (
                "paymentProviderSubscriptionId".to_string(),
                Value::Bool(true),
            ),
            (
                "paymentProviderMeteredSubscriptionId".to_string(),
                Value::Bool(true),
            ),
            (
                "paymentProviderSubscriptionStatus".to_string(),
                Value::Bool(true),
            ),
            ("createdByUserId".to_string(), Value::Bool(true)),
            ("createdOwnerName".to_string(), Value::Bool(true)),
            ("createdOwnerEmail".to_string(), Value::Bool(true)),
        ]
        .into_iter()
        .collect();
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let deletion_reason: Option<String> = delete_by
            .misc_data_props
            .get("deletionReason")
            .and_then(Value::as_str)
            .map(|s| {
                s.replace('\0', "")
                    .trim()
                    .chars()
                    .take(5_000)
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty());
        let user_table = find_table("User");
        let mut snapshots = Vec::new();
        for row in rows {
            let Some(id) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
                continue;
            };
            let subscription_id = read_text_field(&row, "paymentProviderSubscriptionId");
            let metered_subscription_id =
                read_text_field(&row, "paymentProviderMeteredSubscriptionId");
            if !needs_slack && subscription_id.is_none() && metered_subscription_id.is_none() {
                continue;
            }
            let created_at = row
                .get("createdAt")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc));
            let mut created_by_name = read_text_field(&row, "createdOwnerName");
            let mut created_by_email = read_text_field(&row, "createdOwnerEmail");
            if needs_slack {
                if let (Some(uid), Some(user_table)) = (
                    row.get("createdByUserId")
                        .and_then(ou_db_pg::relation_id::read),
                    user_table,
                ) {
                    if let Ok(user_uuid) = Uuid::parse_str(&uid) {
                        let mut uselect = Map::new();
                        uselect.insert("name".to_string(), Value::Bool(true));
                        uselect.insert("email".to_string(), Value::Bool(true));
                        if let Ok(Some(user_row)) = ctx
                            .service
                            .find_one_by_id(user_table, user_uuid, Some(&uselect), &root_no_hooks())
                            .await
                        {
                            if let Some(name) = read_text_field(&user_row, "name") {
                                created_by_name = Some(name);
                            }
                            if let Some(email) = read_text_field(&user_row, "email") {
                                created_by_email = Some(email);
                            }
                        }
                    }
                }
            }
            snapshots.push(DeletedProjectBillingSnapshot {
                id,
                name: read_text_field(&row, "name"),
                created_at,
                plan_name: read_text_field(&row, "planName"),
                subscription_id,
                metered_subscription_id,
                subscription_status: read_text_field(&row, "paymentProviderSubscriptionStatus"),
                created_by_name,
                created_by_email,
            });
        }
        if snapshots.is_empty() {
            Ok(OnDelete::new(delete_by))
        } else {
            Ok(OnDelete::with_carry_forward(
                delete_by,
                CarryForward::new(DeletedProjectBillingCarry {
                    snapshots,
                    deletion_reason,
                }),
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

/// Set to `false` in the `miscDataProps` of OneUptime's own create of a pending membership: no
/// invitation email goes. SCIM invites somebody into several teams, and mails them once
/// (`ProjectSCIMAccountPolicy.addUserToTeam`).
pub const SEND_INVITATION_EMAIL_KEY: &str = "sendInvitationEmail";

/// Whether the membership `create_by` makes may be mailed about.
fn may_send_invitation_email(create_by: &CreateBy) -> bool {
    let asked = create_by.misc_data_props.get(SEND_INVITATION_EMAIL_KEY);
    !create_by.props.ignore_hooks
        && !(create_by.props.is_root && asked == Some(&Value::Bool(false)))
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
    mail_service: Option<Arc<MailService>>,
    message_limits: Option<Arc<MessageLimits>>,
}

impl TeamMemberHooks {
    /// Overrides the billing-enabled check (defaults to `ctx.service.rbac().is_billing_enabled`).
    pub fn with_billing_enabled(billing_enabled: bool) -> Self {
        Self {
            billing_enabled: Some(billing_enabled),
            permissions: PermissionRefreshRelay::new(),
            mail_service: None,
            message_limits: None,
        }
    }

    /// Attaches a `PermissionRefreshRelay` so membership changes immediately update
    /// cached permission snapshots.
    pub fn with_permissions(mut self, permissions: PermissionRefreshRelay) -> Self {
        self.permissions = permissions;
        self
    }

    /// Attaches an explicit [`MailService`] for sending team invitation emails (used by
    /// tests and callers wiring a custom transport).
    pub fn with_mail_service(mut self, mail_service: Arc<MailService>) -> Self {
        self.mail_service = Some(mail_service);
        self
    }

    /// Enforces Node's per-project and global invitation limits (`assertTeamMaySend`)
    /// before creating a pending membership that will email an invitee.
    pub fn with_message_limits(mut self, message_limits: Arc<MessageLimits>) -> Self {
        self.message_limits = Some(message_limits);
        self
    }
}

struct TeamMemberCreateCarry {
    permit: Option<InvitationPermit>,
}

fn invitation_limit_refusal(error: AuthError) -> DbError {
    match error {
        AuthError::Thrown { error, .. } => invitation_limit_refusal(*error),
        AuthError::TooManyRequests(message) => DbError::TooManyRequests(message),
        AuthError::ServiceUnavailable(message) => DbError::ServiceUnavailable(message),
        other => DbError::BadData(other.to_string()),
    }
}

/// Where the emails hooks send link to: the server's own address.
pub(crate) fn hook_home_url(env: &EnvSource) -> String {
    let protocol = env
        .get_non_empty("HTTP_PROTOCOL")
        .filter(|p| p.eq_ignore_ascii_case("http") || p.eq_ignore_ascii_case("http://"))
        .map_or("https", |_| "http");
    let host = env
        .get_non_empty("HOST")
        .unwrap_or_else(|| "localhost".to_string());
    format!("{protocol}://{}", host.trim_end_matches('/'))
}

/// What sends the emails of hooks, with the server's own email settings.
pub(crate) fn build_hook_mail_service(
    pool: &PgPool,
    encryption_secret: &str,
    billing_enabled: bool,
    env: &EnvSource,
    home_url: &str,
) -> Arc<MailService> {
    let pg_cfg = PgServiceConfig {
        encryption_secret: encryption_secret.to_string(),
        ..PgServiceConfig::default()
    };
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        pg_cfg,
    ));
    let store = Arc::new(PgEmailStore::new(pg_service));
    let transports = Arc::new(ProviderMailTransports::new(
        Arc::new(LocalCacheBackend::new(16)),
        EgressPolicy::new(true),
    ));
    let values: BTreeMap<String, String> = SERVER_EMAIL_ENVIRONMENT_VARIABLES
        .iter()
        .filter_map(|&name| Some((name.to_string(), env.get(name)?.to_string())))
        .collect();
    let env_reading = read_server_email_environment(&values);
    let render_settings = EmailRenderSettings {
        branding: None,
        is_billing_enabled: billing_enabled,
        server_support_email: None,
        year: None,
    };
    Arc::new(MailService::new(
        store,
        transports,
        env_reading,
        render_settings,
        format!("{home_url}/admin"),
    ))
}

struct TeamMemberUpdateCarry {
    pairs: Vec<(String, String)>,
    became_accepted: bool,
}

struct DeletedTeamMemberSnapshot {
    id: String,
    project_id: String,
    user_id: String,
    team_id: Option<String>,
    has_accepted_invitation: bool,
}

/// Taking someone out of a team lifts its blocks from them (Node's
/// `TeamMemberService.assertRemoverMayLiftBlocks`): a block on one team wins over an allow on
/// another, so once a person is out of a team that blocks a permission, what their other
/// teams allow reaches what the block took away. Whoever removes an accepted membership - the
/// person leaving included - could grant every block row of its team, or the removal is
/// refused before anything is removed. Asked only where a block is lifted from someone who
/// keeps another accepted membership of the project once these go; nothing is refused to
/// whoever may hand on every permission (OneUptime's own removals, a master admin, a Project
/// Owner).
async fn assert_remover_may_lift_blocks(
    ctx: &HookContext<'_>,
    members: &[DeletedTeamMemberSnapshot],
    props: &InteractionProps,
) -> Result<(), DbError> {
    if grant_ceiling::can_grant_every_permission(props) {
        return Ok(());
    }
    let person = |member: &DeletedTeamMemberSnapshot| {
        (
            member.user_id.to_ascii_lowercase(),
            member.project_id.to_ascii_lowercase(),
        )
    };
    let mut removed_by_person: HashMap<(String, String), Vec<String>> = HashMap::new();
    for member in members {
        removed_by_person
            .entry(person(member))
            .or_default()
            .push(member.id.clone());
    }
    let members_table = find_table("TeamMember").ok_or_else(|| {
        DbError::Database("The TeamMember table is not in the schema.".to_string())
    })?;
    let mut keeps_membership: HashMap<(String, String), bool> = HashMap::new();
    // The teams whose blocks are lifted from someone, by project and by whether that someone
    // is the remover, leaving.
    let mut lifted: BTreeMap<(String, bool), Vec<String>> = BTreeMap::new();
    for member in members {
        let Some(team_id) = member.team_id.as_deref() else {
            continue;
        };
        if !member.has_accepted_invitation {
            continue;
        }
        let key = person(member);
        let keeps = match keeps_membership.get(&key) {
            Some(keeps) => *keeps,
            None => {
                let removed = removed_by_person.get(&key).cloned().unwrap_or_default();
                let query = json!({
                    "userId": member.user_id, "projectId": member.project_id,
                    "hasAcceptedInvitation": true,
                    "_id": { "_type": "IncludesNone", "value": removed },
                });
                let kept = ctx
                    .service
                    .count_by(
                        members_table,
                        query.as_object().cloned().unwrap_or_default(),
                        Some(1),
                        &InteractionProps::root(),
                        false,
                    )
                    .await?
                    .count
                    > 0;
                keeps_membership.insert(key, kept);
                kept
            }
        };
        if !keeps {
            continue;
        }
        let leaves = props
            .user_id
            .as_deref()
            .is_some_and(|user| user.eq_ignore_ascii_case(&member.user_id));
        let teams = lifted
            .entry((member.project_id.clone(), leaves))
            .or_default();
        if !teams
            .iter()
            .any(|known| known.eq_ignore_ascii_case(team_id))
        {
            teams.push(team_id.to_string());
        }
    }
    for ((project_id, leaves), team_ids) in lifted {
        grant_ceiling::assert_can_lift_team_blocks(
            ctx.service,
            &team_ids,
            &project_id,
            props,
            leaves,
        )
        .await?;
    }
    Ok(())
}

struct TeamMemberDeleteCarry(Vec<DeletedTeamMemberSnapshot>);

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

        // Node's `TeamMemberService.onBeforeCreate`, before anything is read or written for the
        // invitation: the membership is the request's project's, of a team of it, and the
        // inviter could grant every row of that team - joining a team hands a person all of
        // them (`TeamPermissionService.assertCanGrantTeamPermissions`).
        if !create_by.props.is_root && !create_by.props.is_master_admin {
            let project = project_id.clone().ok_or_else(|| {
                DbError::BadData(
                    "The request did not say which project to invite the member to.".to_string(),
                )
            })?;
            let team = team_id.clone().ok_or_else(|| {
                DbError::BadData(
                    "The request did not say which team to invite the member to.".to_string(),
                )
            })?;
            grant_ceiling::assert_project_is_tenant(
                &project,
                &create_by.props,
                "Team members can only be managed inside the current project.",
            )?;
            if team_of_project(&ctx, &team, &project).await?.is_none() {
                return Err(DbError::BadData(
                    "This team no longer exists in this project. Reload the page and pick another team."
                        .to_string(),
                ));
            }
            grant_ceiling::assert_can_grant_team_permissions(
                ctx.service,
                &team,
                &project,
                &create_by.props,
            )
            .await?;
        }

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
        let mut invitation_address = invited_email.clone();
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
        } else if invitation_address.is_none() {
            // A person picked by id is counted by their account's address, the same way.
            if let (Some(uid_str), Some(user_table)) =
                (target_user_id.as_deref(), find_table("User"))
            {
                if let Ok(uid) = Uuid::parse_str(uid_str) {
                    let mut uselect = Map::new();
                    uselect.insert("email".to_string(), Value::Bool(true));
                    if let Ok(Some(user_row)) = ctx
                        .service
                        .find_one_by_id(user_table, uid, Some(&uselect), &InteractionProps::root())
                        .await
                    {
                        invitation_address = extract_wrapped_text(user_row.get("email"))
                            .map(|e| e.to_ascii_lowercase());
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

        // Reject duplicate (userId, teamId) membership BEFORE counting or creating a user.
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

        // Count the invitation BEFORE creating a placeholder User row, so a refused
        // invitation leaves no orphan account behind (`TeamMemberService.onBeforeCreate`).
        let will_be_accepted =
            create_by.data.get("hasAcceptedInvitation") == Some(&Value::Bool(true));
        let invitation_permit = if !will_be_accepted && may_send_invitation_email(&create_by) {
            if let (Some(ref limits), Some(ref pid), Some(ref addr)) =
                (&self.message_limits, &project_id, &invitation_address)
            {
                Some(
                    limits
                        .assert_project_may_invite(pid, addr)
                        .await
                        .map_err(invitation_limit_refusal)?,
                )
            } else {
                None
            }
        } else {
            None
        };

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
                    let created_user = match ctx
                        .service
                        .create_with(
                            user_table,
                            CreateBy::new(user_data, InteractionProps::root()),
                        )
                        .await
                    {
                        Ok(result) => result.record,
                        Err(err) => {
                            if let (Some(ref limits), Some(permit)) =
                                (&self.message_limits, invitation_permit)
                            {
                                limits.give_back_invitation(permit).await;
                            }
                            return Err(err);
                        }
                    };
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

        // Keep the invited address on a pending membership (`TeamMemberService.onBeforeCreate`,
        // #10175) so pending invitees are identifiable by the address they were invited at.
        let is_accepted = create_by.data.get("hasAcceptedInvitation") == Some(&Value::Bool(true));
        if !is_accepted {
            if let Some(ref email) = invited_email {
                create_by
                    .data
                    .insert("inviteeEmail".to_string(), Value::String(email.clone()));
            } else {
                create_by.data.remove("inviteeEmail");
            }
        } else {
            create_by.data.remove("inviteeEmail");
        }

        match invitation_permit {
            Some(permit) => Ok(OnCreate::with_carry_forward(
                create_by,
                CarryForward::new(TeamMemberCreateCarry {
                    permit: Some(permit),
                }),
            )),
            None => Ok(OnCreate::new(create_by)),
        }
    }

    async fn on_create_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        on_create: Option<&mut OnCreate>,
        _statement: FailedStatement,
    ) {
        if let Some(ref limits) = self.message_limits {
            if let Some(permit) = on_create
                .and_then(|c| c.carry_forward.take::<TeamMemberCreateCarry>())
                .and_then(|carry| carry.permit)
            {
                limits.give_back_invitation(permit).await;
            }
        }
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        let invitation_permit = on_create
            .carry_forward
            .take::<TeamMemberCreateCarry>()
            .and_then(|carry| carry.permit);
        let project_id = created
            .get("projectId")
            .and_then(ou_db_pg::relation_id::read);
        let user_id = created.get("userId").and_then(ou_db_pg::relation_id::read);
        let is_accepted = created.get("hasAcceptedInvitation") == Some(&Value::Bool(true));

        if (is_accepted || !may_send_invitation_email(&on_create.create_by))
            && self.message_limits.is_some()
        {
            if let (Some(ref limits), Some(permit)) = (&self.message_limits, invitation_permit) {
                limits.give_back_invitation(permit).await;
            }
        }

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
            if is_accepted {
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

        // Send team invitation email when creating a pending (unaccepted) membership
        // and a live mailer/PG pool is configured (`#14452` F1).
        if !is_accepted && may_send_invitation_email(&on_create.create_by) {
            let env = EnvSource::from_process_env().unwrap_or_default();
            let home_url = hook_home_url(&env);
            let billing_enabled = self
                .billing_enabled
                .unwrap_or_else(|| ctx.service.rbac().is_billing_enabled);
            let live_mail = self.mail_service.clone().or_else(|| {
                ctx.service.primary_pool().map(|pool| {
                    build_hook_mail_service(
                        pool,
                        ctx.service.encryption_secret(),
                        billing_enabled,
                        &env,
                        &home_url,
                    )
                })
            });

            if let Some(mail) = live_mail {
                let mut to_email = extract_wrapped_text(created.get("inviteeEmail"))
                    .or_else(|| {
                        extract_wrapped_text(on_create.create_by.misc_data_props.get("email"))
                    })
                    .map(|e| e.to_ascii_lowercase());
                let mut is_registered = false;

                if let (Some(uid_str), Some(user_table)) = (user_id.as_deref(), find_table("User"))
                {
                    if let Ok(uid) = Uuid::parse_str(uid_str) {
                        let mut sel = Map::new();
                        sel.insert("email".to_string(), Value::Bool(true));
                        sel.insert("password".to_string(), Value::Bool(true));
                        if let Ok(Some(user_row)) = ctx
                            .service
                            .find_one_by_id(user_table, uid, Some(&sel), &InteractionProps::root())
                            .await
                        {
                            if to_email.is_none() {
                                to_email = extract_wrapped_text(user_row.get("email"))
                                    .map(|e| e.to_ascii_lowercase());
                            }
                            is_registered = user_row
                                .get("password")
                                .and_then(Value::as_str)
                                .is_some_and(|p| !p.trim().is_empty());
                        }
                    }
                }

                let sent = if let Some(ref recipient) = to_email {
                    let mut project_name = "OneUptime".to_string();
                    if let (Some(pid_str), Some(project_table)) =
                        (project_id.as_deref(), find_table("Project"))
                    {
                        if let Ok(pid) = Uuid::parse_str(pid_str) {
                            let mut sel = Map::new();
                            sel.insert("name".to_string(), Value::Bool(true));
                            if let Ok(Some(proj_row)) = ctx
                                .service
                                .find_one_by_id(
                                    project_table,
                                    pid,
                                    Some(&sel),
                                    &InteractionProps::root(),
                                )
                                .await
                            {
                                if let Some(name) = extract_wrapped_text(proj_row.get("name")) {
                                    project_name = name;
                                }
                            }
                        }
                    }

                    let inviter_user_id = on_create.create_by.props.user_id.clone().or_else(|| {
                        created
                            .get("createdByUserId")
                            .and_then(ou_db_pg::relation_id::read)
                    });
                    let mut invited_by_name: Option<String> = None;
                    if let (Some(inviter_str), Some(user_table)) =
                        (inviter_user_id.as_deref(), find_table("User"))
                    {
                        if let Ok(inviter_uid) = Uuid::parse_str(inviter_str) {
                            let mut sel = Map::new();
                            sel.insert("name".to_string(), Value::Bool(true));
                            if let Ok(Some(inviter_row)) = ctx
                                .service
                                .find_one_by_id(
                                    user_table,
                                    inviter_uid,
                                    Some(&sel),
                                    &InteractionProps::root(),
                                )
                                .await
                            {
                                invited_by_name = extract_wrapped_text(inviter_row.get("name"));
                            }
                        }
                    }

                    let register_link = if is_registered {
                        format!("{home_url}/accounts")
                    } else {
                        let token_uuid = Uuid::new_v4();
                        let token = token_uuid.to_string();
                        let expires_at =
                            Utc::now() + ChronoDuration::days(INVITATION_SSO_SIGN_IN_EXPIRY_DAYS);
                        if let (Some(pool), Some(uid_str)) =
                            (ctx.service.primary_pool(), user_id.as_deref())
                        {
                            if let Ok(uid) = Uuid::parse_str(uid_str) {
                                let _ = sqlx::query(
                                    r#"INSERT INTO "EmailVerificationToken"
                                       ("_id", "userId", "email", "token", "expires", "version",
                                        "createdByActorType", "createdAt", "updatedAt")
                                       VALUES ($1, $2, $3, $4, $5, 1, 'System', now(), now())"#,
                                )
                                .bind(Uuid::new_v4())
                                .bind(uid)
                                .bind(recipient)
                                .bind(token_uuid)
                                .bind(expires_at)
                                .execute(pool)
                                .await;
                            }
                        }
                        let expires_at_unix = expires_at.timestamp();
                        let secret = ctx.service.encryption_secret();
                        let signing_key = TokenSigningKey::from_encryption_secret(
                            (!secret.is_empty()).then_some(secret),
                        );
                        let signature = sign_expiring_invitation_token(
                            &signing_key,
                            &token,
                            project_id.as_deref().unwrap_or_default(),
                            expires_at_unix,
                        );
                        let encoded_email = utf8_percent_encode(recipient, NON_ALPHANUMERIC);
                        format!(
                            "{home_url}/accounts/register?email={encoded_email}&token={token}&expires={expires_at_unix}&signature={signature}"
                        )
                    };

                    let options = EmailSendOptions {
                        project_id: project_id.clone(),
                        about: EmailAbout {
                            user_id: user_id.clone(),
                            ..EmailAbout::default()
                        },
                        ..EmailSendOptions::default()
                    };
                    let params = TeamInvitationEmail {
                        to_email: recipient,
                        project_name: &project_name,
                        register_link: &register_link,
                        home_url: &home_url,
                        invited_by_name: invited_by_name.as_deref(),
                    };
                    match send_team_member_invitation(&mail, &params, &options).await {
                        Ok(()) => true,
                        Err(err) => {
                            warn!(
                                project_id = ?project_id,
                                user_id = ?user_id,
                                error = %err,
                                "failed to send team member invitation email on TeamMember creation"
                            );
                            false
                        }
                    }
                } else {
                    false
                };
                created.insert("invitationEmailSent".to_string(), Value::Bool(sent));
            }
        }

        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // What the write sets the flag to, read as the write binds it.
        let accepts = update_by
            .data
            .get("hasAcceptedInvitation")
            .and_then(ou_db_pg::query::written_boolean);
        if !update_by.props.is_root && !update_by.props.is_master_admin {
            check_acceptance_change(ctx, &mut update_by, accepts).await?;
        }
        let became_accepted = accepts == Some(true);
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
        select.insert("teamId".to_string(), Value::Bool(true));
        select.insert("hasAcceptedInvitation".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let snapshots: Vec<DeletedTeamMemberSnapshot> = rows
            .into_iter()
            .filter_map(|row| {
                let id = row.get("_id").and_then(ou_db_pg::relation_id::read)?;
                let project_id = row.get("projectId").and_then(ou_db_pg::relation_id::read)?;
                let user_id = row.get("userId").and_then(ou_db_pg::relation_id::read)?;
                let team_id = row.get("teamId").and_then(ou_db_pg::relation_id::read);
                let has_accepted_invitation = row
                    .get("hasAcceptedInvitation")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Some(DeletedTeamMemberSnapshot {
                    id,
                    project_id,
                    user_id,
                    team_id,
                    has_accepted_invitation,
                })
            })
            .collect();

        // Enforce SCIM Push Groups lock and `Team.shouldHaveAtLeastOneMember` (#14487 Finding 3).
        if !snapshots.is_empty() {
            let mut scim_cache: HashMap<String, bool> = HashMap::new();
            let mut project_ids: Vec<String> = Vec::new();
            for snap in &snapshots {
                let key = snap.project_id.to_ascii_lowercase();
                if let Entry::Vacant(entry) = scim_cache.entry(key) {
                    let enabled = is_scim_push_groups_enabled(&ctx, &snap.project_id).await?;
                    entry.insert(enabled);
                    project_ids.push(snap.project_id.clone());
                }
            }
            if !delete_by.props.is_root {
                for pid in &project_ids {
                    if scim_cache
                        .get(&pid.to_ascii_lowercase())
                        .copied()
                        .unwrap_or(false)
                    {
                        return Err(DbError::BadData(
                            SCIM_PUSH_GROUPS_DELETE_MEMBER_MESSAGE.to_string(),
                        ));
                    }
                }
            }
            // A removal lifts the team's blocks from whoever stays.
            assert_remover_may_lift_blocks(&ctx, &snapshots, &delete_by.props).await?;
            assert_teams_keep_required_member(&ctx, &snapshots, &scim_cache).await?;
        }

        if snapshots.is_empty() {
            Ok(OnDelete::new(delete_by))
        } else {
            Ok(OnDelete::with_carry_forward(
                delete_by,
                CarryForward::new(TeamMemberDeleteCarry(snapshots)),
            ))
        }
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(TeamMemberDeleteCarry(snapshots)) =
            on_delete.carry_forward.take::<TeamMemberDeleteCarry>()
        {
            let deleted_id_set: HashSet<String> = deleted_ids
                .iter()
                .map(|id| id.to_string().to_ascii_lowercase())
                .collect();
            let removed: Vec<&DeletedTeamMemberSnapshot> = if deleted_id_set.is_empty() {
                snapshots.iter().collect()
            } else {
                snapshots
                    .iter()
                    .filter(|s| deleted_id_set.contains(&s.id.to_ascii_lowercase()))
                    .collect()
            };

            // Track whether ANY deleted membership for a (project, user) was accepted
            // (so revoked pending invitations do not rotate shared calendar feeds).
            let mut accepted_keys: HashSet<(String, String)> = HashSet::new();
            for item in &removed {
                if item.has_accepted_invitation {
                    accepted_keys.insert((
                        item.project_id.to_ascii_lowercase(),
                        item.user_id.to_ascii_lowercase(),
                    ));
                }
            }

            if let Some(pool) = ctx.service.primary_pool() {
                for item in &removed {
                    if let Some(team_id) = item.team_id.as_deref() {
                        crate::project_defaults::end_on_call_time_logs_for_team(
                            pool,
                            &item.project_id,
                            &item.user_id,
                            team_id,
                        )
                        .await;
                    }
                }
            }

            let mut seen: HashSet<(String, String)> = HashSet::new();
            for item in &removed {
                let key = (
                    item.project_id.to_ascii_lowercase(),
                    item.user_id.to_ascii_lowercase(),
                );
                if !seen.insert(key.clone()) {
                    continue;
                }
                if let Err(err) = self
                    .permissions
                    .refresh_permissions_in_project(&item.user_id, &item.project_id)
                    .await
                {
                    warn!(
                        project_id = %item.project_id,
                        user_id = %item.user_id,
                        error = %err,
                        "failed to refresh permissions after TeamMember deletion"
                    );
                }
                if let Some(pool) = ctx.service.primary_pool() {
                    crate::project_defaults::leave_project(
                        pool,
                        &item.user_id,
                        &item.project_id,
                        accepted_keys.contains(&key),
                    )
                    .await;
                }
            }
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}

/// Node's `TeamMemberService.onBeforeUpdate`, for a caller who is neither OneUptime itself nor a
/// master admin. A membership is left through its delete, which takes away what it gave - its
/// notification settings, its on-call places, calendar feeds and cached permissions - and a
/// write that marks it not accepted would skip all of that: refused, whether it was accepted or
/// not. And an invitation is accepted by the person invited alone, as an accepted membership is
/// created only for oneself: the inviter's permission to change memberships, and `CurrentUser`
/// on the column, which every signed-in person holds, would otherwise let anyone pull somebody
/// into the project, and into whatever its teams grant, without them ever agreeing. The rows
/// the acceptance writes are read as the caller may write them, and the update held to them.
async fn check_acceptance_change(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
    accepts: Option<bool>,
) -> Result<(), DbError> {
    if accepts == Some(false) {
        return Err(DbError::NotAuthorized(
            TEAM_MEMBER_LEAVE_THROUGH_DELETE_MESSAGE.to_string(),
        ));
    }
    if accepts != Some(true) && !update_by.data.contains_key("invitationAcceptedAt") {
        return Ok(());
    }
    let select = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("userId".to_string(), Value::Bool(true)),
    ]);
    let memberships = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    let caller = update_by.props.user_id.as_deref();
    let accepts_for_another = memberships.iter().any(|membership| {
        let invited = membership.get("userId").and_then(relation_id::read);
        !matches!(
            (caller, invited.as_deref()),
            (Some(caller), Some(invited)) if caller.eq_ignore_ascii_case(invited)
        )
    });
    if accepts_for_another {
        return Err(DbError::NotAuthorized(
            TEAM_MEMBER_ONLY_INVITEE_ACCEPTS_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// Returns true when `project_id` has an active `ProjectSCIM` row with `enablePushGroups = true`.
async fn is_scim_push_groups_enabled(
    ctx: &HookContext<'_>,
    project_id: &str,
) -> Result<bool, DbError> {
    let Some(scim_table) = find_table("ProjectSCIM") else {
        return Ok(false);
    };
    let mut q = Map::new();
    q.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    q.insert("enablePushGroups".to_string(), Value::Bool(true));
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let found = ctx
        .service
        .find_by(
            scim_table,
            q,
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(!found.rows.is_empty())
}

/// Enforces `Team.shouldHaveAtLeastOneMember` across every team touched by `snapshots`
/// (matching Node's `TeamMemberService.onBeforeDelete` and `projects::enforce_team_minimum_member_invariant`).
async fn assert_teams_keep_required_member(
    ctx: &HookContext<'_>,
    snapshots: &[DeletedTeamMemberSnapshot],
    scim_cache: &HashMap<String, bool>,
) -> Result<(), DbError> {
    let Some(team_table) = find_table("Team") else {
        return Ok(());
    };
    let mut accepted_removed_by_team: HashMap<String, (String, String, usize)> = HashMap::new();
    for snap in snapshots {
        if !snap.has_accepted_invitation {
            continue;
        }
        let Some(ref team_id) = snap.team_id else {
            continue;
        };
        let key = team_id.to_ascii_lowercase();
        let entry = accepted_removed_by_team
            .entry(key)
            .or_insert_with(|| (team_id.clone(), snap.project_id.clone(), 0));
        entry.2 += 1;
    }

    for (team_id, project_id, removed_count) in accepted_removed_by_team.into_values() {
        let mut tq = Map::new();
        tq.insert("_id".to_string(), Value::String(team_id.clone()));
        let mut tsel = Map::new();
        tsel.insert("_id".to_string(), Value::Bool(true));
        tsel.insert("shouldHaveAtLeastOneMember".to_string(), Value::Bool(true));
        let team_row = ctx
            .service
            .find_by(
                team_table,
                tq,
                Some(&tsel),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows
            .into_iter()
            .next();
        let requires_one = team_row
            .as_ref()
            .and_then(|r| r.get("shouldHaveAtLeastOneMember"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !requires_one {
            continue;
        }
        let managed_by_scim = scim_cache
            .get(&project_id.to_ascii_lowercase())
            .copied()
            .unwrap_or(false);
        if managed_by_scim {
            continue;
        }
        let mut mq = Map::new();
        mq.insert("teamId".to_string(), Value::String(team_id));
        mq.insert("hasAcceptedInvitation".to_string(), Value::Bool(true));
        let mut msel = Map::new();
        msel.insert("_id".to_string(), Value::Bool(true));
        let current_accepted = ctx
            .service
            .find_by(
                ctx.table,
                mq,
                Some(&msel),
                None,
                0,
                10_000,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows
            .len();
        if current_accepted.saturating_sub(removed_count) < 1 {
            return Err(DbError::BadData(
                TEAM_MEMBER_ONE_MEMBER_REQUIRED_MESSAGE.to_string(),
            ));
        }
    }
    Ok(())
}

/// `Team` hooks (Node's `TeamService`):
/// - Enforces SCIM Push Groups lock on create and delete for non-root callers.
/// - Refuses updates to critical built-in teams (`isTeamEditable == false`) with Node's message.
/// - Refuses deletes of built-in teams (`isTeamDeleteable == false`) with
///   [`BUILT_IN_TEAM_DELETE_MESSAGE`], and deletes custom teams' `TeamMember` rows through
///   `TeamMember` hooks before deleting the team so tokens and on-call assignments are cleaned up.
#[derive(Debug, Clone, Default)]
pub struct TeamHooks;

#[async_trait]
impl ModelHooks for TeamHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = create_by
            .data
            .get("projectId")
            .and_then(ou_db_pg::relation_id::read)
            .or_else(|| create_by.props.normalized_tenant_id())
            .ok_or_else(|| DbError::BadData("Project ID cannot be null".to_string()))?;
        create_by
            .data
            .insert("projectId".to_string(), Value::String(project_id.clone()));

        if !create_by.props.is_root && is_scim_push_groups_enabled(&ctx, &project_id).await? {
            return Err(DbError::BadData(
                SCIM_PUSH_GROUPS_CREATE_TEAM_MESSAGE.to_string(),
            ));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("name".to_string(), Value::Bool(true));
        select.insert("isTeamEditable".to_string(), Value::Bool(true));
        let teams = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        for team in &teams {
            if team.get("isTeamEditable").and_then(Value::as_bool) == Some(false) {
                let name = team
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("This");
                return Err(DbError::BadData(format!(
                    "{name} team cannot be updated because its a critical team for this project."
                )));
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("name".to_string(), Value::Bool(true));
        select.insert("isTeamDeleteable".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        let teams = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;

        if !delete_by.props.is_root {
            let mut checked_projects = HashSet::new();
            for team in &teams {
                if let Some(pid) = team.get("projectId").and_then(ou_db_pg::relation_id::read) {
                    if checked_projects.insert(pid.to_ascii_lowercase())
                        && is_scim_push_groups_enabled(&ctx, &pid).await?
                    {
                        return Err(DbError::BadData(
                            SCIM_PUSH_GROUPS_DELETE_TEAM_MESSAGE.to_string(),
                        ));
                    }
                }
            }
        }

        let mut deletable_team_ids: Vec<String> = Vec::new();
        for team in &teams {
            if team.get("isTeamDeleteable").and_then(Value::as_bool) == Some(false) {
                return Err(DbError::BadData(BUILT_IN_TEAM_DELETE_MESSAGE.to_string()));
            }
            if let Some(tid) = team.get("_id").and_then(ou_db_pg::relation_id::read) {
                deletable_team_ids.push(tid);
            }
        }

        // Delete team memberships through TeamMemberService so tokens and on-call cleanup run.
        if !deletable_team_ids.is_empty() {
            if let Some(tm_table) = find_table("TeamMember") {
                for tid in &deletable_team_ids {
                    let mut dq = Map::new();
                    dq.insert("teamId".to_string(), Value::String(tid.clone()));
                    let _ = ctx
                        .service
                        .delete_by(tm_table, DeleteBy::new(dq, InteractionProps::root()))
                        .await?;
                }
            }
        }

        Ok(OnDelete::new(delete_by))
    }
}

/// Refuses adding owners to built-in teams (`isTeamEditable == false`, matching
/// `TeamService.assertTeamCanHaveOwners`).
#[derive(Debug, Clone, Default)]
pub struct TeamOwnerBuiltInGuardHooks;

#[async_trait]
impl ModelHooks for TeamOwnerBuiltInGuardHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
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
        if let (Some(team_table), Some(tid)) = (find_table("Team"), team_id) {
            let mut tq = Map::new();
            tq.insert("_id".to_string(), Value::String(tid));
            let mut tsel = Map::new();
            tsel.insert("isTeamEditable".to_string(), Value::Bool(true));
            if let Some(team) = ctx
                .service
                .find_by(
                    team_table,
                    tq,
                    Some(&tsel),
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
                if team.get("isTeamEditable").and_then(Value::as_bool) == Some(false) {
                    return Err(DbError::BadData(BUILT_IN_TEAM_OWNERS_MESSAGE.to_string()));
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }
}

/// `TeamPermission`'s hooks: enforces `Team.isPermissionsEditable` and invalidates cached
/// project permission snapshots for members of any affected team whenever team permissions
/// are added, updated, or deleted (`TeamPermissionService`).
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

/// The ids of the labels a write sends, lower-cased.
fn labels_written(labels: Option<&Value>) -> Vec<String> {
    labels
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(relation_id::read)
        .map(|id| id.trim().to_ascii_lowercase())
        .filter(|id| !id.is_empty())
        .collect()
}

/// The labels of a stored row, as a relation read returns them.
fn stored_labels(row: &PgRow) -> Vec<String> {
    labels_written(row.get("labels"))
}

fn is_block_row(row: &PgRow) -> bool {
    row.get("isBlockPermission").and_then(Value::as_bool) == Some(true)
}

/// The team `team_id` of `project_id`, read as OneUptime: none when the id names a team of
/// another project, or none.
async fn team_of_project(
    ctx: &HookContext<'_>,
    team_id: &str,
    project_id: &str,
) -> Result<Option<PgRow>, DbError> {
    let teams = find_table("Team")
        .ok_or_else(|| DbError::Database("The Team table is not in the schema.".to_string()))?;
    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(team_id.to_string()));
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("name".to_string(), Value::Bool(true));
    select.insert("isPermissionsEditable".to_string(), Value::Bool(true));
    Ok(ctx
        .service
        .find_by(
            teams,
            query,
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?
        .rows
        .into_iter()
        .next())
}

/// The team's own rows - not its custom roles' copies - of `permission`, of one kind.
async fn own_team_rows(
    ctx: &HookContext<'_>,
    team_id: &str,
    project_id: &str,
    permission: &str,
    is_block: bool,
) -> Result<Vec<PgRow>, DbError> {
    let permissions = find_table("TeamPermission").ok_or_else(|| {
        DbError::Database("The TeamPermission table is not in the schema.".to_string())
    })?;
    let query = json!({
        "teamId": team_id, "projectId": project_id, "permission": permission,
        "isBlockPermission": is_block, "teamCustomRoleId": { "_type": "IsNull" },
    });
    let select = json!({ "_id": true, "isBlockPermission": true, "labels": { "_id": true } });
    Ok(ctx
        .service
        .find_by(
            permissions,
            query.as_object().cloned().unwrap_or_default(),
            select.as_object(),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?
        .rows)
}

/// A team's copy of a custom role's permission is the role's (Node's `assertNoRoleCopies`):
/// changed and removed through the role, or by taking the role from the team, never on its
/// own. Only OneUptime's own writes touch one.
fn assert_no_team_role_copies(rows: &[PgRow], props: &InteractionProps) -> Result<(), DbError> {
    if props.is_root {
        return Ok(());
    }
    let copy = rows.iter().find(|row| {
        row.get("teamCustomRoleId")
            .and_then(relation_id::read)
            .is_some()
            || row
                .get("customRoleId")
                .and_then(relation_id::read)
                .is_some()
    });
    match copy {
        Some(copy) => Err(DbError::BadData(
            grant_ceiling::team_role_copy_change_refused_message(
                copy.get("customRole")
                    .and_then(|role| role.get("name"))
                    .and_then(Value::as_str),
                copy.get("permission")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            ),
        )),
        None => Ok(()),
    }
}

struct TeamPermissionTeamsCarry(Vec<(String, String)>);

#[async_trait]
impl ModelHooks for TeamPermissionHooks {
    /// Node's `TeamPermissionService.onBeforeCreate`: the team, the project and the permission
    /// are given; the permission is one the team's picker offers; the team is the request's
    /// project's, its permissions can be changed, and the giver could give the row themselves
    /// (the grant ceiling); a permission once per team and kind, and labels on one kind only.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let props = create_by.props.clone();
        let team_id = relation_id::read_consistent(&create_by.data, &["teamId", "team"], "Team")?
            .ok_or_else(|| {
            DbError::BadData("Team Id is required to create permission".to_string())
        })?;
        let project_id =
            relation_id::read_consistent(&create_by.data, &["projectId", "project"], "Project")?
                .or_else(|| props.normalized_tenant_id())
                .ok_or_else(|| {
                    DbError::BadData("Project Id is required to create permission".to_string())
                })?;
        let permission = create_by
            .data
            .get("permission")
            .cloned()
            .unwrap_or(Value::Null);
        let permission_text = match &permission {
            Value::String(text) if !text.is_empty() => text.clone(),
            Value::Null | Value::Bool(false) | Value::String(_) => {
                return Err(DbError::BadData(
                    "Permission is required to create permission".to_string(),
                ))
            }
            _ => String::new(),
        };
        grant_ceiling::assert_project_is_tenant(
            &project_id,
            &props,
            grant_ceiling::TEAM_PERMISSIONS_OUTSIDE_PROJECT_MESSAGE,
        )?;
        // Refused before anything is read: whatever the team, it may not hold it.
        if !props.is_root {
            if let Some(problem) =
                grant_ceiling::tenant_permission_problem(&permission, PermissionHolder::Team)
            {
                return Err(DbError::BadData(problem));
            }
        }
        relation_id::stamp(&mut create_by.data, &["teamId", "team"], Some(&team_id));
        relation_id::stamp(
            &mut create_by.data,
            &["projectId", "project"],
            Some(&project_id),
        );

        // The team and the project together: a team id of another project attaches nothing.
        let team = team_of_project(&ctx, &team_id, &project_id)
            .await?
            .ok_or_else(|| DbError::BadData("Invalid Team ID".to_string()))?;
        if !props.is_root
            && team.get("isPermissionsEditable").and_then(Value::as_bool) == Some(false)
        {
            return Err(DbError::BadData(
                "You cannot create new permissions for this team because this team is not editable"
                    .to_string(),
            ));
        }
        let labels = labels_written(create_by.data.get("labels"));
        grant_ceiling::assert_can_grant_team_permission(
            &props,
            &permission_text,
            grant_ceiling::scope_of(create_by.data.get("scope")),
            &labels,
            None,
        )?;

        let is_block = create_by
            .data
            .get("isBlockPermission")
            .and_then(Value::as_bool)
            == Some(true);
        // Only the team's own rows count: a copy of a custom role's permission is the role's.
        if !own_team_rows(&ctx, &team_id, &project_id, &permission_text, is_block)
            .await?
            .is_empty()
        {
            return Err(DbError::BadData(
                "This permission is already assigned to this team.".to_string(),
            ));
        }
        if !labels.is_empty() {
            if let Some(other) =
                own_team_rows(&ctx, &team_id, &project_id, &permission_text, !is_block)
                    .await?
                    .first()
            {
                if !stored_labels(other).is_empty() {
                    let kind = if is_block_row(other) {
                        "block"
                    } else {
                        "allow"
                    };
                    return Err(DbError::BadData(format!(
                        "Restriction labels are already assigned to this permission in the {kind} permission list. To assign restriction labels to this permission, remove the restriction labels from the {kind} permission"
                    )));
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }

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

    /// Node's `TeamPermissionService.onBeforeUpdate`: the rows the update writes, held to them,
    /// read with their labels, scope and team; a custom role's copy is changed only through the
    /// role; each row is the request's project's and its team's permissions can be changed; what
    /// the row holds once written is one the picker offers and the giver could give - and a
    /// block's old scope too, as changing a block can restore what it took away.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let mut select = Map::new();
        for column in [
            "_id",
            "projectId",
            "teamId",
            "permission",
            "isBlockPermission",
            "scope",
            "teamCustomRoleId",
            "customRoleId",
        ] {
            select.insert(column.to_string(), Value::Bool(true));
        }
        select.insert("labels".to_string(), json!({ "_id": true }));
        select.insert("team".to_string(), json!({ "isPermissionsEditable": true }));
        select.insert("customRole".to_string(), json!({ "name": true }));
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let props = update_by.props.clone();
        assert_no_team_role_copies(&rows, &props)?;
        let data = update_by.data.clone();
        for row in &rows {
            let project_id = row
                .get("projectId")
                .and_then(relation_id::read)
                .unwrap_or_default();
            grant_ceiling::assert_project_is_tenant(
                &project_id,
                &props,
                grant_ceiling::TEAM_PERMISSIONS_OUTSIDE_PROJECT_MESSAGE,
            )?;
            if !props.is_root
                && row
                    .get("team")
                    .and_then(|team| team.get("isPermissionsEditable"))
                    .and_then(Value::as_bool)
                    != Some(true)
            {
                return Err(DbError::BadData(
                    "Permissions for this team is not updateable. You can create a new team and add permissions to that team instead.".to_string(),
                ));
            }
            // What the row holds once the change is written, whatever it changes.
            let requested = data
                .get("permission")
                .cloned()
                .unwrap_or_else(|| row.get("permission").cloned().unwrap_or(Value::Null));
            if !props.is_root {
                if let Some(problem) =
                    grant_ceiling::tenant_permission_problem(&requested, PermissionHolder::Team)
                {
                    return Err(DbError::BadData(problem));
                }
            }
            let stored_permission = row
                .get("permission")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let requested_permission = requested.as_str().unwrap_or(stored_permission);
            let requested_labels = match data.get("labels") {
                Some(Value::Null) => Vec::new(),
                Some(labels @ Value::Array(_)) => labels_written(Some(labels)),
                _ => stored_labels(row),
            };
            let requested_scope = match data.get("scope") {
                Some(scope @ Value::String(_)) => grant_ceiling::scope_of(Some(scope)),
                _ => grant_ceiling::scope_of(row.get("scope")),
            };
            // Retargeting or narrowing a block also removes its original restriction.
            if is_block_row(row) {
                grant_ceiling::assert_can_grant_team_permission(
                    &props,
                    stored_permission,
                    grant_ceiling::scope_of(row.get("scope")),
                    &stored_labels(row),
                    None,
                )?;
            }
            grant_ceiling::assert_can_grant_team_permission(
                &props,
                requested_permission,
                requested_scope,
                &requested_labels,
                None,
            )?;
        }
        if data
            .get("labels")
            .and_then(Value::as_array)
            .is_some_and(|labels| !labels.is_empty())
        {
            for row in &rows {
                let (Some(team_id), Some(project_id)) = (
                    row.get("teamId").and_then(relation_id::read),
                    row.get("projectId").and_then(relation_id::read),
                ) else {
                    continue;
                };
                let stored_permission = row
                    .get("permission")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if let Some(other) = own_team_rows(
                    &ctx,
                    &team_id,
                    &project_id,
                    stored_permission,
                    !is_block_row(row),
                )
                .await?
                .first()
                {
                    if !stored_labels(other).is_empty() {
                        let kind = if is_block_row(other) {
                            "block"
                        } else {
                            "allow"
                        };
                        return Err(DbError::BadData(format!(
                            "Restriction labels are already assigned to {stored_permission} in the {kind} permission list. To assign restriction labels to this permission, remove the restriction labels from the {kind} list."
                        )));
                    }
                }
            }
        }
        let teams: Vec<(String, String)> = rows
            .into_iter()
            .filter_map(|row| {
                let pid = row.get("projectId").and_then(relation_id::read)?;
                let tid = row.get("teamId").and_then(relation_id::read)?;
                Some((pid, tid))
            })
            .collect();
        if !teams.is_empty() {
            return Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(TeamPermissionTeamsCarry(teams)),
            ));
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

    /// Node's `TeamPermissionService.onBeforeDelete`: the rows the delete removes, held to them;
    /// a custom role's copy goes only through the role; each row is the request's project's and
    /// its team's permissions can be changed; and deleting a block is giving what it blocked.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = Map::new();
        for column in [
            "_id",
            "projectId",
            "teamId",
            "permission",
            "isBlockPermission",
            "scope",
            "teamCustomRoleId",
            "customRoleId",
        ] {
            select.insert(column.to_string(), Value::Bool(true));
        }
        select.insert("labels".to_string(), json!({ "_id": true }));
        select.insert("team".to_string(), json!({ "isPermissionsEditable": true }));
        select.insert("customRole".to_string(), json!({ "name": true }));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let props = delete_by.props.clone();
        assert_no_team_role_copies(&rows, &props)?;
        for row in &rows {
            let project_id = row
                .get("projectId")
                .and_then(relation_id::read)
                .unwrap_or_default();
            grant_ceiling::assert_project_is_tenant(
                &project_id,
                &props,
                grant_ceiling::TEAM_PERMISSIONS_OUTSIDE_PROJECT_MESSAGE,
            )?;
            if !props.is_root
                && row
                    .get("team")
                    .and_then(|team| team.get("isPermissionsEditable"))
                    .and_then(Value::as_bool)
                    != Some(true)
            {
                return Err(DbError::BadData(
                    "Permissions for this team is not deleteable. You can create a new team and add permissions to that team instead.".to_string(),
                ));
            }
            if is_block_row(row) {
                grant_ceiling::assert_can_grant_team_permission(
                    &props,
                    row.get("permission")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                    grant_ceiling::scope_of(row.get("scope")),
                    &stored_labels(row),
                    None,
                )?;
            }
        }
        let teams: Vec<(String, String)> = rows
            .into_iter()
            .filter_map(|row| {
                let pid = row.get("projectId").and_then(relation_id::read)?;
                let tid = row.get("teamId").and_then(relation_id::read)?;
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

/// Refusal when a non-root caller attempts to set `User.newUnverifiedTemporaryEmail` directly.
pub const PENDING_EMAIL_NOT_WRITABLE_MESSAGE: &str = "A new email address waits until it is confirmed, so it cannot be set directly. Change your email address to send a new address a link.";

/// Refusal when a non-root, non-master-admin caller tries to change another user's email address.
pub const OWN_EMAIL_ONLY_MESSAGE: &str = "You can only change your own email address.";

struct PendingEmailChangeCarry {
    user_id: String,
    new_email: String,
}

fn read_email_field(val: &Value) -> Option<String> {
    let raw = match val {
        Value::String(s) => Some(s.as_str()),
        Value::Object(map) => map.get("value").and_then(Value::as_str),
        _ => None,
    }?;
    let trimmed = raw.trim().to_ascii_lowercase();
    (!trimmed.is_empty()).then_some(trimmed)
}

/// Holds a signed-in user's own email change in `newUnverifiedTemporaryEmail`
/// until verified via `/api/identity/verify-email` (`UserService.ts`, #14490).
#[derive(Debug, Clone, Default)]
pub struct UserEmailChangeHooks;

#[async_trait]
impl ModelHooks for UserEmailChangeHooks {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.is_root {
            if let Some(pending) = update_by.data.get("newUnverifiedTemporaryEmail") {
                let is_empty = pending.is_null()
                    || pending.as_str().is_some_and(|s| s.trim().is_empty())
                    || pending
                        .as_object()
                        .and_then(|o| o.get("value"))
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.trim().is_empty());
                if !is_empty {
                    return Err(DbError::BadData(
                        PENDING_EMAIL_NOT_WRITABLE_MESSAGE.to_string(),
                    ));
                }
            }
        }
        if update_by.props.is_root || update_by.props.is_master_admin {
            return Ok(OnUpdate::new(update_by));
        }
        let Some(requested) = update_by.data.get("email").and_then(read_email_field) else {
            return Ok(OnUpdate::new(update_by));
        };
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("email".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let changing: Vec<(String, String)> = rows
            .into_iter()
            .filter_map(|row| {
                let id = row.get("_id").and_then(Value::as_str)?.to_string();
                let current = row
                    .get("email")
                    .and_then(read_email_field)
                    .unwrap_or_default();
                (!current.eq_ignore_ascii_case(&requested)).then_some((id, current))
            })
            .collect();
        if changing.is_empty() {
            return Ok(OnUpdate::new(update_by));
        }
        let caller_user_id = update_by.props.user_id.as_deref().unwrap_or("");
        if changing.len() != 1 || !changing[0].0.eq_ignore_ascii_case(caller_user_id) {
            return Err(DbError::BadData(OWN_EMAIL_ONLY_MESSAGE.to_string()));
        }
        let user_id = changing[0].0.clone();
        update_by.data.remove("email");
        update_by.data.insert(
            "newUnverifiedTemporaryEmail".to_string(),
            Value::String(requested.clone()),
        );
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(PendingEmailChangeCarry {
                user_id,
                new_email: requested,
            }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pending) = on_update.carry_forward.take::<PendingEmailChangeCarry>() else {
            return Ok(());
        };
        let mut root_no_hooks = InteractionProps::root();
        root_no_hooks.ignore_hooks = true;
        let mut email_q = Map::new();
        email_q.insert(
            "email".to_string(),
            Value::String(pending.new_email.clone()),
        );
        let mut email_sel = Map::new();
        email_sel.insert("_id".to_string(), Value::Bool(true));
        let found = ctx
            .service
            .find_by(
                ctx.table,
                email_q,
                Some(&email_sel),
                None,
                0,
                1,
                &root_no_hooks,
                false,
            )
            .await?;
        if let Some(holder_id) = found
            .rows
            .first()
            .and_then(|r| r.get("_id"))
            .and_then(ou_db_pg::relation_id::read)
        {
            if !holder_id.eq_ignore_ascii_case(&pending.user_id) {
                // Address belongs to another account; do not mint a verification token.
                return Ok(());
            }
        }
        if let Some(evt_table) = find_table("EmailVerificationToken") {
            let mut row = Map::new();
            row.insert("userId".to_string(), Value::String(pending.user_id));
            row.insert("email".to_string(), Value::String(pending.new_email));
            row.insert(
                "token".to_string(),
                Value::String(Uuid::new_v4().to_string()),
            );
            row.insert(
                "expires".to_string(),
                Value::String((Utc::now() + chrono::Duration::hours(24)).to_rfc3339()),
            );
            if let Err(err) = ctx
                .service
                .create(evt_table, row, &InteractionProps::root(), Vec::new())
                .await
            {
                warn!(error = %err, "failed to create EmailVerificationToken for pending email change");
            }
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

// ============================================================================
// Finding 3 ("Refuse While In Use" Delete Hooks), MonitorGroup Cleanup, and
// Probe / AIAgent Public Icon Hooks (`#14406` Findings 1 & 3, `#14421` Finding 7)
// ============================================================================

/// Exact refusal when deleting the last covering incoming request secret of a
/// project with `requireIncomingRequestSecret = true`.
pub const LAST_INCOMING_REQUEST_SECRET_MESSAGE: &str = "This is the project's last incoming request secret that covers a monitor, and the project requires one on every incoming request, so deleting it would refuse every request to its Incoming Request monitors. Create another secret first, or turn off \"Require a secret on every request\".";

/// Exact refusal when updating incoming request secrets leaves a requiring
/// project with no covering secret.
pub const LAST_COVERING_INCOMING_REQUEST_SECRET_MESSAGE: &str = "This change would leave the project with no incoming request secret that covers a monitor, and the project requires one on every incoming request, so every request to its Incoming Request monitors would be refused. Keep a secret for all monitors or for some, or turn off \"Require a secret on every request\" first.";

/// Exact refusal when a non-root caller attempts to create, update, or delete
/// a `BackupRun` directly (`BackupRunService.ts`).
pub const BACKUP_RUN_WRITE_REFUSED_MESSAGE: &str = "Backups are started, restored, cancelled and deleted from Settings > Backups in the Admin Dashboard.";

/// Exact refusal when a non-root caller attempts to delete a `DataCheck` that
/// belongs to a `DataReconciliation` (`DataCheckService.ts`).
pub const RECONCILIATION_CHECK_DELETE_REFUSAL: &str = "This check reads one side of a reconciliation, which keeps it: change or delete it from the reconciliation, under Reconciliations.";

async fn count_table_rows_matching(
    service: &ou_db_pg::PgService,
    table_name: &str,
    project_id: &str,
    fk_column: &str,
    fk_value: &str,
) -> Result<u64, DbError> {
    let Some(table) = find_table(table_name) else {
        return Ok(0);
    };
    let mut q = Map::new();
    q.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    q.insert(fk_column.to_string(), Value::String(fk_value.to_string()));
    Ok(service
        .count_by(table, q, None, &root_no_hooks(), false)
        .await?
        .count)
}

/// Refuses deleting a `NetworkSnmpCredentialProfile` while devices or sites
/// reference it (`NetworkSnmpCredentialProfileService.onBeforeDelete`).
#[derive(Debug, Default)]
struct NetworkSnmpCredentialProfileDeleteHooks;

#[async_trait]
impl ModelHooks for NetworkSnmpCredentialProfileDeleteHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("name".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let profiles = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        for profile in &profiles {
            let Some(id) = profile.get("_id").and_then(ou_db_pg::relation_id::read) else {
                continue;
            };
            let Some(project_id) = profile
                .get("projectId")
                .and_then(ou_db_pg::relation_id::read)
            else {
                continue;
            };
            let device_count = count_table_rows_matching(
                ctx.service,
                "NetworkDevice",
                &project_id,
                "snmpCredentialProfileId",
                &id,
            )
            .await?;
            let site_count = count_table_rows_matching(
                ctx.service,
                "NetworkSite",
                &project_id,
                "snmpCredentialProfileId",
                &id,
            )
            .await?;
            if device_count > 0 || site_count > 0 {
                return Err(DbError::BadData(format!(
                    "This SNMP Credential Profile is used by {device_count} devices and {site_count} sites. Remove it from them first, or point them at another profile."
                )));
            }
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// Refuses deleting a `NetworkDeviceOidTemplate` while devices or auto-import
/// rules still reference it (`NetworkDeviceOidTemplateService.onBeforeDelete`).
#[derive(Debug, Default)]
struct NetworkDeviceOidTemplateDeleteHooks;

#[async_trait]
impl ModelHooks for NetworkDeviceOidTemplateDeleteHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("name".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let templates = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        for template in &templates {
            let Some(id) = template.get("_id").and_then(ou_db_pg::relation_id::read) else {
                continue;
            };
            let Some(project_id) = template
                .get("projectId")
                .and_then(ou_db_pg::relation_id::read)
            else {
                continue;
            };
            let label = read_text_field(template, "name")
                .unwrap_or_else(|| "This OID Collection Template".to_string());
            let device_count = count_table_rows_matching(
                ctx.service,
                "NetworkDevice",
                &project_id,
                "oidTemplateId",
                &id,
            )
            .await?;
            if device_count > 0 {
                return Err(DbError::BadData(format!(
                    "{label} is still used by {device_count} network device(s). Move those devices to another template, or clear their template first."
                )));
            }
            let rule_count = count_table_rows_matching(
                ctx.service,
                "NetworkDeviceAutoImportRule",
                &project_id,
                "oidTemplateId",
                &id,
            )
            .await?;
            if rule_count > 0 {
                return Err(DbError::BadData(format!(
                    "{label} is still used by {rule_count} auto-import rule(s). Clear it from those rules before deleting it, or devices they import will collect nothing."
                )));
            }
        }
        Ok(OnDelete::new(delete_by))
    }
}

fn secret_covers_some_monitor(
    monitor_access: Option<&str>,
    monitor_count: usize,
    label_count: usize,
) -> bool {
    match monitor_access.unwrap_or("AllMonitors") {
        "AllMonitors" => true,
        "SelectedMonitors" => monitor_count > 0,
        "MonitorsWithLabels" => label_count > 0,
        _ => true,
    }
}

async fn project_requires_incoming_request_secret(
    service: &ou_db_pg::PgService,
    project_id: &str,
) -> Result<bool, DbError> {
    let Some(project_table) = find_table("Project") else {
        return Ok(false);
    };
    let mut q = Map::new();
    q.insert("_id".to_string(), Value::String(project_id.to_string()));
    let sel = Map::from_iter([(
        "requireIncomingRequestSecret".to_string(),
        Value::Bool(true),
    )]);
    let found = service
        .find_by(
            project_table,
            q,
            Some(&sel),
            None,
            0,
            1,
            &root_no_hooks(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .first()
        .and_then(|r| r.get("requireIncomingRequestSecret"))
        .and_then(Value::as_bool)
        .unwrap_or(false))
}

async fn count_covering_secrets_excluding(
    service: &ou_db_pg::PgService,
    project_id: &str,
    excluded_ids: &HashSet<String>,
) -> Result<usize, DbError> {
    let Some(secret_table) = find_table("IncomingRequestSecret") else {
        return Ok(0);
    };
    let mut q = Map::new();
    q.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let sel = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("monitorAccess".to_string(), Value::Bool(true)),
        ("monitors".to_string(), json!({ "_id": true })),
        ("labels".to_string(), json!({ "_id": true })),
    ]);
    let found = service
        .find_by(
            secret_table,
            q,
            Some(&sel),
            None,
            0,
            10_000,
            &root_no_hooks(),
            false,
        )
        .await?;
    let mut covering = 0usize;
    for row in &found.rows {
        let Some(id) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
            continue;
        };
        if excluded_ids.contains(&id.to_ascii_lowercase()) {
            continue;
        }
        let access = row.get("monitorAccess").and_then(Value::as_str);
        let mon_cnt = row
            .get("monitors")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let lbl_cnt = row
            .get("labels")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        if secret_covers_some_monitor(access, mon_cnt, lbl_cnt) {
            covering += 1;
        }
    }
    Ok(covering)
}

/// Refuses deleting or narrowing `IncomingRequestSecret` rows when doing so
/// leaves a project with `requireIncomingRequestSecret = true` with zero
/// covering secrets (`IncomingRequestSecretService`).
#[derive(Debug, Default)]
struct IncomingRequestSecretGuardHooks;

#[async_trait]
impl ModelHooks for IncomingRequestSecretGuardHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let secrets = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        let mut by_project: HashMap<String, HashSet<String>> = HashMap::new();
        for row in &secrets {
            if let (Some(id), Some(pid)) = (
                row.get("_id").and_then(ou_db_pg::relation_id::read),
                row.get("projectId").and_then(ou_db_pg::relation_id::read),
            ) {
                by_project
                    .entry(pid)
                    .or_default()
                    .insert(id.to_ascii_lowercase());
            }
        }
        for (project_id, deleted_ids) in &by_project {
            if !project_requires_incoming_request_secret(ctx.service, project_id).await? {
                continue;
            }
            if count_covering_secrets_excluding(ctx.service, project_id, deleted_ids).await? == 0 {
                return Err(DbError::BadData(
                    LAST_INCOMING_REQUEST_SECRET_MESSAGE.to_string(),
                ));
            }
        }
        Ok(OnDelete::new(delete_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_coverage = update_by.data.contains_key("monitorAccess")
            || update_by.data.contains_key("monitors")
            || update_by.data.contains_key("labels");
        if !touches_coverage {
            return Ok(OnUpdate::new(update_by));
        }
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
            ("monitorAccess".to_string(), Value::Bool(true)),
            ("monitors".to_string(), json!({ "_id": true })),
            ("labels".to_string(), json!({ "_id": true })),
        ]);
        let secrets = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &sel)
            .await?;
        let mut by_project: HashMap<String, Vec<&PgRow>> = HashMap::new();
        for row in &secrets {
            if let Some(pid) = row.get("projectId").and_then(ou_db_pg::relation_id::read) {
                by_project.entry(pid).or_default().push(row);
            }
        }
        for (project_id, proj_secrets) in by_project {
            if !project_requires_incoming_request_secret(ctx.service, &project_id).await? {
                continue;
            }
            let mut updated_ids: HashSet<String> = HashSet::new();
            let mut updated_covering = 0usize;
            for row in proj_secrets {
                let Some(id) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
                    continue;
                };
                updated_ids.insert(id.to_ascii_lowercase());
                let next_access = update_by
                    .data
                    .get("monitorAccess")
                    .and_then(Value::as_str)
                    .or_else(|| row.get("monitorAccess").and_then(Value::as_str));
                let next_monitors = update_by
                    .data
                    .get("monitors")
                    .or_else(|| row.get("monitors"))
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                let next_labels = update_by
                    .data
                    .get("labels")
                    .or_else(|| row.get("labels"))
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                if secret_covers_some_monitor(next_access, next_monitors, next_labels) {
                    updated_covering += 1;
                }
            }
            if updated_covering == 0
                && count_covering_secrets_excluding(ctx.service, &project_id, &updated_ids).await?
                    == 0
            {
                return Err(DbError::BadData(
                    LAST_COVERING_INCOMING_REQUEST_SECRET_MESSAGE.to_string(),
                ));
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Refuses deleting a `NetworkSiteType` while child types or network sites use
/// it (`NetworkSiteTypeService.onBeforeDelete`).
#[derive(Debug, Default)]
struct NetworkSiteTypeDeleteHooks;

#[async_trait]
impl ModelHooks for NetworkSiteTypeDeleteHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let types = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        let deleting_ids: HashSet<String> = types
            .iter()
            .filter_map(|r| r.get("_id").and_then(ou_db_pg::relation_id::read))
            .map(|id| id.to_ascii_lowercase())
            .collect();
        if deleting_ids.is_empty() {
            return Ok(OnDelete::new(delete_by));
        }

        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnDelete::new(delete_by));
        };
        let deleting_uuids: Vec<Uuid> = deleting_ids
            .iter()
            .filter_map(|s| Uuid::parse_str(s).ok())
            .collect();

        let surviving_children: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "NetworkSiteType"
               WHERE "parentNetworkSiteTypeId" = ANY($1::uuid[])
                 AND NOT ("_id" = ANY($1::uuid[]))"#,
        )
        .bind(&deleting_uuids)
        .fetch_one(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        if surviving_children > 0 {
            return Err(DbError::BadData(
                "A Network Site Type cannot be deleted while child types use it as their parent."
                    .to_string(),
            ));
        }

        let used_by_sites: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "NetworkSite"
               WHERE "networkSiteTypeId" = ANY($1::uuid[])"#,
        )
        .bind(&deleting_uuids)
        .fetch_one(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        if used_by_sites > 0 {
            return Err(DbError::BadData(
                "A Network Site Type cannot be deleted while Network Sites use it.".to_string(),
            ));
        }

        Ok(OnDelete::new(delete_by))
    }
}

/// Refuses deleting a `NetworkSite` that still has surviving child sites
/// (`NetworkSiteService.onBeforeDelete`).
#[derive(Debug, Default)]
struct NetworkSiteDeleteHooks;

#[async_trait]
impl ModelHooks for NetworkSiteDeleteHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let sites = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        let deleting_uuids: Vec<Uuid> = sites
            .iter()
            .filter_map(|r| r.get("_id").and_then(ou_db_pg::relation_id::read))
            .filter_map(|id| Uuid::parse_str(&id).ok())
            .collect();
        if deleting_uuids.is_empty() {
            return Ok(OnDelete::new(delete_by));
        }
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnDelete::new(delete_by));
        };
        let surviving_children: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "NetworkSite"
               WHERE "parentSiteId" = ANY($1::uuid[])
                 AND NOT ("_id" = ANY($1::uuid[]))"#,
        )
        .bind(&deleting_uuids)
        .fetch_one(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        if surviving_children > 0 {
            return Err(DbError::BadData(
                "A network site with child sites cannot be deleted. Move or delete its child sites first."
                    .to_string(),
            ));
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// Refuses non-root deletion of a primary `DatabaseServerEndpoint`
/// (`DatabaseServerEndpointService.onBeforeDelete`).
#[derive(Debug, Default)]
struct DatabaseServerEndpointDeleteHooks;

#[async_trait]
impl ModelHooks for DatabaseServerEndpointDeleteHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if delete_by.props.is_root {
            return Ok(OnDelete::new(delete_by));
        }
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("endpoint".to_string(), Value::Bool(true)),
            ("isPrimary".to_string(), Value::Bool(true)),
        ]);
        let matched = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        if let Some(primary) = matched
            .iter()
            .find(|r| r.get("isPrimary").and_then(Value::as_bool) == Some(true))
        {
            let ep = read_text_field(primary, "endpoint")
                .unwrap_or_else(|| "The primary endpoint".to_string());
            return Err(DbError::BadData(format!(
                "{ep} is the primary endpoint of this database and cannot be removed. Add another endpoint as an alias instead, or delete the database."
            )));
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// `CloudConnectionService.refuseWhileEnforcingBlocklist`: a connection that enforces the project's
/// blocklist in a cloud WAF keeps its WAF blocklist setting and stays until each WAF is removed under
/// Cloud WAFs on the Blocklist page, which takes OneUptime's rule out of it; what a person tried
/// (`doing`, "delete this connection") is refused while one does, in Node's words. `provider`, the
/// connection's cloud, says what its WAFs are called: an AWS WAF web ACL when it names none.
pub(crate) async fn refuse_while_enforcing_blocklist(
    service: &ou_db_pg::PgService,
    project_id: &str,
    connection_id: &str,
    provider: Option<&str>,
    doing: &str,
) -> Result<(), DbError> {
    let count = count_table_rows_matching(
        service,
        "SecurityBlockCloudWaf",
        project_id,
        "cloudConnectionId",
        connection_id,
    )
    .await?;
    if count == 0 {
        return Ok(());
    }
    let (one, many, rule) = match provider {
        Some("azure") => ("a WAF policy", "WAF policies", "its rules"),
        Some("gcp") => ("a security policy", "security policies", "its rules"),
        _ => ("a web ACL", "web ACLs", "its rule"),
    };
    Err(DbError::BadData(if count > 1 {
        format!(
            "This connection enforces your blocklist in {count} {many}. Remove them under Cloud WAFs on the Blocklist page first, so OneUptime takes {rule} out of each, then {doing}."
        )
    } else if matches!(provider, Some("azure" | "gcp")) {
        format!(
            "This connection enforces your blocklist in {one}. Remove it under Cloud WAFs on the Blocklist page first, so OneUptime takes {rule} out of it, then {doing}."
        )
    } else {
        format!(
            "This connection enforces your blocklist in a web ACL. Remove the web ACL under Cloud WAFs on the Blocklist page first, so OneUptime takes its rule out of it, then {doing}."
        )
    }))
}

/// Refuses deleting a `CloudConnection` while it enforces the project's
/// blocklist in any `SecurityBlockCloudWaf` (`CloudConnectionService.onBeforeDelete`).
#[derive(Debug, Default)]
struct CloudConnectionDeleteHooks;

#[async_trait]
impl ModelHooks for CloudConnectionDeleteHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
            ("provider".to_string(), Value::Bool(true)),
        ]);
        let connections = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        for conn in &connections {
            let Some(id) = conn.get("_id").and_then(ou_db_pg::relation_id::read) else {
                continue;
            };
            let Some(project_id) = conn.get("projectId").and_then(ou_db_pg::relation_id::read)
            else {
                continue;
            };
            refuse_while_enforcing_blocklist(
                ctx.service,
                &project_id,
                &id,
                conn.get("provider").and_then(Value::as_str),
                "delete this connection",
            )
            .await?;
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// Refuses non-root creates, updates, and deletes on `BackupRun`
/// (`BackupRunService.assertWrittenByOneUptime`).
#[derive(Debug, Default)]
struct BackupRunWriteHooks;

#[async_trait]
impl ModelHooks for BackupRunWriteHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.is_root {
            return Err(DbError::BadData(
                BACKUP_RUN_WRITE_REFUSED_MESSAGE.to_string(),
            ));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.is_root {
            return Err(DbError::BadData(
                BACKUP_RUN_WRITE_REFUSED_MESSAGE.to_string(),
            ));
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if !delete_by.props.is_root {
            return Err(DbError::BadData(
                BACKUP_RUN_WRITE_REFUSED_MESSAGE.to_string(),
            ));
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// Refuses non-root deletion of a `DataCheck` belonging to a reconciliation
/// (`DataCheckService.onBeforeDelete`).
#[derive(Debug, Default)]
struct DataCheckDeleteHooks;

#[async_trait]
impl ModelHooks for DataCheckDeleteHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if delete_by.props.is_root {
            return Ok(OnDelete::new(delete_by));
        }
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("dataReconciliationId".to_string(), Value::Bool(true)),
        ]);
        let checks = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        if checks.iter().any(|r| {
            r.get("dataReconciliationId")
                .and_then(ou_db_pg::relation_id::read)
                .is_some()
        }) {
            return Err(DbError::BadData(
                RECONCILIATION_CHECK_DELETE_REFUSAL.to_string(),
            ));
        }
        Ok(OnDelete::new(delete_by))
    }
}

struct DeletedReconciliationSnapshot {
    id: String,
    project_id: Option<String>,
    source_check_id: Option<String>,
    target_check_id: Option<String>,
    monitor_id: Option<String>,
}

struct DeletedReconciliationsCarry(Vec<DeletedReconciliationSnapshot>);

/// Cleans up a deleted `DataReconciliation`'s owned checks and monitor
/// (`DataReconciliationService.onBeforeDelete` / `onDeleteSuccess`).
#[derive(Debug, Default)]
struct DataReconciliationDeleteHooks;

#[async_trait]
impl ModelHooks for DataReconciliationDeleteHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
            ("sourceDataCheckId".to_string(), Value::Bool(true)),
            ("targetDataCheckId".to_string(), Value::Bool(true)),
            ("monitorId".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        let snapshots: Vec<DeletedReconciliationSnapshot> = rows
            .into_iter()
            .filter_map(|row| {
                Some(DeletedReconciliationSnapshot {
                    id: row.get("_id").and_then(ou_db_pg::relation_id::read)?,
                    project_id: row.get("projectId").and_then(ou_db_pg::relation_id::read),
                    source_check_id: row
                        .get("sourceDataCheckId")
                        .and_then(ou_db_pg::relation_id::read),
                    target_check_id: row
                        .get("targetDataCheckId")
                        .and_then(ou_db_pg::relation_id::read),
                    monitor_id: row.get("monitorId").and_then(ou_db_pg::relation_id::read),
                })
            })
            .collect();
        if snapshots.is_empty() {
            Ok(OnDelete::new(delete_by))
        } else {
            Ok(OnDelete::with_carry_forward(
                delete_by,
                CarryForward::new(DeletedReconciliationsCarry(snapshots)),
            ))
        }
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(DeletedReconciliationsCarry(snapshots)) = on_delete
            .carry_forward
            .take::<DeletedReconciliationsCarry>()
        else {
            return Ok(());
        };
        let deleted_set: HashSet<String> = deleted_ids
            .iter()
            .map(|u| u.to_string().to_ascii_lowercase())
            .collect();
        for rec in snapshots {
            if !deleted_set.is_empty() && !deleted_set.contains(&rec.id.to_ascii_lowercase()) {
                continue;
            }
            let Some(project_id) = rec.project_id else {
                continue;
            };
            if let Some(check_table) = find_table("DataCheck") {
                for check_id in [rec.source_check_id, rec.target_check_id]
                    .into_iter()
                    .flatten()
                {
                    let mut q = Map::new();
                    q.insert("_id".to_string(), Value::String(check_id));
                    q.insert("projectId".to_string(), Value::String(project_id.clone()));
                    let mut del = DeleteBy::new(q, InteractionProps::root());
                    del.limit = 1;
                    let _ = ctx.service.delete_by(check_table, del).await;
                }
            }
            if let (Some(mon_id), Some(mon_table)) = (rec.monitor_id, find_table("Monitor")) {
                let mut q = Map::new();
                q.insert("_id".to_string(), Value::String(mon_id));
                q.insert("projectId".to_string(), Value::String(project_id));
                let mut del = DeleteBy::new(q, InteractionProps::root());
                del.limit = 1;
                let _ = ctx.service.delete_by(mon_table, del).await;
            }
        }
        Ok(())
    }
}

/// Cleans up `StatusPageResource` rows referencing a deleted `MonitorGroup`
/// (`#14406` Finding 1, `MonitorGroupService.onBeforeDelete`).
#[derive(Debug, Default)]
struct MonitorGroupDeleteHooks;

#[async_trait]
impl ModelHooks for MonitorGroupDeleteHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let sel = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let groups = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        if let Some(spr_table) = find_table("StatusPageResource") {
            for group in &groups {
                let Some(group_id) = group.get("_id").and_then(ou_db_pg::relation_id::read) else {
                    continue;
                };
                let mut q = Map::new();
                q.insert("monitorGroupId".to_string(), Value::String(group_id));
                let mut del = DeleteBy::new(q, InteractionProps::root());
                del.limit = 10_000;
                ctx.service.delete_by(spr_table, del).await?;
            }
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// Marks `iconFileId` public (`File.isPublic = true`) whenever a `Probe` or
/// `AIAgent` is created or updated with an icon (`#14421` Finding 7,
/// `FileService.makeStoredIconsPublic`).
#[derive(Debug, Clone, Copy)]
struct PublicIconHooks {
    table_name: &'static str,
}

async fn mark_icon_files_public(
    service: &ou_db_pg::PgService,
    table_name: &str,
    record_ids: &[Uuid],
) {
    let Some(pool) = service.primary_pool() else {
        return;
    };
    if record_ids.is_empty() {
        return;
    }
    let sql = format!(
        r#"UPDATE "File"
           SET "isPublic" = true, "updatedAt" = now()
           WHERE "_id" IN (
               SELECT "iconFileId" FROM "{table_name}"
               WHERE "_id" = ANY($1::uuid[])
                 AND "iconFileId" IS NOT NULL
                 AND "deletedAt" IS NULL
           )
             AND "isPublic" IS DISTINCT FROM true
             AND "deletedAt" IS NULL"#
    );
    if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(record_ids)
        .execute(pool)
        .await
    {
        warn!(
            table = %table_name,
            error = %err,
            "failed to mark stored icon files public (best-effort)"
        );
    }
}

#[async_trait]
impl ModelHooks for PublicIconHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created_item: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(id) = created_item
            .get("_id")
            .and_then(ou_db_pg::relation_id::read)
            .and_then(|s| Uuid::parse_str(&s).ok())
        {
            mark_icon_files_public(ctx.service, self.table_name, &[id]).await;
        }
        Ok(created_item)
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let touches_icon = on_update.update_by.data.contains_key("iconFileId")
            || on_update.update_by.data.contains_key("iconFile");
        if touches_icon && !updated_ids.is_empty() {
            mark_icon_files_public(ctx.service, self.table_name, updated_ids).await;
        }
        Ok(())
    }
}
