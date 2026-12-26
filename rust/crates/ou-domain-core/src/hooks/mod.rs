//! The hooks of the models this crate's routes serve: what Node's
//! `FileService`, `ProjectService` and `TableViewService` override when they
//! read, and what `FileService` and `TableViewService` refuse when they
//! write, run by `PgService` where Node's `DatabaseService` runs them, so a
//! read or write through the CRUD API answers what it answers in Node.
//!
//! [`register_model_hooks`] registers them; the server calls it, as it calls
//! each crate's, into the one `PgHookRegistry` it hands every `PgService`.

mod cloud_streams;
mod delete_guards;
mod invitation_emails;
mod invited_name;
mod invited_phone;
mod monitor_probe_ties;
mod monitors_of_devices;
mod notification_rule_emails;
mod project_hooks;
mod site_type_hierarchy;
pub mod snmp_oid_validation;
mod team_and_user_hooks;
mod team_member_hooks;
mod views_timelines;

pub(crate) use cloud_streams::read_cloud_streams_again;
pub use delete_guards::*;
pub use invitation_emails::SEND_INVITATION_EMAIL_KEY;
pub use monitor_probe_ties::*;
pub use monitors_of_devices::*;
pub use notification_rule_emails::*;
pub use project_hooks::*;
pub use team_and_user_hooks::*;
pub use team_member_hooks::*;
pub use views_timelines::*;

pub(super) use crate::account_emails::AccountEmailHooks;
pub(super) use crate::billing_projects::{
    BalanceRechargesRelay, DIRECT_PLAN_UPDATE_REFUSED_MESSAGE,
};
pub(super) use crate::monitors_parity::validate_monitor_steps_sync_fields;
pub(super) use crate::monitors_probes::{
    MONITOR_STATUS_OLDEST_WITHIN_90_DAYS_DELETE_MESSAGE, MONITOR_STATUS_ONLY_EVENT_DELETE_MESSAGE,
};
pub(super) use crate::project_defaults::{end_on_call_time_logs_for_team, leave_project};
pub(super) use crate::saas_analytics::{
    register_product_analytics_hooks, AttributionRow, SaasAnalytics, SubscriptionStartedInput,
};
pub(super) use async_trait::async_trait;
pub(super) use chrono::{DateTime, Utc};
pub(super) use ou_auth::default_notification_settings::seed_default_notification_settings_via_service;
pub(super) use ou_auth::message_limits::{InvitationPermit, MessageLimits};
pub(super) use ou_auth::passkeys::ChallengeStore;
pub(super) use ou_auth::AuthError;
pub(super) use ou_billing::{
    BillingError, BillingProvider, BillingService, BillingSettings, MeteredPlanPrice,
    MeteredPlanReportOptions, NewCustomer, ProductType, ServerMeteredPlan, SubscribeToPlan,
    SubscriptionPlans, Trial,
};
pub(super) use ou_cache::{CacheBackend, LocalCacheBackend};
pub(super) use ou_config::EnvSource;
pub(super) use ou_db_pg::enterprise_features::EnterpriseFeatures;
pub(super) use ou_db_pg::grant_ceiling::{self, PermissionHolder};
pub(super) use ou_db_pg::metadata::find_table;
pub(super) use ou_db_pg::relation_id;
pub(super) use ou_db_pg::rows_kept::KEPT_STATUS_HISTORY_DAYS;
pub(super) use ou_db_pg::{
    AccessChange, AccessChangeAnnouncer, AccessChangeRelay, CarryForward, CreateBy, DbError,
    DeleteBy, FailedStatement, FindBy, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnFind, OnUpdate, PermissionRefreshRelay, PermissionRefresher,
    PgHookRegistry, PgRow, PgService, PgServiceConfig, PlanType, ScopePredicate, SqlxPgExecutor,
    UpdateBy,
};
pub(super) use ou_model_hooks::ScheduleRosterRefresherRelay;
pub(super) use ou_notifications::email_log::EmailAbout;
pub(super) use ou_notifications::email_service::{
    EmailSendOptions, MailService, ProviderMailTransports,
};
pub(super) use ou_notifications::email_settings::{
    read_server_email_environment, SERVER_EMAIL_ENVIRONMENT_VARIABLES,
};
pub(super) use ou_notifications::email_store::PgEmailStore;
pub(super) use ou_notifications::email_templates::EmailRenderSettings;
pub(super) use ou_notifications::operator_slack::{
    OperatorSlackWebhooks, ProjectCreatedNotice, ProjectDeletedNotice,
};
pub(super) use ou_notifications::project_messaging::{channels_switched, PaidMessagingChannel};
pub(super) use ou_notifications::sms_or_call_auto_recharge::AutoRechargeChange;
pub(super) use ou_notifications::smtp_egress::EgressPolicy;
pub(super) use ou_security::malware_scan::MalwareScanner;
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::PgPool;
pub(super) use std::collections::hash_map::Entry;
pub(super) use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
pub(super) use std::sync::{Arc, OnceLock};
pub(super) use tracing::warn;
pub(super) use uuid::Uuid;

/// The ID that names no record (Node's `ObjectID.getZeroObjectID()`).
pub(super) const ZERO_ID: &str = "00000000-0000-0000-0000-000000000000";

/// The facet of a view shared with its project (`TABLE_VIEW_SHARED_KEY`).
pub(super) const SHARED_WITH_PROJECT: &str = "_isSharedWithProject";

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
/// (`Errors.TeamMemberService.ALREADY_INVITED`). An import knows a member of the team by it, and
/// the Terraform provider by its words "already been invited".
pub const TEAM_MEMBER_ALREADY_INVITED_MESSAGE: &str =
    "This person has already been invited to this team, or is a member of it. If they have not joined yet, use Resend Invitation on their row to send their invitation email again.";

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

/// Refusal when inviting/creating team members while SCIM Push Groups manages the project
/// (`TeamMemberService.SCIM_PUSH_GROUPS_INVITE_MESSAGE`).
pub const SCIM_PUSH_GROUPS_INVITE_MESSAGE: &str =
    "Cannot invite team members while SCIM Push Groups is enabled for this project. Disable Push Groups to manage members from OneUptime.";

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
    /// Recharges a balance that is low as Auto Recharge of it is turned on.
    pub balance_recharges: BalanceRechargesRelay,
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
            .field("balance_recharges", &self.balance_recharges)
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

/// Follows up the public notes waiting for approval once who belongs to a project's teams changes
/// (`PublicNoteApproverChanges.afterTeamMembersChanged`): a step that names a team asks its
/// members as they are now. The notes are ou-domain-incidents' to follow up, a crate above this
/// one, so the app hands the hooks here what does ([`PublicNoteApproverReconcilerRelay`]).
#[async_trait]
pub trait PublicNoteApproverReconciler: Send + Sync {
    /// Accepted memberships of teams in `project_ids` were made, changed or removed. The follow-up
    /// runs in the background: the write that changed them neither waits for it nor fails with it.
    async fn after_team_members_changed(&self, project_ids: &[Uuid]);
}

/// Where the app puts its [`PublicNoteApproverReconciler`]: the hooks that use it are registered
/// before it is built. Every clone shares the one fill, and until then nothing is followed up.
#[derive(Clone, Default)]
pub struct PublicNoteApproverReconcilerRelay(Arc<OnceLock<Arc<dyn PublicNoteApproverReconciler>>>);

impl std::fmt::Debug for PublicNoteApproverReconcilerRelay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PublicNoteApproverReconcilerRelay")
            .field("filled", &self.0.get().is_some())
            .finish()
    }
}

impl PublicNoteApproverReconcilerRelay {
    /// Puts `reconciler` here; `false` when one was put here before, which stays.
    pub fn fill(&self, reconciler: Arc<dyn PublicNoteApproverReconciler>) -> bool {
        self.0.set(reconciler).is_ok()
    }

    async fn after_team_members_changed(&self, project_ids: &[Uuid]) {
        if let (false, Some(reconciler)) = (project_ids.is_empty(), self.0.get()) {
            reconciler.after_team_members_changed(project_ids).await;
        }
    }
}

/// What the hooks of this crate work with beside the service each write runs through
/// ([`register_model_hooks_with_deps`]). A server without some part (a test's) leaves it at its
/// default.
#[derive(Debug, Clone, Default)]
pub struct CoreHookDeps {
    /// Builds people's permissions again once a team, or who belongs to it, changes.
    pub permissions: PermissionRefreshRelay,
    /// Tells every server of a project whose sign-in rules or block changed.
    pub access_changes: AccessChangeRelay,
    pub billing: ProjectBillingConfig,
    /// How many invitations a project, and this server, may email.
    pub message_limits: Option<Arc<MessageLimits>>,
    /// Whom each project emailed an invitation within the hour
    /// ([`TeamMemberHooks::with_invitation_windows`]).
    pub invitation_windows: Option<Arc<dyn ChallengeStore>>,
    /// The server's edition, and which Enterprise features work now: SCIM Push Groups holds the
    /// members of a project's teams only while SCIM works, and a new project's audit log is
    /// watched for security events only where the edition records one. A server that does not say
    /// holds the members wherever that is set up, and starts as the Community Edition does.
    pub enterprise_features: Option<Arc<dyn EnterpriseFeatures>>,
    /// Works out who is on call in the schedules somebody who left a project was in, and tells
    /// them: the one [`ou_model_hooks::ModelHookDeps`] holds.
    pub schedule_roster_refresher: ScheduleRosterRefresherRelay,
    /// Follows up the public notes waiting for approval once who belongs to a team changes.
    pub public_note_approver_reconciler: PublicNoteApproverReconcilerRelay,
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
    register_model_hooks_with_deps(
        registry,
        CoreHookDeps {
            permissions,
            access_changes,
            billing,
            message_limits,
            ..CoreHookDeps::default()
        },
    )
}

/// Registers every `ou-domain-core` model hook with full [`CoreHookDeps`].
pub fn register_model_hooks_with_deps(
    registry: &mut PgHookRegistry,
    deps: CoreHookDeps,
) -> Result<(), HookRegistryError> {
    let analytics_pool = deps.billing.pool.clone();
    let saas_analytics = Arc::clone(&deps.billing.saas_analytics);
    let operator_slack = deps.billing.operator_slack.clone();
    let cache = deps.billing.cache.clone();
    registry.register("File", Arc::new(FileHooks::from_process_env()))?;
    registry.register(
        "Project",
        Arc::new(
            ProjectHooks::with_billing_config(deps.billing)
                .with_permissions(deps.permissions.clone())
                .with_access_changes(deps.access_changes)
                .with_enterprise_features(deps.enterprise_features.clone()),
        ),
    )?;
    registry.register("TableView", Arc::new(TableViewHooks))?;
    registry.register(
        "MonitorStatusTimeline",
        Arc::new(MonitorStatusTimelineHooks),
    )?;
    registry.register_additional("MonitorTemplate", Arc::new(MonitorTemplateHooks))?;
    registry.register_additional("UserPush", Arc::new(crate::users::PushDeviceHooks))?;
    registry.register_additional(
        "User",
        Arc::new(AccountEmailHooks::default().with_operator_slack(operator_slack)),
    )?;
    registry.register_additional(
        "UserNotificationRule",
        Arc::new(UserNotificationRuleAdminEmailHooks::default()),
    )?;
    registry.register_additional("MonitorProbe", Arc::new(MonitorProbeTieFollowUpHooks))?;
    registry.register_additional("Monitor", Arc::new(NewMonitorTieHooks))?;
    registry.register_additional("Monitor", Arc::new(MonitorsOfDevicesHooks))?;
    let mut team_member_hooks = TeamMemberHooks::default()
        .with_permissions(deps.permissions.clone())
        .with_schedule_roster_refresher(deps.schedule_roster_refresher)
        .with_public_note_approver_reconciler(deps.public_note_approver_reconciler);
    if let Some(limits) = deps.message_limits {
        team_member_hooks = team_member_hooks.with_message_limits(limits);
    }
    if let Some(windows) = deps.invitation_windows {
        team_member_hooks = team_member_hooks.with_invitation_windows(windows);
    }
    if let Some(features) = deps.enterprise_features {
        team_member_hooks = team_member_hooks.with_enterprise_features(features);
    }
    registry.register("TeamMember", Arc::new(team_member_hooks))?;
    registry.register(
        "TeamPermission",
        Arc::new(TeamPermissionHooks::new(deps.permissions)),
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
    register_delete_and_media_hooks_with_cache(registry, cache)?;
    register_product_analytics_hooks(registry, analytics_pool, saas_analytics)?;
    Ok(())
}

/// Registers table-driven "refuse while in use" delete hooks (`#14406` Finding 3),
/// `MonitorGroup` status-page resource cleanup (`#14406` Finding 1), and
/// `Probe`/`AIAgent` public icon hooks (`#14421` Finding 7) via `register_additional`.
pub fn register_delete_and_media_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    register_delete_and_media_hooks_with_cache(registry, None)
}

fn register_delete_and_media_hooks_with_cache(
    registry: &mut PgHookRegistry,
    cache: Option<Arc<dyn CacheBackend>>,
) -> Result<(), HookRegistryError> {
    registry.register_additional(
        "NetworkSnmpCredentialProfile",
        Arc::new(NetworkSnmpCredentialProfileDeleteHooks::new(cache.clone())),
    )?;
    registry.register_additional(
        "NetworkDeviceOidTemplate",
        Arc::new(NetworkDeviceOidTemplateDeleteHooks),
    )?;
    registry.register_additional(
        "IncomingRequestSecret",
        Arc::new(IncomingRequestSecretGuardHooks::new(cache.clone())),
    )?;
    registry.register_additional(
        "CloudConnection",
        Arc::new(cloud_streams::CloudStreamHooks::new(cache.clone())),
    )?;
    registry.register_additional(
        "NetworkDeviceDiscoveryScan",
        Arc::new(crate::network_parity::NetworkDiscoveryScanWakeProbeHooks::new(cache)),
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
    pub(super) scanner: MalwareScanner,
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
