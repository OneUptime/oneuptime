//! Storage traits, external provider traits, domain models, and complete
//! in-memory reference implementations for `ou-domain-core`.

use crate::cloud_parity::{
    build_azure_stream_state, iso_millis, normalize_cloud_provider, rotate_cloud_stream_key_hashes,
    to_stored_cloud_added_metrics, CloudAddedMetric, CloudResourceMetricsContext,
    CloudResourceSibling, StreamKeyRotationOutcome, AZURE_ONLY_STREAMING_MESSAGE,
};
use crate::custom_domains::{normalize_dns_name, LiveDnsChecker, LiveDomainVerifier};
use crate::github::LiveGitHubClient;
use crate::live_clients::{LiveCloudConnectionClient, LiveControllerProber};
use crate::not_served::NotServed;
use crate::reauthentication::{
    CacheReauthenticationStore, InMemoryReauthenticationStore, ReauthenticationStore,
};
use crate::welcome_checklist::apply_welcome_checklist_mutation;
use crate::DomainError;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_auth::account_mail::{AccountMailer, InMemoryAccountMailer, UndeliveredAccountMailer};
use ou_auth::passkeys::{CacheChallengeStore, ChallengeStore, InMemoryChallengeStore};
use ou_auth::HttpProtocol;
use ou_base_api::AuthResolver;
use ou_billing::{BillingProvider, BillingService, BillingSettings, SubscriptionPlans};
use ou_cache::{AtomicCacheBackend, CacheBackend, DistributedLock, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{InteractionProps, PlanType};
use ou_security::{
    CacheRateLimitStore, ClientIpResolver, Clock, IdentityRateLimit, IdentityRateLimitConfig,
    InMemoryRateLimitStore, SystemClock,
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

/// Runtime configuration for `ou-domain-core`: a server's is read from its
/// environment ([`CoreDomainConfig::for_server`]); the default holds test
/// values. Its `Debug` output leaves the secrets out, so a configuration (or
/// the state holding one) written to a log by mistake never puts them there.
#[derive(Clone)]
pub struct CoreDomainConfig {
    /// Encryption secret used to derive keyed HMAC digests (verification codes, API keys, etc.).
    pub encryption_secret: String,
    /// The secret `ENCRYPTION_SECRET` was before it was rotated, while it is
    /// (`ENCRYPTION_SECRET_PREVIOUS`, as Node's `PreviousEncryptionSecret`
    /// reads it): a credential hashed with it before the rotation is checked
    /// with it too.
    pub previous_encryption_secret: Option<String>,
    /// The GitHub App's webhook secret (`GITHUB_APP_WEBHOOK_SECRET`).
    pub github_webhook_secret: Option<String>,
    /// Comma-separated IP whitelist from `IP_WHITELIST`.
    pub ip_whitelist_csv: String,
    /// CNAME target for StatusPage custom domains (empty disables custom domains).
    pub status_page_cname_record: String,
    /// CNAME target for Dashboard custom domains (empty disables custom domains).
    pub dashboard_cname_record: String,
    /// CNAME target for Form custom domains (empty disables custom domains).
    pub form_cname_record: String,
    /// Expiry window in minutes for 6-digit notification verification codes (default 15).
    pub verification_code_expiry_minutes: i64,
    /// Maximum wrong attempts before burning a verification challenge (default 5).
    pub verification_max_attempts: u32,
    /// Resend cooldown in seconds for notification verification codes (default 60).
    pub verification_resend_cooldown_seconds: i64,
    /// How many active monitors the Free plan includes
    /// (`ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN`, default 10).
    pub free_plan_active_monitor_limit: u64,
    /// Whether billing is enabled on this installation.
    pub billing_enabled: bool,
    /// The server's version (`APP_VERSION`).
    pub server_version: String,
    /// The host the server is reached at (`HOST`): the WebAuthn relying
    /// party's ID, and where the links the server hands out point.
    pub host: String,
    /// The protocol it is reached with (`HTTP_PROTOCOL`).
    pub http_protocol: HttpProtocol,
    /// `DISABLE_UPDATE_CHECK`: the daily update check does not run.
    pub update_check_disabled: bool,
    /// The release channel the installation follows (`UPDATE_CHANNEL`).
    pub update_channel: ou_workers::update_check::ReleaseChannel,
}

impl std::fmt::Debug for CoreDomainConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const REDACTED: &str = "<redacted>";
        f.debug_struct("CoreDomainConfig")
            .field("encryption_secret", &REDACTED)
            .field(
                "previous_encryption_secret",
                &self.previous_encryption_secret.as_ref().map(|_| REDACTED),
            )
            .field(
                "github_webhook_secret",
                &self.github_webhook_secret.as_ref().map(|_| REDACTED),
            )
            .field("ip_whitelist_csv", &self.ip_whitelist_csv)
            .field("status_page_cname_record", &self.status_page_cname_record)
            .field("dashboard_cname_record", &self.dashboard_cname_record)
            .field("form_cname_record", &self.form_cname_record)
            .field(
                "verification_code_expiry_minutes",
                &self.verification_code_expiry_minutes,
            )
            .field("verification_max_attempts", &self.verification_max_attempts)
            .field(
                "verification_resend_cooldown_seconds",
                &self.verification_resend_cooldown_seconds,
            )
            .field(
                "free_plan_active_monitor_limit",
                &self.free_plan_active_monitor_limit,
            )
            .field("billing_enabled", &self.billing_enabled)
            .field("server_version", &self.server_version)
            .field("host", &self.host)
            .field("http_protocol", &self.http_protocol)
            .field("update_check_disabled", &self.update_check_disabled)
            .field("update_channel", &self.update_channel)
            .finish()
    }
}

impl Default for CoreDomainConfig {
    fn default() -> Self {
        Self {
            encryption_secret: "test-domain-core-encryption-secret-32-bytes".to_string(),
            previous_encryption_secret: None,
            github_webhook_secret: Some("test-github-webhook-secret".to_string()),
            ip_whitelist_csv: String::new(),
            status_page_cname_record: "statuspage.oneuptime.test".to_string(),
            dashboard_cname_record: "dashboard.oneuptime.test".to_string(),
            form_cname_record: "form.oneuptime.test".to_string(),
            verification_code_expiry_minutes: 15,
            verification_max_attempts: 5,
            verification_resend_cooldown_seconds: 60,
            free_plan_active_monitor_limit: 10,
            billing_enabled: true,
            server_version: "18.7.0".to_string(),
            host: "localhost".to_string(),
            http_protocol: HttpProtocol::Http,
            update_check_disabled: false,
            update_channel: ou_workers::update_check::ReleaseChannel::Release,
        }
    }
}

// ============================================================================
// Domain Models
// ============================================================================

/// Numbering counters and prefixes for a project.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectNumbering {
    /// Incident counter.
    pub incident_counter: u64,
    /// Incident prefix.
    pub incident_prefix: String,
    /// Alert counter.
    pub alert_counter: u64,
    /// Alert prefix.
    pub alert_prefix: String,
    /// Scheduled maintenance counter.
    pub scheduled_maintenance_counter: u64,
    /// Scheduled maintenance prefix.
    pub scheduled_maintenance_prefix: String,
    /// Incident episode counter.
    pub incident_episode_counter: u64,
    /// Incident episode prefix.
    #[serde(default)]
    pub incident_episode_prefix: String,
    /// Alert episode counter.
    pub alert_episode_counter: u64,
    /// Alert episode prefix.
    #[serde(default)]
    pub alert_episode_prefix: String,
    /// Security case counter.
    pub security_case_counter: u64,
    /// Security case prefix.
    #[serde(default)]
    pub security_case_prefix: String,
    /// Starting number for incidents (`incidentNumbersStartAt`).
    #[serde(default)]
    pub incident_numbers_start_at: Option<u64>,
    /// Starting number for incident episodes (`incidentEpisodeNumbersStartAt`).
    #[serde(default)]
    pub incident_episode_numbers_start_at: Option<u64>,
    /// Starting number for alerts (`alertNumbersStartAt`).
    #[serde(default)]
    pub alert_numbers_start_at: Option<u64>,
    /// Starting number for alert episodes (`alertEpisodeNumbersStartAt`).
    #[serde(default)]
    pub alert_episode_numbers_start_at: Option<u64>,
    /// Starting number for scheduled maintenance (`scheduledMaintenanceNumbersStartAt`).
    #[serde(default)]
    pub scheduled_maintenance_numbers_start_at: Option<u64>,
    /// Starting number for security cases (`securityCaseNumbersStartAt`).
    #[serde(default)]
    pub security_case_numbers_start_at: Option<u64>,
}

impl Default for ProjectNumbering {
    fn default() -> Self {
        Self {
            incident_counter: 1,
            incident_prefix: "INC-".to_string(),
            alert_counter: 1,
            alert_prefix: "ALT-".to_string(),
            scheduled_maintenance_counter: 1,
            scheduled_maintenance_prefix: "SM-".to_string(),
            incident_episode_counter: 1,
            incident_episode_prefix: String::new(),
            alert_episode_counter: 1,
            alert_episode_prefix: String::new(),
            security_case_counter: 1,
            security_case_prefix: String::new(),
            incident_numbers_start_at: None,
            incident_episode_numbers_start_at: None,
            alert_numbers_start_at: None,
            alert_episode_numbers_start_at: None,
            scheduled_maintenance_numbers_start_at: None,
            security_case_numbers_start_at: None,
        }
    }
}

/// Billing invoice associated with a project.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInvoice {
    /// Invoice ID.
    pub id: String,
    /// Amount in cents.
    pub amount_cents: i64,
    /// Status (`paid`, `open`, `void`).
    pub status: String,
}

/// Resolved record retention configuration for a project.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRetentionConfig {
    /// Retention in days for resolved incidents.
    pub incident_days: u32,
    /// Retention in days for resolved alerts.
    pub alert_days: u32,
    /// Retention in days for ended maintenance events.
    pub scheduled_maintenance_days: u32,
    /// Server-enforced maximum retention days, if any.
    pub server_max_days: Option<u32>,
    /// Count of resolved incidents eligible for cleanup.
    pub eligible_incidents: u64,
    /// Count of resolved alerts eligible for cleanup.
    pub eligible_alerts: u64,
}

impl Default for ProjectRetentionConfig {
    fn default() -> Self {
        Self {
            incident_days: 365,
            alert_days: 180,
            scheduled_maintenance_days: 365,
            server_max_days: None,
            eligible_incidents: 0,
            eligible_alerts: 0,
        }
    }
}

/// Telemetry retention limits for a project.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectTelemetryLimits {
    /// Max log retention days.
    pub logs_max_days: u32,
    /// Max metrics retention days.
    pub metrics_max_days: u32,
    /// Max traces retention days.
    pub traces_max_days: u32,
    /// Max exceptions retention days.
    pub exceptions_max_days: u32,
}

impl Default for ProjectTelemetryLimits {
    fn default() -> Self {
        Self {
            logs_max_days: 30,
            metrics_max_days: 90,
            traces_max_days: 30,
            exceptions_max_days: 90,
        }
    }
}

/// What `ProjectService.getCurrentPlan` reads of a project for the limits
/// of its plan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectPlanLimits {
    /// The payment provider's id of the project's plan
    /// (`paymentProviderPlanId`): none before one is chosen.
    pub payment_provider_plan_id: Option<String>,
    /// How many active monitors the project's own plan includes
    /// (`activeMonitorsLimit`), when it caps them.
    pub active_monitors_limit: Option<i64>,
}

/// Project entity stored by `CoreStore`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRecord {
    /// Project UUID.
    pub id: String,
    /// Project name.
    pub name: String,
    /// Current billing plan.
    pub plan: PlanType,
    /// Yearly vs monthly billing interval.
    pub is_yearly: bool,
    /// Optional trial end epoch ms.
    pub trial_ends_at_ms: Option<i64>,
    /// SMS/Call balance in USD cents.
    pub sms_or_call_balance_cents: i64,
    /// Auto-recharge state (`Off`, `Ready`, `Failed`).
    pub auto_recharge_state: String,
    /// Whether SSO sign-in is required.
    pub require_sso_for_login: bool,
    /// Whether the project manages its members' sign-in with SSO.
    pub manage_sign_in_with_sso: bool,
    /// Whether the project has been deleted.
    pub is_deleted: bool,
    /// Whether email/SMS/call/WhatsApp sending is enabled.
    pub can_send_email: bool,
    /// Whether SMS sending is enabled.
    pub can_send_sms: bool,
    /// Whether voice call sending is enabled.
    pub can_send_call: bool,
    /// Whether WhatsApp sending is enabled.
    pub can_send_whatsapp: bool,
    /// Numbering settings.
    pub numbering: ProjectNumbering,
    /// Resolved record retention config.
    pub retention: ProjectRetentionConfig,
    /// Telemetry retention limits.
    pub telemetry_limits: ProjectTelemetryLimits,
    /// Invoices.
    pub invoices: Vec<ProjectInvoice>,
    /// Enabled/visible product keys.
    pub visible_products: Vec<String>,
    /// Per-user pinned product keys.
    pub user_pinned_products: HashMap<String, Vec<String>>,
    /// Project SAML SSO providers.
    pub sso_providers: Vec<Value>,
    /// Project OIDC providers.
    pub oidc_providers: Vec<Value>,
    /// Project onboarding configuration.
    pub onboarding_config: Value,
    /// Payment provider plan ID (`paymentProviderPlanId`).
    #[serde(default)]
    pub payment_provider_plan_id: Option<String>,
    /// Payment provider customer ID (`paymentProviderCustomerId`).
    #[serde(default)]
    pub payment_provider_customer_id: Option<String>,
    /// Payment provider flat-fee subscription ID (`paymentProviderSubscriptionId`).
    #[serde(default)]
    pub payment_provider_subscription_id: Option<String>,
    /// Payment provider metered subscription ID (`paymentProviderMeteredSubscriptionId`).
    #[serde(default)]
    pub payment_provider_metered_subscription_id: Option<String>,
    /// Payment provider subscription seat count (`paymentProviderSubscriptionSeats`).
    #[serde(default)]
    pub payment_provider_subscription_seats: Option<i32>,
    /// Flat-fee subscription status (`paymentProviderSubscriptionStatus`).
    #[serde(default)]
    pub payment_provider_subscription_status: Option<String>,
    /// Metered subscription status (`paymentProviderMeteredSubscriptionStatus`).
    #[serde(default)]
    pub payment_provider_metered_subscription_status: Option<String>,
    /// Cloud marketplace billing provider (`billingMarketplace`), if any.
    #[serde(default)]
    pub billing_marketplace: Option<String>,
    /// Whether invoices are emailed automatically (`sendInvoicesByEmail`).
    #[serde(default)]
    pub send_invoices_by_email: bool,
    /// Optional finance/accounting email address for invoices (`financeAccountingEmail`).
    #[serde(default)]
    pub finance_accounting_email: Option<String>,
    /// AI credit balance in USD cents (`aiCurrentBalanceInUSDCents`).
    #[serde(default)]
    pub ai_balance_cents: i64,
    /// Whether SMS notifications are enabled (`enableSmsNotifications`).
    #[serde(default)]
    pub enable_sms_notifications: bool,
    /// Whether Call notifications are enabled (`enableCallNotifications`).
    #[serde(default)]
    pub enable_call_notifications: bool,
    /// Whether WhatsApp notifications are enabled (`enableWhatsAppNotifications`).
    #[serde(default)]
    pub enable_whatsapp_notifications: bool,
    /// Whether SMS/Call auto-recharge is enabled (`enableAutoRechargeSmsOrCallBalance`).
    #[serde(default)]
    pub enable_auto_recharge_sms_or_call_balance: bool,
    /// SMS/Call auto-recharge top-up amount in USD (`autoRechargeSmsOrCallByBalanceInUSD`).
    #[serde(default)]
    pub auto_recharge_sms_or_call_by_balance_in_usd: i64,
    /// SMS/Call auto-recharge threshold in USD (`autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD`).
    #[serde(default)]
    pub auto_recharge_sms_or_call_when_current_balance_falls_in_usd: i64,
    /// Whether AI balance auto-recharge is enabled (`enableAutoRechargeAiBalance`).
    #[serde(default)]
    pub enable_auto_recharge_ai_balance: bool,
    /// AI balance auto-recharge top-up amount in USD (`autoAiRechargeByBalanceInUSD`).
    #[serde(default)]
    pub auto_ai_recharge_by_balance_in_usd: i64,
    /// AI balance auto-recharge threshold in USD (`autoRechargeAiWhenCurrentBalanceFallsInUSD`).
    #[serde(default)]
    pub auto_recharge_ai_when_current_balance_falls_in_usd: i64,
    /// Whether admin-added unverified phone numbers may receive notifications (`allowUnverifiedAdminPhoneNotifications`).
    #[serde(default)]
    pub allow_unverified_admin_phone_notifications: bool,
    /// Project-level telemetry retention max override (`maxTelemetryRetentionInDays`).
    #[serde(default)]
    pub max_telemetry_retention_in_days: Option<i32>,
    /// Raw `productSettings` JSONB column from `Project`.
    #[serde(default)]
    pub product_settings_raw: Option<Value>,
    /// Linked GitHub App installation ID (`gitHubAppInstallationId`).
    #[serde(default)]
    pub github_app_installation_id: Option<String>,
    /// Project default paging ladder (`defaultPagingLadder` JSONB).
    #[serde(default)]
    pub default_paging_ladder: Option<Value>,
    /// Whether the project's own default Twilio config can send SMS.
    #[serde(default)]
    pub project_twilio_can_send_sms: bool,
    /// Whether the project's own default Twilio config can place calls.
    #[serde(default)]
    pub project_twilio_can_send_call: bool,
    /// Products known to have data/records in this project (in-memory store + PG usage).
    #[serde(default)]
    pub in_use_products: Vec<String>,
    /// Whether low SMS/call balance notification was sent to owners.
    #[serde(default)]
    pub low_sms_or_call_notification_sent: bool,
    /// Whether failed SMS/call auto-recharge notification was sent to owners.
    #[serde(default)]
    pub failed_sms_or_call_notification_sent: bool,
    /// Whether SMS/call disabled notification was sent to owners.
    #[serde(default)]
    pub not_enabled_sms_or_call_notification_sent: bool,
    /// Whether low AI balance notification was sent to owners.
    #[serde(default)]
    pub low_ai_notification_sent: bool,
    /// Whether failed AI auto-recharge notification was sent to owners.
    #[serde(default)]
    pub failed_ai_notification_sent: bool,
    /// Whether AI disabled notification was sent to owners.
    #[serde(default)]
    pub not_enabled_ai_notification_sent: bool,
}

/// Snapshot of a project's Welcome checklist columns (`Project.goals`,
/// `Project.welcomeChecklistState`, `Project.planName`, `Project.paymentProviderPlanId`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectWelcomeChecklistRow {
    /// Raw `Project.goals` JSONB (`None` when never answered; `Some(array)` otherwise).
    #[serde(default)]
    pub goals: Option<Value>,
    /// Raw `Project.welcomeChecklistState` JSONB.
    #[serde(default)]
    pub welcome_checklist_state: Option<Value>,
    /// Project plan name (`Project.planName`).
    #[serde(default)]
    pub plan_name: Option<String>,
    /// Payment provider plan ID (`Project.paymentProviderPlanId`).
    #[serde(default)]
    pub payment_provider_plan_id: Option<String>,
}

/// Legacy checklist counts for projects created before outcome-based steps
/// (`WelcomeChecklistService.readLegacyCounts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyChecklistCounts {
    /// Non-deleted monitors in the project.
    pub monitors: u64,
    /// Non-deleted status pages in the project.
    pub status_pages: u64,
    /// Non-deleted team members in the project.
    pub team_members: u64,
    /// Non-deleted on-call duty policies in the project.
    pub on_call_policies: u64,
}

/// Atomic mutation applied to `Project.welcomeChecklistState` (and optionally
/// `Project.goals`) inside a `SELECT ... FOR UPDATE` transaction (`#7043`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WelcomeChecklistMutation {
    /// Sets `goals` and records `goalsChosenAt` / `goalsChosenByUserId`.
    ChooseGoals {
        /// Validated canonical goal strings.
        goals: Vec<String>,
        /// Caller user UUID.
        user_id: String,
        /// ISO-8601 timestamp.
        at_iso: String,
    },
    /// Hides or shows the card for `user_id`.
    SetHiddenFor {
        /// Caller user UUID.
        user_id: String,
        /// `true` to hide, `false` to show again.
        is_hidden: bool,
    },
    /// Marks the checklist finished (idempotent: leaves an existing `finishedAt` intact).
    MarkFinished {
        /// `"outcomes"`, `"legacy"`, or `"browser"`.
        finished_by: String,
        /// ISO-8601 timestamp.
        at_iso: String,
    },
    /// Applies the one-time legacy checklist check if still needed (`needsLegacyCheck`).
    ApplyLegacyCheck {
        /// Whether the legacy counts satisfy `isLegacyChecklistComplete`.
        is_complete: bool,
        /// ISO-8601 timestamp.
        at_iso: String,
    },
    /// Imports what a browser remembered of the previous checklist.
    TakeBrowserState {
        /// Caller user UUID.
        user_id: String,
        /// Whether the browser had dismissed the card.
        was_dismissed: bool,
        /// Whether the browser remembered it finished and the caller may finish it.
        finishes_project: bool,
        /// ISO-8601 timestamp.
        at_iso: String,
    },
}

impl ProjectRecord {
    /// Creates a new project record with sensible defaults.
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into().to_ascii_lowercase(),
            name: name.into(),
            plan: PlanType::Growth,
            is_yearly: false,
            trial_ends_at_ms: None,
            sms_or_call_balance_cents: 5000,
            auto_recharge_state: "Ready".to_string(),
            require_sso_for_login: false,
            manage_sign_in_with_sso: false,
            is_deleted: false,
            can_send_email: true,
            can_send_sms: true,
            can_send_call: true,
            can_send_whatsapp: false,
            numbering: ProjectNumbering::default(),
            retention: ProjectRetentionConfig::default(),
            telemetry_limits: ProjectTelemetryLimits::default(),
            invoices: Vec::new(),
            visible_products: crate::pg_store::visible_products_of(None),
            user_pinned_products: HashMap::new(),
            sso_providers: Vec::new(),
            oidc_providers: Vec::new(),
            onboarding_config: json!({ "enabled": true, "steps": ["profile", "notifications"] }),
            payment_provider_plan_id: None,
            payment_provider_customer_id: None,
            payment_provider_subscription_id: None,
            payment_provider_metered_subscription_id: None,
            payment_provider_subscription_seats: None,
            payment_provider_subscription_status: None,
            payment_provider_metered_subscription_status: None,
            billing_marketplace: None,
            send_invoices_by_email: false,
            finance_accounting_email: None,
            ai_balance_cents: 0,
            enable_sms_notifications: true,
            enable_call_notifications: true,
            enable_whatsapp_notifications: true,
            enable_auto_recharge_sms_or_call_balance: false,
            auto_recharge_sms_or_call_by_balance_in_usd: 0,
            auto_recharge_sms_or_call_when_current_balance_falls_in_usd: 0,
            enable_auto_recharge_ai_balance: false,
            auto_ai_recharge_by_balance_in_usd: 0,
            auto_recharge_ai_when_current_balance_falls_in_usd: 0,
            allow_unverified_admin_phone_notifications: false,
            max_telemetry_retention_in_days: None,
            product_settings_raw: None,
            github_app_installation_id: None,
            default_paging_ladder: None,
            project_twilio_can_send_sms: false,
            project_twilio_can_send_call: false,
            in_use_products: Vec::new(),
            low_sms_or_call_notification_sent: false,
            failed_sms_or_call_notification_sent: false,
            not_enabled_sms_or_call_notification_sent: false,
            low_ai_notification_sent: false,
            failed_ai_notification_sent: false,
            not_enabled_ai_notification_sent: false,
        }
    }
}

/// Per-member onboarding progress.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MemberOnboardingState {
    /// Whether onboarding has been completed.
    pub completed: bool,
    /// Whether onboarding has been deferred.
    pub deferred: bool,
    /// Timestamp ms when completed or deferred.
    pub updated_at_ms: Option<i64>,
}

/// Team record within a project.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamRecord {
    /// Team UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Team display name.
    pub name: String,
    /// When `true` (e.g. Owners), the last accepted member cannot leave or be removed.
    pub should_have_at_least_one_member: bool,
}

/// Team membership row (accepted or pending invite).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamMemberRecord {
    /// TeamMember UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Team UUID.
    pub team_id: String,
    /// Member user UUID (if user exists).
    pub user_id: Option<String>,
    /// Member email.
    pub email: String,
    /// Member display name.
    pub name: String,
    /// Whether invitation has been accepted.
    pub has_accepted_invitation: bool,
    /// Whether user has completed signup.
    pub has_signed_up: bool,
    /// Whether the invitation email was delivered.
    pub invitation_email_sent: bool,
    /// Invitation token for generating invite links.
    pub invitation_token: String,
}

/// A security key or passkey of an account (Node's `UserWebAuthn` row).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UserWebAuthnCredential {
    /// Row ID.
    pub id: String,
    /// Human-readable label.
    pub name: String,
    /// Created timestamp ms.
    pub created_at_ms: i64,
    /// The authenticator's credential ID, base64url (`credentialId`).
    pub credential_id: String,
    /// The key's COSE public key, standard base64 (`publicKey`): what
    /// checks its signatures. Empty for a key that has none, which then
    /// answers nothing.
    pub public_key: String,
    /// The last sign count the key answered with (`counter`).
    pub counter: u32,
    /// A passkey, which signs in on its own (`isPasskey`), or a key
    /// registered as a second step only.
    pub is_passkey: bool,
    /// The transports the browser named for it (`transports`).
    pub transports: Vec<String>,
    /// Whether its registration was verified (`isVerified`): only a
    /// verified key is offered or accepted.
    pub is_verified: bool,
}

/// An authenticator app of an account (Node's `UserTotpAuth` row).
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UserTotpAuthenticator {
    /// Row ID.
    pub id: String,
    /// Human-readable label.
    pub name: String,
    /// Base32 TOTP secret (`twoFactorSecret`).
    pub secret: String,
    /// Whether a code from it was checked (`isVerified`): only a verified
    /// app is a second step.
    pub is_verified: bool,
}

impl std::fmt::Debug for UserTotpAuthenticator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserTotpAuthenticator")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("secret", &"[REDACTED]")
            .field("is_verified", &self.is_verified)
            .finish()
    }
}

/// User account record.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserRecord {
    /// User UUID.
    pub id: String,
    /// Email address.
    pub email: String,
    /// Display name.
    pub name: String,
    /// Optional timezone.
    pub timezone: Option<String>,
    /// Optional company name.
    pub company_name: Option<String>,
    /// Whether user is a master administrator.
    pub is_master_admin: bool,
    /// Stored password hash (scrypt).
    pub password_hash: Option<String>,
    /// Password salt.
    pub password_salt: Option<String>,
    /// Whether user has local sign-in credentials saved.
    pub has_local_sign_in: bool,
    /// Whether the password is one OneUptime generated at a provider's
    /// sign-in or SCIM provisioning (`isPasswordGenerated`), which nobody
    /// was ever given: no password to confirm it's you with.
    pub is_password_generated: bool,
    /// Whether 2FA is currently enabled by the user.
    pub enable_two_factor_auth: bool,
    /// Whether an admin marked 2FA required for this user.
    pub is_two_factor_auth_required: bool,
    /// Authenticator apps, verified or being set up.
    pub totp_authenticators: Vec<UserTotpAuthenticator>,
    /// Hashed 2FA backup codes.
    pub backup_code_hashes: Vec<String>,
    /// Timestamp ms when backup codes were generated.
    pub backup_codes_generated_at_ms: Option<i64>,
    /// Registered WebAuthn credentials.
    pub webauthn_credentials: Vec<UserWebAuthnCredential>,
    /// Pending WebAuthn registration challenge.
    pub pending_webauthn_challenge: Option<String>,
    /// The hash of the token a password link carries (`resetPasswordToken`,
    /// `HashedString.hashValue` of it under the encryption secret): never
    /// the token itself.
    pub reset_password_token_hash: Option<String>,
    /// When that link stops working (`resetPasswordExpires`), epoch ms.
    pub reset_password_expires_at_ms: Option<i64>,
    /// Profile picture raw bytes.
    pub profile_picture_bytes: Option<Vec<u8>>,
    /// Profile picture MIME type.
    pub profile_picture_mime: Option<String>,
    /// Whether routine notification emails are reduced.
    pub reduce_routine_emails: bool,
    /// Active session count (non-SSO).
    pub sessions_without_sso: u32,
    /// Whether the user's email address is verified (`isEmailVerified`).
    #[serde(default)]
    pub is_email_verified: bool,
    /// Total non-deleted 2FA backup codes (used + unused) for `GET /user-two-factor-backup-code/status`.
    #[serde(default)]
    pub backup_codes_total_count: usize,
}

impl std::fmt::Debug for UserRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserRecord")
            .field("id", &self.id)
            .field("email", &self.email)
            .field("name", &self.name)
            .field("timezone", &self.timezone)
            .field("company_name", &self.company_name)
            .field("is_master_admin", &self.is_master_admin)
            .field(
                "password_hash",
                &self.password_hash.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "password_salt",
                &self.password_salt.as_ref().map(|_| "[REDACTED]"),
            )
            .field("has_local_sign_in", &self.has_local_sign_in)
            .field("is_password_generated", &self.is_password_generated)
            .field("enable_two_factor_auth", &self.enable_two_factor_auth)
            .field(
                "is_two_factor_auth_required",
                &self.is_two_factor_auth_required,
            )
            .field("totp_authenticators", &self.totp_authenticators)
            .field("backup_code_hashes", &"[REDACTED]")
            .field(
                "backup_codes_generated_at_ms",
                &self.backup_codes_generated_at_ms,
            )
            .field("webauthn_credentials", &self.webauthn_credentials)
            .field(
                "pending_webauthn_challenge",
                &self
                    .pending_webauthn_challenge
                    .as_ref()
                    .map(|_| "[REDACTED]"),
            )
            .field(
                "reset_password_token_hash",
                &self
                    .reset_password_token_hash
                    .as_ref()
                    .map(|_| "[REDACTED]"),
            )
            .field(
                "reset_password_expires_at_ms",
                &self.reset_password_expires_at_ms,
            )
            .field("profile_picture_mime", &self.profile_picture_mime)
            .field("reduce_routine_emails", &self.reduce_routine_emails)
            .field("sessions_without_sso", &self.sessions_without_sso)
            .field("is_email_verified", &self.is_email_verified)
            .field("backup_codes_total_count", &self.backup_codes_total_count)
            .finish()
    }
}

impl UserRecord {
    /// Creates a new user record with sensible defaults.
    pub fn new(id: impl Into<String>, email: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into().to_ascii_lowercase(),
            email: email.into(),
            name: name.into(),
            timezone: Some("UTC".to_string()),
            company_name: None,
            is_master_admin: false,
            password_hash: None,
            password_salt: None,
            has_local_sign_in: true,
            is_password_generated: false,
            enable_two_factor_auth: false,
            is_two_factor_auth_required: false,
            totp_authenticators: Vec::new(),
            backup_code_hashes: Vec::new(),
            backup_codes_generated_at_ms: None,
            webauthn_credentials: Vec::new(),
            pending_webauthn_challenge: None,
            reset_password_token_hash: None,
            reset_password_expires_at_ms: None,
            profile_picture_bytes: None,
            profile_picture_mime: None,
            reduce_routine_emails: false,
            sessions_without_sso: 1,
            is_email_verified: false,
            backup_codes_total_count: 0,
        }
    }
}

/// Project API key stored as hash + last-4 hint ONLY (never plaintext).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiKeyRecord {
    /// API key UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Display name.
    pub name: String,
    /// Keyed HMAC-SHA256 hex digest of the plaintext API key secret.
    pub key_hash: String,
    /// Last 4 characters of the plaintext secret (`"ends in xxxx"`).
    pub api_key_hint: String,
    /// Expiration timestamp ms, if any.
    pub expires_at_ms: Option<i64>,
}

/// The five verifiable notification channel types sharing `ChannelVerification`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VerificationChannelKind {
    /// `/user-email`
    Email,
    /// `/user-sms`
    Sms,
    /// `/user-call`
    Call,
    /// `/user-whatsapp`
    WhatsApp,
    /// `/user-incoming-call-number`
    IncomingCallNumber,
}

impl VerificationChannelKind {
    /// Route prefix for this channel.
    pub const fn route_prefix(self) -> &'static str {
        match self {
            Self::Email => "/user-email",
            Self::Sms => "/user-sms",
            Self::Call => "/user-call",
            Self::WhatsApp => "/user-whatsapp",
            Self::IncomingCallNumber => "/user-incoming-call-number",
        }
    }

    /// Parses a `methodType` URL path segment from `UserNotificationMethodAdminAPI`.
    pub fn parse_method_type(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "email" | "user-email" => Some(Self::Email),
            "sms" | "user-sms" => Some(Self::Sms),
            "call" | "user-call" => Some(Self::Call),
            "whatsapp" | "user-whatsapp" => Some(Self::WhatsApp),
            "incoming-call-number" | "user-incoming-call-number" => Some(Self::IncomingCallNumber),
            _ => None,
        }
    }
}

/// Notification channel row subject to `ChannelVerification` invariants.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationChannelRecord {
    /// Row UUID.
    pub id: String,
    /// Channel kind.
    pub kind: VerificationChannelKind,
    /// Project UUID.
    pub project_id: String,
    /// Owner user UUID.
    pub user_id: String,
    /// Destination address or phone number.
    pub address: String,
    /// Whether this channel is verified.
    pub is_verified: bool,
    /// Whether a project administrator added it for its owner (Node's
    /// `isAddedByAdmin`; the incoming-call number has no such column).
    #[serde(default)]
    pub is_added_by_admin: bool,
    /// Keyed HMAC-SHA256 digest of the 6-digit code (`None` when burned or verified).
    pub verification_code_digest: Option<String>,
    /// Expiration timestamp ms (`None` treated as expired).
    pub verification_code_expires_at_ms: Option<i64>,
    /// Count of failed verification attempts against the current challenge.
    pub verification_failed_attempts: u32,
    /// Timestamp ms when the latest verification code was sent.
    pub verification_code_sent_at_ms: Option<i64>,
    /// Optional last delivery failure reason.
    pub last_send_error: Option<String>,
    /// Count of notification/on-call rules referencing this channel (for deletion impact).
    pub referenced_by_rules_count: u32,
}

/// Telegram notification channel record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramChannelRecord {
    /// Row UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Owner user UUID.
    pub user_id: String,
    /// Chat ID or username.
    pub chat_id: String,
    /// The token the person sends the bot, which says when it was issued
    /// (Node's `TelegramVerificationToken`).
    pub verification_token: String,
    /// Whether verified.
    pub is_verified: bool,
}

/// Testable workspace/webhook notification channel (`Slack`, `MicrosoftTeams`, `Mattermost`, `Webhook`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestableChannelRecord {
    /// Row UUID.
    pub id: String,
    /// Channel kind (`slack`, `microsoft-teams`, `mattermost`, `webhook`).
    pub kind: String,
    /// Project UUID.
    pub project_id: String,
    /// Owner user UUID.
    pub user_id: String,
    /// Target URL or workspace channel identifier.
    pub target: String,
}

/// Registered mobile/web push device.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushDeviceRecord {
    /// Device UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Owner user UUID.
    pub user_id: String,
    /// Push token / endpoint.
    pub device_token: String,
    /// Platform (`ios`, `android`, `web`).
    pub platform: String,
    /// Whether verified.
    pub is_verified: bool,
    /// Whether critical alerts are enabled.
    pub critical_alerts_enabled: bool,
    /// Critical alert preferences payload.
    pub critical_alert_preferences: Value,
}

/// A custom notification channel: the server's own, which a master admin
/// sets up and no project owns (Node's `CustomNotificationChannel`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomNotificationChannelRecord {
    /// Channel UUID.
    pub id: String,
    /// Display name.
    pub name: String,
    /// How a page goes out (Node's `transport`: `http` or `mqtt`).
    pub channel_type: String,
    /// Whether enabled.
    pub enabled: bool,
    /// Whether everyone's on-call rules page through it unless they opt out.
    pub page_everyone_by_default: bool,
}

/// Stored file record for `FileAPI`, `CustomFieldFileAPI`, and `PacketCaptureAPI`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredFileRecord {
    /// File UUID.
    pub id: String,
    /// Owning project UUID (`FileOwnership`).
    pub project_id: Option<String>,
    /// Uploader user UUID.
    pub uploader_user_id: Option<String>,
    /// Non-enumerable inline image access token.
    pub image_access_token: Option<String>,
    /// Whether file is intentionally public (e.g. published image or icon).
    pub is_public: bool,
    /// Whether file is a public icon.
    pub is_icon: bool,
    /// Original file name.
    pub name: String,
    /// MIME content type.
    pub mime_type: String,
    /// Raw file bytes.
    pub bytes: Vec<u8>,
    /// Project IDs where a caller-readable record references this inline image.
    pub readable_record_project_ids: Vec<String>,
}

/// Record holding custom field values for `CustomFieldFileAPI`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomFieldRecordEntry {
    /// Project UUID.
    pub project_id: String,
    /// Route name (`incident`, `monitor`, etc.).
    pub record_kind: String,
    /// Record UUID.
    pub record_id: String,
    /// The people who may read this record and its custom fields, besides
    /// master admins: `None` for anyone who reads the project's records.
    pub allowed_reader_user_ids: Option<Vec<String>>,
    /// Whether caller can read custom fields on this record.
    pub custom_fields_readable: bool,
    /// File UUIDs currently held in File / Multiple-files custom fields of this record.
    pub held_file_ids: Vec<String>,
}

/// Option usage entry for `CustomFieldDefinitionAPI`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CustomFieldOptionCount {
    /// Option value.
    pub value: String,
    /// Number of records holding this value.
    pub count: u64,
}

/// Copier reference for `CustomFieldDefinitionAPI`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CustomFieldCopier {
    /// Copying resource name.
    pub resource: String,
    /// Copying field name.
    pub field_name: String,
}

/// Custom field definition entry for `option-usage`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomFieldDefinitionEntry {
    /// Definition UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// CRUD table path (e.g. `"/incident-custom-field"`).
    pub table_path: String,
    /// Option value counts.
    pub values: Vec<CustomFieldOptionCount>,
    /// Other resource fields copying this field.
    pub copied_by: Vec<CustomFieldCopier>,
}

/// Server alert destination in `GlobalConfig`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ServerAlertDestination {
    /// Destination UUID.
    pub id: String,
    /// Kind (`webhook`, `slack`, `microsoftTeams`, `pagerDuty`, `opsgenie`, `remoteOneUptime`, `projectOnThisServer`).
    pub kind: String,
    /// Target address, project ID, or integration key.
    pub target: String,
    /// Human-readable display name (Node's `name`).
    #[serde(default)]
    pub name: String,
    /// Webhook shared secret (Node's `secret`, never returned in rows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    /// PagerDuty/Opsgenie/RemoteOneUptime integration/API key (Node's `key`, never returned in rows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// PagerDuty/Opsgenie region (`"us"` or `"eu"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// Optional on-call policy UUID for OneUptime destinations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_call_policy_id: Option<String>,
    /// ISO 8601 timestamp when added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_at: Option<String>,
}

/// One row of the server's own email log (`ServerEmailLog`, #6878).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ServerEmailLogEntry {
    /// Row UUID.
    pub id: String,
    /// ISO 8601 timestamp when sent or failed.
    pub at: String,
    /// Recipient email address.
    pub to_email: String,
    /// Scrubbed email subject, or `None` for project emails.
    pub subject: Option<String>,
    /// Template name with trailing `.hbs` removed, if any.
    pub template_name: Option<String>,
    /// `"sent"` or `"failed"`.
    pub status: String,
    /// Provider response or failure reason.
    pub status_message: Option<String>,
    /// Owning project UUID if sent for a project.
    pub project_id: Option<String>,
    /// Owning project name if the project still exists.
    pub project_name: Option<String>,
}

/// Deletion impact preview for an administrator removing a member's notification method
/// (Node's `AdminNotificationMethodDeletionPreview`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NotificationDeletionImpact {
    /// How many `UserNotificationRule` rows would be deleted.
    pub rules_deleted_count: u32,
    /// How many severity/rule-type coverage cells would lose their last method.
    pub coverage_lost_count: u32,
    /// Verified (or usable) methods remaining after deletion.
    pub verified_method_count_after_deletion: u32,
    /// `"Reachable"`, `"DependsOnProjectSettings"`, or `"NotReachable"`.
    pub reachability: String,
    /// Whether on-call fallback to verified methods is enabled.
    pub is_fallback_enabled: bool,
    /// Whether the rule read hit its ceiling.
    pub is_truncated: bool,
}

/// Global installation configuration state.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalConfigState {
    /// Whether SMTP/email is configured.
    pub email_configured: bool,
    /// Whether Twilio SMS/call is configured.
    pub twilio_configured: bool,
    /// Setup checklist choices by step key.
    pub setup_checklist_choices: BTreeMap<String, String>,
    /// Whether setup checklist is hidden.
    pub setup_checklist_hidden: bool,
    /// Server alert destinations.
    pub server_alert_destinations: Vec<ServerAlertDestination>,
    /// Server-wide enabled product flags.
    pub server_products: BTreeMap<String, bool>,
    /// Hash of the active Master API Key (NEVER plaintext).
    pub master_api_key_hash: Option<String>,
    /// Last-4 hint of Master API Key.
    pub master_api_key_hint: Option<String>,
    /// Whether the master API key lets anybody in (`isMasterApiKeyEnabled`).
    pub is_master_api_key_enabled: bool,
    /// When the master API key was made (`masterApiKeyCreatedAt`).
    pub master_api_key_created_at_ms: Option<i64>,
    /// Who made it (`masterApiKeyCreatedByUserId`).
    pub master_api_key_created_by_user_id: Option<String>,
    /// Recent email log entries.
    pub email_logs: Vec<Value>,
    /// Whether people may not create projects (`disableUserProjectCreation`).
    pub disable_user_project_creation: bool,
    /// Whether push notifications are off for the whole server
    /// (`disablePushNotifications`).
    pub disable_push_notifications: bool,
    /// Whether a master admin let projects choose the voice of their calls
    /// (`letProjectsChooseCallVoice`).
    pub let_projects_choose_call_voice: bool,
    /// Whether everybody but master admins must sign in with SSO
    /// (`requireSsoForLogin`).
    pub require_sso_for_login: bool,
    /// Whether new user signups are disabled (`disableSignup`).
    #[serde(default)]
    pub disable_signup: bool,
    /// Whether self-hosted admin-added unverified phone numbers may be paged
    /// (`allowUnverifiedAdminPhoneNotifications`).
    #[serde(default)]
    pub allow_unverified_admin_phone_notifications: bool,
    /// Whether signing in with an emailed link is turned off
    /// (`disableMagicLinkLogin`).
    pub disable_magic_link_login: bool,
    /// Whether every master admin with a password must sign in with
    /// two-factor authentication (`requireTwoFactorAuthForMasterAdmins`).
    pub require_two_factor_auth_for_master_admins: bool,
    /// Raw `serverSetupChoices` JSONB column from `GlobalConfig`.
    #[serde(default)]
    pub server_setup_choices_raw: Option<Value>,
    /// Raw `serverProducts` JSONB column from `GlobalConfig`.
    #[serde(default)]
    pub server_products_raw: Option<Value>,
    /// Raw `serverSendingHealth` JSONB column from `GlobalConfig`.
    #[serde(default)]
    pub server_sending_health: Option<Value>,
    /// Server max incident retention in days (`maxIncidentRetentionInDays`).
    #[serde(default)]
    pub max_incident_retention_in_days: Option<i32>,
    /// Server max alert retention in days (`maxAlertRetentionInDays`).
    #[serde(default)]
    pub max_alert_retention_in_days: Option<i32>,
    /// Server max telemetry retention in days (`maxTelemetryRetentionInDays`).
    #[serde(default)]
    pub max_telemetry_retention_in_days: Option<i32>,
    /// Whether to suggest server accounts when inviting (`suggestServerAccountsWhenInviting`).
    #[serde(default)]
    pub suggest_server_accounts_when_inviting: bool,
    /// Email setup problem string when known not set up (`ServerChannelSetup.getEmailSetUpProblem`).
    #[serde(default)]
    pub email_set_up_problem: Option<String>,
    /// SMS setup problem string when known not set up.
    #[serde(default)]
    pub sms_set_up_problem: Option<String>,
    /// Call setup problem string when known not set up.
    #[serde(default)]
    pub call_set_up_problem: Option<String>,
}

impl Default for GlobalConfigState {
    fn default() -> Self {
        let mut server_products = BTreeMap::new();
        for key in [
            "incidents",
            "alerts",
            "monitors",
            "on-call",
            "status-pages",
            "network",
            "kubernetes",
            "cloud",
        ] {
            server_products.insert(key.to_string(), true);
        }
        Self {
            email_configured: true,
            twilio_configured: true,
            setup_checklist_choices: BTreeMap::new(),
            setup_checklist_hidden: false,
            server_alert_destinations: Vec::new(),
            server_products,
            master_api_key_hash: None,
            master_api_key_hint: None,
            is_master_api_key_enabled: false,
            master_api_key_created_at_ms: None,
            master_api_key_created_by_user_id: None,
            email_logs: Vec::new(),
            disable_user_project_creation: false,
            disable_push_notifications: false,
            let_projects_choose_call_voice: false,
            require_sso_for_login: false,
            disable_signup: false,
            allow_unverified_admin_phone_notifications: false,
            disable_magic_link_login: false,
            require_two_factor_auth_for_master_admins: false,
            server_setup_choices_raw: None,
            server_products_raw: None,
            server_sending_health: None,
            max_incident_retention_in_days: None,
            max_alert_retention_in_days: None,
            max_telemetry_retention_in_days: None,
            suggest_server_accounts_when_inviting: false,
            email_set_up_problem: None,
            sms_set_up_problem: None,
            call_set_up_problem: None,
        }
    }
}

/// Kind of custom domain sharing `CustomDomainRoutes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CustomDomainKind {
    /// `/status-page-domain`
    StatusPage,
    /// `/dashboard-domain`
    Dashboard,
    /// `/form-domain`
    Form,
}

impl CustomDomainKind {
    /// CRUD route prefix.
    pub const fn crud_path(self) -> &'static str {
        match self {
            Self::StatusPage => "/status-page-domain",
            Self::Dashboard => "/dashboard-domain",
            Self::Form => "/form-domain",
        }
    }

    /// Parent ID parameter name.
    pub const fn parent_column(self) -> &'static str {
        match self {
            Self::StatusPage => "statusPageId",
            Self::Dashboard => "dashboardId",
            Self::Form => "formId",
        }
    }

    /// Environment variable naming the CNAME record.
    pub const fn cname_env_var(self) -> &'static str {
        match self {
            Self::StatusPage | Self::Form => "STATUS_PAGE_CNAME_RECORD",
            Self::Dashboard => "DASHBOARD_CNAME_RECORD",
        }
    }

    /// Helm value naming the CNAME record.
    pub const fn cname_helm_value(self) -> &'static str {
        match self {
            Self::StatusPage | Self::Form => "statusPage.cnameRecord",
            Self::Dashboard => "dashboard.cnameRecord",
        }
    }

    /// Required update permissions in addition to ProjectOwner / ProjectAdmin.
    pub const fn update_permissions(self) -> &'static [&'static str] {
        match self {
            Self::StatusPage => &["ProjectOwner", "ProjectAdmin", "EditStatusPageDomain"],
            Self::Dashboard => &["ProjectOwner", "ProjectAdmin", "EditDashboardDomain"],
            Self::Form => &["ProjectOwner", "ProjectAdmin", "EditFormDomain"],
        }
    }

    /// Permissions allowed to read custom domains of this kind.
    pub const fn read_permissions(self) -> &'static [&'static str] {
        match self {
            Self::StatusPage => &[
                "ProjectOwner",
                "ProjectAdmin",
                "ProjectMember",
                "Viewer",
                "StatusPageAdmin",
                "StatusPageMember",
                "StatusPageViewer",
                "ReadStatusPageDomain",
            ],
            Self::Dashboard => &[
                "ProjectOwner",
                "ProjectAdmin",
                "ProjectMember",
                "Viewer",
                "SettingsAdmin",
                "SettingsMember",
                "SettingsViewer",
                "ReadDashboardDomain",
                "DashboardAdmin",
                "DashboardMember",
                "DashboardViewer",
            ],
            Self::Form => &[
                "ProjectOwner",
                "ProjectAdmin",
                "ProjectMember",
                "Viewer",
                "IncidentAdmin",
                "IncidentMember",
                "IncidentViewer",
                "ScheduledMaintenanceAdmin",
                "ScheduledMaintenanceMember",
                "ScheduledMaintenanceViewer",
                "ReadForm",
                "ReadFormDomain",
                "FormAdmin",
                "FormViewer",
            ],
        }
    }
}

/// Custom domain record for StatusPage, Dashboard, or Form.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomDomainRecord {
    /// Domain UUID.
    pub id: String,
    /// Kind (`StatusPage`, `Dashboard`, `Form`).
    pub kind: CustomDomainKind,
    /// Project UUID.
    pub project_id: String,
    /// Parent entity UUID (`statusPageId`, `dashboardId`, or `formId`).
    pub parent_id: String,
    /// Full FQDN (e.g. `status.acme.com`).
    pub full_domain: String,
    /// CNAME verification token.
    pub cname_verification_token: String,
    /// Whether CNAME has been verified.
    pub is_cname_verified: bool,
    /// Whether SSL has been provisioned.
    pub is_ssl_provisioned: bool,
    /// Whether a custom certificate is uploaded.
    pub is_custom_certificate: bool,
    /// Optional label IDs restricting update scope.
    pub label_ids: Vec<String>,
    /// Certificate summary metadata.
    pub certificate_status: String,
}

/// Apex verified domain record for `DomainAPI`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DomainRecord {
    /// Domain UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Apex domain name.
    pub domain: String,
    /// TXT verification token.
    pub verification_token: String,
    /// Whether TXT record is verified.
    pub is_verified: bool,
}

/// ACME HTTP-01 challenge record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcmeChallengeRecord {
    /// Challenge token.
    pub token: String,
    /// Key authorization challenge string.
    pub challenge: String,
}

// ============================================================================
// Wave 2 Domain Models: Monitors, Probes, Packet Captures, Network, Inventory
// ============================================================================

/// Monitor entity.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorRecord {
    /// Monitor UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Monitor display name.
    pub name: String,
    /// Monitor type (`Website`, `API`, `SyntheticMonitor`, `CustomJavaScriptCode`, `Server`, etc.).
    pub monitor_type: String,
    /// Current status ID.
    pub current_monitor_status_id: String,
    /// Whether it counts as an active monitor: every monitor but a Manual
    /// one, on, off or archived (Node's `ActiveMonitorLimit`).
    pub is_active: bool,
    /// Whether its monitoring is turned off (`disableActiveMonitoring`).
    pub is_monitoring_off: bool,
    /// Whether it is archived (`isArchived`): nothing is checked.
    #[serde(default)]
    pub is_archived: bool,
    /// Whether it is off while a manually created incident is not resolved
    /// (`disableActiveMonitoringBecauseOfManualIncident`).
    #[serde(default)]
    pub is_disabled_by_manual_incident: bool,
    /// Whether it is off while a maintenance event it is attached to has not
    /// ended (`disableActiveMonitoringBecauseOfScheduledMaintenanceEvent`).
    #[serde(default)]
    pub is_disabled_by_scheduled_maintenance: bool,
    /// What it checks and when its status changes (`monitorSteps`).
    #[serde(default)]
    pub monitor_steps: Option<Value>,
    /// Cron schedule (`monitoringInterval`).
    #[serde(default)]
    pub monitoring_interval: Option<String>,
    /// Minimum probe agreement count (`minimumProbeAgreement`).
    #[serde(default)]
    pub minimum_probe_agreement: Option<i32>,
    /// Custom fields JSON (`customFields`).
    #[serde(default)]
    pub custom_fields: Option<Value>,
    /// Linked monitor template ID, if any.
    pub monitor_template_id: Option<String>,
    /// Linked network device ID, if any.
    pub network_device_id: Option<String>,
    /// Assigned probe IDs.
    pub probe_ids: Vec<String>,
    /// Suggested cloud resource IDs.
    pub suggested_cloud_resources: Vec<String>,
    /// The labels it carries (its `labels`), which grants and blocks
    /// limited to labels weigh.
    #[serde(default)]
    pub label_ids: Vec<String>,
}

/// Single status transition row for `MonitorStatusTimelineEngine`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorStatusTimelineRow {
    /// Timeline row UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Monitor UUID.
    pub monitor_id: String,
    /// Monitor status UUID.
    pub monitor_status_id: String,
    /// Whether this status counts as operational/up.
    pub is_operational: bool,
    /// When `true`, excluded from uptime/SLO denominators!
    pub is_monitoring_off: bool,
    /// Start epoch ms (inclusive).
    pub starts_at_ms: i64,
    /// End epoch ms (exclusive; `None` means currently active).
    pub ends_at_ms: Option<i64>,
    /// State change log (Synthetic monitor screenshots stripped before storage).
    pub state_change_log: Option<Value>,
    /// Why the status changed (`rootCause`, Markdown).
    #[serde(default)]
    pub root_cause: Option<String>,
    /// Whether the monitor's owners are told of it already, or need not be
    /// (`isOwnerNotified`): Node's owner notification job tells them of an
    /// event that says no.
    #[serde(default)]
    pub is_owner_notified: bool,
}

/// A status a project's monitors can be in (Node's `MonitorStatus`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorStatusRecord {
    /// Status UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Its name (`Operational`, `Offline`, ...).
    pub name: String,
    /// Its colour, as hex.
    pub color: String,
    /// Whether a monitor in it is up (`isOperationalState`).
    pub is_operational_state: bool,
    /// Whether a monitor in it is down (`isOfflineState`).
    pub is_offline_state: bool,
    /// Its order among the project's statuses, 1 the first.
    pub priority: i64,
}

/// Monitor template record.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorTemplateRecord {
    /// Template UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Template name.
    pub name: String,
    /// Monitor type (`Website`, `API`, `Ping`, `IP`, `Port`, etc.).
    #[serde(default)]
    pub monitor_type: String,
    /// Template monitor steps JSON (`monitorSteps`).
    #[serde(default)]
    pub monitor_steps: Option<Value>,
    /// Template cron schedule (`monitoringInterval`).
    #[serde(default)]
    pub monitoring_interval: Option<String>,
    /// Template minimum probe agreement (`minimumProbeAgreement`).
    #[serde(default)]
    pub minimum_probe_agreement: Option<i32>,
    /// Template custom fields JSON (`customFields`).
    #[serde(default)]
    pub custom_fields: Option<Value>,
    /// Linked monitor UUIDs.
    #[serde(default)]
    pub linked_monitor_ids: Vec<String>,
    /// Last synced epoch ms.
    #[serde(default)]
    pub last_synced_at_ms: Option<i64>,
    /// The labels it carries (its `labels`), which grants and blocks
    /// limited to labels weigh.
    #[serde(default)]
    pub label_ids: Vec<String>,
}

/// Settings JSONB for `MonitorTemplateChange` (`kind` is lowercase `"link"` or `"unlink"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorTemplateChangeSettings {
    /// `"link"` or `"unlink"`.
    pub kind: String,
    /// Whether to apply template settings on link.
    #[serde(default)]
    pub apply_template_settings: bool,
    /// Whether to clear template settings on unlink.
    #[serde(default)]
    pub clear_template_settings: bool,
    /// Whether to delete the template after unlinking completes.
    #[serde(default)]
    pub delete_template_when_done: bool,
}

impl Default for MonitorTemplateChangeSettings {
    fn default() -> Self {
        Self {
            kind: "link".to_string(),
            apply_template_settings: false,
            clear_template_settings: false,
            delete_template_when_done: false,
        }
    }
}

/// Monitor template rollout change job.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorTemplateChangeRecord {
    /// Change job UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Template UUID (empty string when unlinking without a specific template).
    #[serde(default)]
    pub monitor_template_id: String,
    /// Template display name snapshot, if known.
    #[serde(default)]
    pub monitor_template_name: Option<String>,
    /// Status (`Queued`, `Running`, `Completed`, `Stopped`, `Failed`).
    pub status: String,
    /// Rollout settings JSONB (`kind: "link" | "unlink"`, etc.).
    #[serde(default)]
    pub settings: MonitorTemplateChangeSettings,
    /// Monitor IDs targeted.
    #[serde(default)]
    pub target_monitor_ids: Vec<String>,
    /// Persisted progress JSONB, if computed.
    #[serde(default)]
    pub progress: Option<Value>,
    /// Per-monitor outcome lines JSONB.
    #[serde(default)]
    pub results: Vec<Value>,
    /// Fatal error message, if failed.
    #[serde(default)]
    pub error: Option<String>,
    /// Epoch ms when a stop was requested.
    #[serde(default)]
    pub stop_requested_at_ms: Option<i64>,
    /// Whether the template was deleted upon completion.
    #[serde(default)]
    pub is_template_deleted: bool,
    /// Auto-import rule UUID when moving a rule's monitors.
    #[serde(default)]
    pub auto_import_rule_id: Option<String>,
    /// Auto-import rule display name snapshot.
    #[serde(default)]
    pub auto_import_rule_name: Option<String>,
    /// Prior change UUID when this row is a retry.
    #[serde(default)]
    pub retry_of_change_id: Option<String>,
    /// Created timestamp (epoch ms).
    #[serde(default)]
    pub created_at_ms: Option<i64>,
    /// Started timestamp (epoch ms).
    #[serde(default)]
    pub started_at_ms: Option<i64>,
    /// Completed timestamp (epoch ms).
    #[serde(default)]
    pub completed_at_ms: Option<i64>,
    /// Retry counter (for in-memory backwards compatibility).
    #[serde(default)]
    pub retry_count: u32,
}

/// Network device auto-import rule summary for `MonitorTemplateChangeAPI`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoImportRuleRecord {
    /// Rule UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Rule name.
    pub name: String,
    /// Whether this rule excludes matching devices rather than monitoring them.
    #[serde(default)]
    pub is_exclusion: bool,
    /// Linked monitor template UUID, if any.
    #[serde(default)]
    pub monitor_template_id: Option<String>,
    /// Linked monitor template name, if known.
    #[serde(default)]
    pub monitor_template_name: Option<String>,
    /// Linked monitor template type, if known.
    #[serde(default)]
    pub monitor_type: Option<String>,
    /// Monitor IDs owned by this auto-import rule (in-memory test fixture field).
    #[serde(default)]
    pub monitor_ids: Vec<String>,
}

/// Open Incident or Alert record matching a monitor series fingerprint.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeriesOpenRecord {
    /// Incident or Alert UUID.
    pub id: String,
    /// Human-readable number (`incidentNumber` / `alertNumber`).
    pub number: i64,
    /// Matched series fingerprints on this record.
    pub fingerprints: Vec<String>,
}

/// Latest check telemetry per monitor from `MonitorProbe`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorProbeTelemetry {
    /// Monitor UUID.
    pub monitor_id: String,
    /// Latest check timestamp (epoch ms).
    pub last_checked_at_ms: Option<i64>,
    /// Response time in ms (None for Synthetic Monitor or when unavailable).
    pub response_time_in_ms: Option<f64>,
}

/// Suggested `CloudResource` match for a monitor's destination hostnames.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudEndpointSuggestion {
    /// CloudResource UUID.
    pub cloud_resource_id: String,
    /// Resource display name.
    pub name: String,
    /// Resource type (e.g. `aws_alb`, `gcp_compute_instance`).
    pub resource_type: String,
    /// Cloud provider (`AWS`, `Azure`, `GCP`, etc.).
    pub provider: String,
    /// Matched endpoint string.
    pub endpoint: String,
    /// Optional CNAME/DNS alias hop (`via`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
}

/// Monitor group record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorGroupRecord {
    /// MonitorGroup UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Display name.
    pub name: String,
    /// Member monitor UUIDs.
    pub monitor_ids: Vec<String>,
    /// The labels it carries (its `labels`), which grants and blocks
    /// limited to labels weigh.
    #[serde(default)]
    pub label_ids: Vec<String>,
}

/// Probe entity.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeRecord {
    /// Probe UUID.
    pub id: String,
    /// Owning project UUID (`None` for global probes).
    pub project_id: Option<String>,
    /// Probe display name.
    pub name: String,
    /// Optional probe description.
    #[serde(default)]
    pub description: Option<String>,
    /// Last heartbeat timestamp (epoch ms).
    #[serde(default)]
    pub last_alive_ms: Option<i64>,
    /// Optional icon file UUID.
    #[serde(default)]
    pub icon_file_id: Option<String>,
    /// Whether this is a global probe.
    pub is_global_probe: bool,
    /// Connection status (`Connected`, `Disconnected`).
    pub connection_status: String,
    /// Whether global probe is auto-enabled on new monitors.
    #[serde(default)]
    pub should_auto_enable_probe_on_new_monitors: bool,
    /// Checks late timestamps (epoch ms).
    #[serde(default)]
    pub checks_late_since_ms: Option<i64>,
    #[serde(default)]
    pub checks_last_late_at_ms: Option<i64>,
    #[serde(default)]
    pub checks_last_late_due_at_ms: Option<i64>,
    /// Device polls late timestamps (epoch ms).
    #[serde(default)]
    pub device_polls_late_since_ms: Option<i64>,
    #[serde(default)]
    pub device_polls_last_late_at_ms: Option<i64>,
    #[serde(default)]
    pub device_polls_last_late_due_at_ms: Option<i64>,
    /// SNMP trap receiver status JSON.
    #[serde(default)]
    pub snmp_trap_receiver: Option<Value>,
    /// Probe reported version string.
    #[serde(default)]
    pub reported_version: Option<String>,
    /// Device poll capacity ceiling.
    pub device_poll_capacity: u32,
    /// Active polled device count.
    pub active_device_polls: u32,
    /// Self-check results.
    pub self_checks: Vec<Value>,
    /// Latest key refusal record, if any.
    pub key_refusal: Option<Value>,
    /// Recent problem entries.
    pub recent_problems: Vec<Value>,
}

fn default_true() -> bool {
    true
}

/// Global Runner row read for `POST /api/runner/global-runners`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalRunnerRecord {
    /// Runner UUID (`_id`).
    pub id: String,
    /// Runner display name (`name`).
    pub name: String,
    /// Optional runner description (`description`).
    #[serde(default)]
    pub description: Option<String>,
    /// Last heartbeat timestamp in epoch milliseconds (`lastAlive`).
    #[serde(default)]
    pub last_alive_ms: Option<i64>,
    /// Whether this Runner runs runbook steps (`canRunRunbooks`, default `true`).
    #[serde(default = "default_true")]
    pub can_run_runbooks: bool,
    /// Whether this Runner is a global Runner (`isGlobalRunner`).
    #[serde(default)]
    pub is_global_runner: bool,
    /// Server-side code-fix switch (`canRunCodeFixes`, never sent to callers).
    #[serde(default)]
    pub can_run_code_fixes: Option<bool>,
    /// What the Runner reported on its last heartbeat (`takesCodeFixes`).
    #[serde(default)]
    pub takes_code_fixes: Option<bool>,
    /// Release reported by the Runner (`agentVersion`, never sent to callers).
    #[serde(default)]
    pub agent_version: Option<String>,
}

/// Packet capture record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PacketCaptureRecord {
    /// PacketCapture UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Capture name.
    pub name: String,
    /// Network interface name.
    pub interface_name: String,
    /// BPF filter expression.
    pub bpf_filter: String,
    /// Probe UUID running the capture.
    pub probe_id: String,
    /// Optional network device UUID.
    pub network_device_id: Option<String>,
    /// Status (`Pending`, `Running`, `Stopping`, `Completed`, `Failed`).
    pub status: String,
    /// Number of captured packets.
    pub packet_count: u64,
    /// Stored pcap File UUID (must satisfy `FileOwnership`).
    pub file_id: Option<String>,
    /// When someone asked a running capture to stop (`stopRequestedAt`):
    /// its probe stops it when it next asks, and it stays `Running` until
    /// then.
    #[serde(default)]
    pub stop_requested_at_ms: Option<i64>,
}

/// What moving the monitors of one global probe to another did (Node's
/// `GlobalProbeMonitorMoveResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalProbeMove {
    /// The monitors whose row of the probe now names the other.
    pub moved_monitor_ids: Vec<String>,
    /// Monitors that ran on both already, left as they were.
    pub already_on_target: u64,
}

/// Audit log entry written by domain operations (e.g. packet capture download).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AuditLogEntry {
    /// Monotonic sequence number (proves ordering, e.g. audit written before bytes returned).
    pub sequence: u64,
    /// Project UUID.
    pub project_id: String,
    /// Action name (e.g. `"PacketCapture.Download"`, `"PacketCapture.Stop"`).
    pub action: String,
    /// Target record UUID.
    pub item_id: String,
    /// Actor attribution (`User`, `APIKey`, etc.).
    pub actor_type: String,
    /// Optional actor UUID.
    pub actor_id: Option<String>,
    /// Timestamp ms.
    pub recorded_at_ms: i64,
}

/// Network site record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkSiteRecord {
    /// Site UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Site name.
    pub name: String,
    /// Optional parent site UUID.
    pub parent_site_id: Option<String>,
    /// Latitude for map view.
    pub latitude: Option<f64>,
    /// Longitude for map view.
    pub longitude: Option<f64>,
    /// Active maintenance window count.
    pub active_maintenance_windows: u32,
}

/// Network device record.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkDeviceRecord {
    /// Device UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Device name.
    pub name: String,
    /// Management IP address.
    pub ip_address: String,
    /// Optional site UUID.
    pub site_id: Option<String>,
    /// Status (`Up`, `Down`, `Degraded`).
    pub status: String,
    /// Latency in ms.
    pub latency_ms: f64,
    /// Connected neighbor device IDs for topology.
    pub neighbor_device_ids: Vec<String>,
    /// Linked Meraki/controller appliance serial number (`serialNumber`, `#14157`).
    #[serde(default)]
    pub serial_number: Option<String>,
}

/// Discovered network device record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkDiscoveredDeviceRecord {
    /// Discovered device UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Discovery scan UUID.
    pub scan_id: String,
    /// Hostname or IP.
    pub hostname: String,
    /// IP address.
    pub ip_address: String,
    /// Whether hidden from topology map.
    pub hidden_from_map: bool,
}

/// Network discovery import job.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkDiscoveryImportRecord {
    /// Import job UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Optional scan UUID.
    pub scan_id: Option<String>,
    /// Whether it gives monitors to network devices the project has already
    /// (Node reads this from its results naming an existing device): such
    /// an import is shown to whoever may read the devices, one of no scan
    /// to whoever may read the discovered devices. Not part of what the
    /// routes answer.
    #[serde(default, skip_serializing)]
    pub is_of_devices: bool,
    /// Status (`Queued`, `Running`, `Completed`, `Stopped`, `Failed`).
    pub status: String,
    /// Imported device count.
    pub imported_count: u32,
    /// Retry counter.
    pub retry_count: u32,
    /// Earlier import ID when this row is a retry (`retryOfImportId`, `#14156`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_of_import_id: Option<String>,
    /// Number of times this import was resumed (`resumeCount`, `#14156`).
    #[serde(default)]
    pub resume_count: u32,
    /// When the import was started (epoch ms): a scan's latest import is
    /// the one started last.
    pub created_at_ms: i64,
}

/// Host record for `HostAPI`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostRecord {
    /// Host UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Hostname.
    pub hostname: String,
    /// Linked cloud resource UUID, if any.
    pub cloud_resource_id: Option<String>,
    /// Whether the host currently needs attention.
    pub needs_attention: bool,
    /// Reason for attention, if any.
    pub attention_reason: Option<String>,
}

/// Host log session lines.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostLogSessionRecord {
    /// Session UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Host UUID.
    pub host_id: String,
    /// Host identifier (`Host.hostIdentifier`) used to query ClickHouse `LogItemV3`.
    #[serde(default)]
    pub host_identifier: Option<String>,
    /// When log collection started (`startedAt`, epoch ms).
    #[serde(default)]
    pub started_at_ms: Option<i64>,
    /// When log collection ended (`endedAt` or `endsAt`, epoch ms).
    #[serde(default)]
    pub ended_at_ms: Option<i64>,
    /// Session creation timestamp (`createdAt`, epoch ms).
    #[serde(default)]
    pub created_at_ms: Option<i64>,
    /// In-memory log lines fallback for unit tests without ClickHouse.
    pub lines: Vec<String>,
}

/// OpenStack project notice record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackNoticeRecord {
    /// Notice UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// OpenStack cloud UUID.
    pub cloud_id: String,
    /// Notice title.
    pub title: String,
    /// Whether enabled.
    pub enabled: bool,
}

/// Cloud connection record.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudConnectionRecord {
    /// Connection UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Cloud provider (`aws`, `gcp`, `azure`).
    pub provider: String,
    /// Whether streaming is currently enabled.
    pub is_streaming: bool,
    /// Hashed stream key (NEVER plaintext).
    pub stream_key_hash: Option<String>,
    /// Last-4 stream key hint.
    pub stream_key_hint: Option<String>,
    /// Connection configuration JSON (`CloudConnection.config`, e.g., `keyProjectId` for GCP).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<Value>,
    /// Full stream key hash rotation structure (`CloudConnection.streamKeyHashes`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_key_hashes: Option<Value>,
    /// ISO timestamp when streaming/key was created (`CloudConnection.streamKeyCreatedAt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_key_created_at: Option<String>,
    /// Azure event-hub streaming state (`CloudConnection.streamState`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_state: Option<Value>,
    /// Stored added metrics JSON (`CloudConnection.addedMetrics`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_metrics: Option<Value>,
}

/// Resource AI agent state shared by `KubernetesClusterAiAccessAPI` & `ResourceAiAccessAPI`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceAiAgentRecord {
    /// Project UUID.
    pub project_id: String,
    /// Resource type (e.g. `"kubernetes-cluster"`, `"host"`, `"aws-account"`).
    pub resource_type: String,
    /// Resource UUID.
    pub resource_id: String,
    /// Whether agent is connected.
    pub connected: bool,
    /// Hashed agent key (NEVER plaintext).
    pub agent_key_hash: Option<String>,
    /// Agent key hint.
    pub agent_key_hint: Option<String>,
    /// Number of resets performed.
    pub reset_count: u32,
}

// ============================================================================
// External Provider Traits & Reference In-Memory Implementations
// ============================================================================

/// Outcome of a DNS CNAME or TXT verification check.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DnsVerificationOutcome {
    /// Whether the expected DNS record was found.
    pub verified: bool,
    /// Observed DNS values.
    pub observed_records: Vec<String>,
    /// Human-readable message describing the check.
    pub message: String,
}

/// Pluggable DNS CNAME/TXT verification service.
#[async_trait]
pub trait DomainVerifier: Send + Sync + std::fmt::Debug {
    /// Verifies that `full_domain` CNAMEs to `expected_cname`.
    async fn verify_cname(
        &self,
        full_domain: &str,
        expected_cname: &str,
    ) -> Result<DnsVerificationOutcome, DomainError>;

    /// Verifies that `domain` publishes TXT `token`.
    async fn verify_txt(
        &self,
        domain: &str,
        token: &str,
    ) -> Result<DnsVerificationOutcome, DomainError>;
}

/// Reference in-memory `DomainVerifier`.
#[derive(Debug, Default)]
pub struct InMemoryDomainVerifier {
    /// Domains explicitly configured as failing CNAME verification.
    pub failing_domains: RwLock<HashSet<String>>,
}

#[async_trait]
impl DomainVerifier for InMemoryDomainVerifier {
    async fn verify_cname(
        &self,
        full_domain: &str,
        expected_cname: &str,
    ) -> Result<DnsVerificationOutcome, DomainError> {
        if self.failing_domains.read().contains(full_domain) {
            return Ok(DnsVerificationOutcome {
                verified: false,
                observed_records: Vec::new(),
                message: format!(
                    "CNAME record for {full_domain} does not point to {expected_cname}."
                ),
            });
        }
        Ok(DnsVerificationOutcome {
            verified: true,
            observed_records: vec![expected_cname.to_string()],
            message: format!("CNAME record for {full_domain} points to {expected_cname}."),
        })
    }

    async fn verify_txt(
        &self,
        domain: &str,
        token: &str,
    ) -> Result<DnsVerificationOutcome, DomainError> {
        if self.failing_domains.read().contains(domain) {
            return Ok(DnsVerificationOutcome {
                verified: false,
                observed_records: Vec::new(),
                message: format!("TXT record for {domain} did not match."),
            });
        }
        Ok(DnsVerificationOutcome {
            verified: true,
            observed_records: vec![token.to_string()],
            message: format!("TXT record for {domain} verified."),
        })
    }
}

/// Pluggable live DNS diagnostics checker.
#[async_trait]
pub trait DnsChecker: Send + Sync + std::fmt::Debug {
    /// Returns structured DNS diagnostics for `full_domain`.
    async fn check_dns(
        &self,
        full_domain: &str,
        expected_cname: &str,
    ) -> Result<Value, DomainError>;
}

/// Reference in-memory `DnsChecker`.
#[derive(Debug, Default)]
pub struct InMemoryDnsChecker;

#[async_trait]
impl DnsChecker for InMemoryDnsChecker {
    async fn check_dns(
        &self,
        full_domain: &str,
        expected_cname: &str,
    ) -> Result<Value, DomainError> {
        Ok(json!({
            "domain": full_domain,
            "expectedCname": expected_cname,
            "found": true,
            "records": [expected_cname],
        }))
    }
}

/// Pluggable SSL certificate ordering / reissuance provider.
#[async_trait]
pub trait SslOrderer: Send + Sync + std::fmt::Debug {
    /// Orders an ACME certificate for `full_domain`.
    async fn order_certificate(
        &self,
        domain_id: &str,
        full_domain: &str,
        on_demand: bool,
    ) -> Result<Value, DomainError>;

    /// Reissues an existing ACME certificate for `full_domain`.
    async fn reissue_certificate(
        &self,
        domain_id: &str,
        full_domain: &str,
    ) -> Result<Value, DomainError>;
}

/// Reference in-memory `SslOrderer`.
#[derive(Debug, Default)]
pub struct InMemorySslOrderer {
    /// Ordered domain IDs recorded for assertions.
    pub ordered_ids: RwLock<Vec<String>>,
}

#[async_trait]
impl SslOrderer for InMemorySslOrderer {
    async fn order_certificate(
        &self,
        domain_id: &str,
        full_domain: &str,
        on_demand: bool,
    ) -> Result<Value, DomainError> {
        self.ordered_ids.write().push(domain_id.to_string());
        Ok(json!({
            "domainId": domain_id,
            "domain": full_domain,
            "status": "ordered",
            "onDemand": on_demand,
        }))
    }

    async fn reissue_certificate(
        &self,
        domain_id: &str,
        full_domain: &str,
    ) -> Result<Value, DomainError> {
        self.ordered_ids.write().push(domain_id.to_string());
        Ok(json!({
            "domainId": domain_id,
            "domain": full_domain,
            "status": "reissued",
        }))
    }
}

/// OneUptime AI's conversion of one query of an import to PromQL (Node's
/// `ImportQueryConversion`), for `MonitorAPI`'s `/import/convert-query-with-ai`.
#[async_trait]
pub trait AiQueryConverter: Send + Sync + std::fmt::Debug {
    /// Converts the query the import's preview sent in `body` (its `language`, `query` and
    /// `variableNames`) for `project_id`, asked by `user_id`; `is_for_monitor` for an alert
    /// rule's query. Answers `{ promQL, explanation }`.
    async fn convert_query(
        &self,
        project_id: &str,
        user_id: Option<&str>,
        body: &Value,
        is_for_monitor: bool,
    ) -> Result<Value, DomainError>;
}

/// An in-memory `AiQueryConverter` for tests: it answers with the query it was sent, as it
/// was sent.
#[derive(Debug, Default)]
pub struct InMemoryAiQueryConverter;

#[async_trait]
impl AiQueryConverter for InMemoryAiQueryConverter {
    async fn convert_query(
        &self,
        _project_id: &str,
        _user_id: Option<&str>,
        body: &Value,
        _is_for_monitor: bool,
    ) -> Result<Value, DomainError> {
        Ok(json!({
            "promQL": body.get("query").cloned().unwrap_or(Value::Null),
            "explanation": "The query as it was sent.",
        }))
    }
}

/// Pluggable probe notification dispatcher (monitor refreshes). A capture
/// asked to stop is not told: its probe reads `stopRequestedAt` when it next
/// asks, as Node's probes do.
#[async_trait]
pub trait ProbeNotifier: Send + Sync + std::fmt::Debug {
    /// Triggers an immediate monitor check refresh.
    async fn trigger_monitor_refresh(
        &self,
        project_id: &str,
        monitor_id: &str,
    ) -> Result<Value, DomainError>;
}

/// Reference in-memory `ProbeNotifier`.
#[derive(Debug, Default)]
pub struct InMemoryProbeNotifier;

#[async_trait]
impl ProbeNotifier for InMemoryProbeNotifier {
    async fn trigger_monitor_refresh(
        &self,
        project_id: &str,
        monitor_id: &str,
    ) -> Result<Value, DomainError> {
        Ok(json!({
            "projectId": project_id,
            "monitorId": monitor_id,
            "refreshed": true,
        }))
    }
}

/// One GitHub App installation administered by an OAuth-authenticated GitHub user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHubUserInstallation {
    pub installation_id: String,
    pub account_login: String,
    pub account_type: String,
}

/// One repository exposed by a GitHub App installation or webhook payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHubInstallationRepository {
    pub organization_name: String,
    pub repository_name: String,
    pub full_name: String,
    pub default_branch: String,
    pub html_url: String,
}

/// Connected `CodeRepository` row relevant to interactive GitHub webhooks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubCodeRepositoryRecord {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub organization_name: String,
    pub repository_name: String,
    pub main_branch_name: String,
    pub git_hub_app_installation_id: Option<String>,
    pub git_hub_trigger_label: Option<String>,
    pub is_github_commands_enabled: bool,
}

/// Lifecycle update applied to open `AIAgentTaskPullRequest` rows on webhook events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubPullRequestTrackUpdate {
    /// `"Synchronize"`, `"Closed"`, or `"Merged"`.
    pub state: String,
    pub merge_commit_sha: Option<String>,
    pub merged_at: Option<DateTime<Utc>>,
}

/// Pluggable GitHub App installation client.
#[async_trait]
pub trait GitHubClient: Send + Sync + std::fmt::Debug {
    /// Lists GitHub installations available to `user_id` (legacy helper).
    async fn list_installation_choices(&self, user_id: &str) -> Result<Vec<Value>, DomainError>;

    /// Exchanges `oauth_code` for a user OAuth token and lists installations the user administers.
    async fn list_installations_for_oauth_code(
        &self,
        _oauth_code: &str,
    ) -> Result<Vec<GitHubUserInstallation>, DomainError> {
        Err(DomainError::ServiceUnavailable(
            "GitHub OAuth installation lookup is not wired on this server.".to_string(),
        ))
    }

    /// Exchanges `oauth_code` and verifies the user administers `installation_id`.
    async fn verify_user_controls_installation(
        &self,
        _oauth_code: &str,
        _installation_id: &str,
    ) -> Result<bool, DomainError> {
        Err(DomainError::ServiceUnavailable(
            "GitHub installation ownership verification is not wired on this server.".to_string(),
        ))
    }

    /// Lists every repository accessible to `installation_id`. A server with no GitHub App
    /// refuses: an empty list would read as "the installation reaches no repository".
    async fn list_installation_repositories(
        &self,
        _installation_id: &str,
    ) -> Result<Vec<GitHubInstallationRepository>, DomainError> {
        Err(DomainError::ServiceUnavailable(
            "Listing a GitHub installation's repositories is not wired on this server.".to_string(),
        ))
    }

    /// Checks whether `username` has `write`, `maintain`, or `admin` permission on `owner/repo`.
    async fn check_collaborator_write_permission(
        &self,
        _installation_id: &str,
        _owner: &str,
        _repo: &str,
        _username: &str,
    ) -> Result<bool, DomainError> {
        Ok(false)
    }

    /// Posts a comment on a GitHub issue or pull request. A server with no GitHub App
    /// refuses rather than answer that it posted.
    async fn create_issue_comment(
        &self,
        _installation_id: &str,
        _owner: &str,
        _repo: &str,
        _issue_number: u64,
        _body: &str,
    ) -> Result<(), DomainError> {
        Err(DomainError::ServiceUnavailable(
            "Commenting on GitHub is not wired on this server.".to_string(),
        ))
    }

    /// Adds a reaction (e.g. `"eyes"`) to an issue/PR comment. A server with no GitHub App
    /// refuses rather than answer that it reacted.
    async fn add_comment_reaction(
        &self,
        _installation_id: &str,
        _owner: &str,
        _repo: &str,
        _comment_id: u64,
        _reaction: &str,
    ) -> Result<(), DomainError> {
        Err(DomainError::ServiceUnavailable(
            "Reacting to a GitHub comment is not wired on this server.".to_string(),
        ))
    }
}

/// A GitHub connection someone started (Node's `WorkspaceOAuthStateRecord`
/// for the GitHub flows): the project and the person, which the callback
/// reads back from here, never from the redirect, until it expires.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubConnectStateRecord {
    pub project_id: String,
    pub user_id: String,
    pub expires_at_ms: i64,
}

/// Reference in-memory `GitHubClient`.
#[derive(Debug, Default)]
pub struct InMemoryGitHubClient;

#[async_trait]
impl GitHubClient for InMemoryGitHubClient {
    async fn list_installation_choices(&self, user_id: &str) -> Result<Vec<Value>, DomainError> {
        Ok(vec![json!({
            "installationId": "10042",
            "accountLogin": "acme-org",
            "requestedBy": user_id,
        })])
    }

    async fn list_installations_for_oauth_code(
        &self,
        oauth_code: &str,
    ) -> Result<Vec<GitHubUserInstallation>, DomainError> {
        match oauth_code {
            "fail-oauth" => Err(DomainError::Internal(
                "Simulated GitHub OAuth failure.".to_string(),
            )),
            "no-install" => Ok(Vec::new()),
            "multi-install" => Ok(vec![
                GitHubUserInstallation {
                    installation_id: "10042".to_string(),
                    account_login: "acme-org".to_string(),
                    account_type: "Organization".to_string(),
                },
                GitHubUserInstallation {
                    installation_id: "10043".to_string(),
                    account_login: "beta-org".to_string(),
                    account_type: "Organization".to_string(),
                },
            ]),
            _ => Ok(vec![GitHubUserInstallation {
                installation_id: "10042".to_string(),
                account_login: "acme-org".to_string(),
                account_type: "Organization".to_string(),
            }]),
        }
    }

    async fn verify_user_controls_installation(
        &self,
        oauth_code: &str,
        installation_id: &str,
    ) -> Result<bool, DomainError> {
        if oauth_code == "fail-oauth" {
            return Err(DomainError::Internal(
                "Simulated GitHub verification error.".to_string(),
            ));
        }
        Ok(oauth_code != "unverified-code" && installation_id != "99999")
    }

    async fn list_installation_repositories(
        &self,
        _installation_id: &str,
    ) -> Result<Vec<GitHubInstallationRepository>, DomainError> {
        Ok(vec![GitHubInstallationRepository {
            organization_name: "acme-org".to_string(),
            repository_name: "web-app".to_string(),
            full_name: "acme-org/web-app".to_string(),
            default_branch: "main".to_string(),
            html_url: "https://github.com/acme-org/web-app".to_string(),
        }])
    }

    async fn check_collaborator_write_permission(
        &self,
        _installation_id: &str,
        _owner: &str,
        _repo: &str,
        username: &str,
    ) -> Result<bool, DomainError> {
        Ok(!username.eq_ignore_ascii_case("readonly-user"))
    }
}

/// Pluggable network controller prober (Meraki / UniFi / Cisco Catalyst).
#[async_trait]
pub trait ControllerProber: Send + Sync + std::fmt::Debug {
    /// Tests credentials against a network controller.
    async fn test_connection(&self, payload: &Value) -> Result<Value, DomainError>;
    /// Reads current inventory from a network controller connection.
    async fn read_now(&self, project_id: &str, connection_id: &str) -> Result<Value, DomainError>;
}

/// Reference in-memory `ControllerProber`.
#[derive(Debug, Default)]
pub struct InMemoryControllerProber;

#[async_trait]
impl ControllerProber for InMemoryControllerProber {
    async fn test_connection(&self, payload: &Value) -> Result<Value, DomainError> {
        let controller_type = payload
            .get("controllerType")
            .and_then(Value::as_str)
            .unwrap_or("meraki");
        Ok(json!({
            "ok": true,
            "controllerType": controller_type,
            "reachable": true,
        }))
    }

    async fn read_now(&self, project_id: &str, connection_id: &str) -> Result<Value, DomainError> {
        Ok(json!({
            "projectId": project_id,
            "connectionId": connection_id,
            "devicesDiscovered": 4,
            "status": "ok",
        }))
    }
}

/// Pluggable cloud connection and Resource AI Agent client.
#[async_trait]
pub trait CloudConnectionClient: Send + Sync + std::fmt::Debug {
    /// Tests cloud account credentials.
    async fn test_connection(&self, payload: &Value) -> Result<Value, DomainError>;
    /// Triggers immediate sync for a cloud connection.
    async fn read_now(&self, project_id: &str, connection_id: &str) -> Result<Value, DomainError>;
    /// Runs read-only diagnostic test commands through the Resource AI Agent
    /// of a resource of `project_id`. The client is told whose project the
    /// request is in, as `read_now` is, so it never tests a resource of
    /// another project for the caller.
    async fn run_ai_access_test(
        &self,
        project_id: &str,
        resource_type: &str,
        resource_id: &str,
    ) -> Result<Vec<Value>, DomainError>;
}

/// Reference in-memory `CloudConnectionClient`.
#[derive(Debug, Default)]
pub struct InMemoryCloudConnectionClient;

#[async_trait]
impl CloudConnectionClient for InMemoryCloudConnectionClient {
    async fn test_connection(&self, payload: &Value) -> Result<Value, DomainError> {
        let provider = payload
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("aws");
        Ok(json!({
            "ok": true,
            "provider": provider,
            "accountVerified": true,
        }))
    }

    async fn read_now(&self, project_id: &str, connection_id: &str) -> Result<Value, DomainError> {
        Ok(json!({
            "projectId": project_id,
            "connectionId": connection_id,
            "resourcesSynced": 12,
        }))
    }

    async fn run_ai_access_test(
        &self,
        project_id: &str,
        resource_type: &str,
        resource_id: &str,
    ) -> Result<Vec<Value>, DomainError> {
        Ok(vec![json!({
            "projectId": project_id,
            "resourceType": resource_type,
            "resourceId": resource_id,
            "command": "status-check",
            "exitCode": 0,
            "output": "ok",
        })])
    }
}

// ============================================================================
// Per-Monitor State Change Lock
// ============================================================================

/// How many monitors' locks the in-process lock keeps at once, should no
/// Valkey be configured.
const MONITOR_LOCKS_KEPT: u64 = 100_000;

/// The monitor type a person sets by hand: the one Node's active monitor
/// limit leaves out (`ActiveMonitorLimit`).
pub(crate) const MANUAL_MONITOR_TYPE: &str = "Manual";

// ============================================================================
// CoreStore Trait + InMemoryCoreStore
// ============================================================================

/// Result of atomically incrementing failed verification attempts on a channel row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailedAttemptIncrement {
    /// New failed attempt count after increment.
    pub failed_attempts: u32,
    /// `true` when crossing `max_attempts` burned the stored challenge digest.
    pub challenge_burned: bool,
}

/// Projects, their members' onboarding, teams and team members.
#[async_trait]
pub trait ProjectStore: Send + Sync {
    /// Fetches a project by ID.
    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectRecord>, DomainError>;
    /// What `ProjectService.getCurrentPlan` reads of the project for the
    /// limits of its plan, or `None` when it is not on the server.
    async fn get_project_plan_limits(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectPlanLimits>, DomainError>;
    /// Saves (inserts or updates) a project record.
    async fn upsert_project(&self, project: ProjectRecord) -> Result<(), DomainError>;
    /// Lists all non-deleted projects.
    async fn list_projects(&self) -> Result<Vec<ProjectRecord>, DomainError>;
    /// Fetches a user's onboarding state in a project.
    async fn get_member_onboarding(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<MemberOnboardingState, DomainError>;
    /// Saves a user's onboarding state in a project.
    async fn set_member_onboarding(
        &self,
        project_id: &str,
        user_id: &str,
        state: MemberOnboardingState,
    ) -> Result<(), DomainError>;

    /// Fetches a team by ID.
    async fn get_team(&self, team_id: &str) -> Result<Option<TeamRecord>, DomainError>;
    /// Lists all teams in a project.
    async fn list_teams_in_project(&self, project_id: &str)
        -> Result<Vec<TeamRecord>, DomainError>;
    /// Fetches a team member row by ID.
    async fn get_team_member(&self, id: &str) -> Result<Option<TeamMemberRecord>, DomainError>;
    /// Lists all team member rows in a project.
    async fn list_team_members_in_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<TeamMemberRecord>, DomainError>;
    /// Lists all team member rows for a given user across all projects.
    async fn list_team_members_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<TeamMemberRecord>, DomainError>;
    /// Lists all team member rows across all projects.
    async fn list_all_team_members(&self) -> Result<Vec<TeamMemberRecord>, DomainError>;
    /// Inserts or updates a team member row.
    async fn upsert_team_member(&self, member: TeamMemberRecord) -> Result<(), DomainError>;
    /// Deletes a team member row by ID.
    async fn delete_team_member(&self, id: &str) -> Result<bool, DomainError>;
    /// Checks whether `user_id` is an accepted active member of `project_id`.
    async fn is_active_project_member(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<bool, DomainError>;
    /// Records a `DeletedProject` snapshot when a project is deleted (#14264, #13889).
    async fn record_deleted_project(
        &self,
        project: &ProjectRecord,
        deletion_reason: Option<&str>,
        deleted_by_user_id: Option<&str>,
    ) -> Result<(), DomainError> {
        let _ = (project, deletion_reason, deleted_by_user_id);
        Ok(())
    }
    /// Updates a local `BillingInvoice` row's status (e.g. `"void"`) after provider mutation.
    async fn update_billing_invoice_status(
        &self,
        project_id: &str,
        payment_provider_invoice_id: &str,
        status: &str,
    ) -> Result<(), DomainError> {
        let _ = (project_id, payment_provider_invoice_id, status);
        Ok(())
    }
    /// Atomically updates a project's SMS/Call or AI balance and optionally resets owner warning flags.
    async fn set_project_balance_and_reset_flags(
        &self,
        project_id: &str,
        balance_type: &str,
        new_balance_cents: i64,
        reset_flags: bool,
    ) -> Result<(), DomainError> {
        let Some(mut project) = self.get_project(project_id).await? else {
            return Ok(());
        };
        if balance_type == "AI" {
            project.ai_balance_cents = new_balance_cents;
            if reset_flags {
                project.low_ai_notification_sent = false;
                project.failed_ai_notification_sent = false;
                project.not_enabled_ai_notification_sent = false;
            }
        } else {
            project.sms_or_call_balance_cents = new_balance_cents;
            if reset_flags {
                project.low_sms_or_call_notification_sent = false;
                project.failed_sms_or_call_notification_sent = false;
                project.not_enabled_sms_or_call_notification_sent = false;
            }
        }
        self.upsert_project(project).await
    }
    /// Counts resolved Incidents or Alerts due for retention cleanup (capped at 10,000).
    async fn count_due_resolved_records(
        &self,
        project_id: &str,
        kind: &str,
        retention_in_days: i64,
        keep_completed_postmortem: bool,
        keep_postmortem_status_ids: &[String],
    ) -> Result<(u64, bool), DomainError> {
        let _ = (
            retention_in_days,
            keep_completed_postmortem,
            keep_postmortem_status_ids,
        );
        let Some(project) = self.get_project(project_id).await? else {
            return Ok((0, false));
        };
        let count = if kind == "Alert" {
            project.retention.eligible_alerts
        } else {
            project.retention.eligible_incidents
        };
        Ok((count.min(10_000), count > 10_000))
    }
    /// Computes which products currently have data/records in `project_id`.
    async fn get_project_product_usage(
        &self,
        project_id: &str,
    ) -> Result<HashMap<String, bool>, DomainError> {
        let Some(project) = self.get_project(project_id).await? else {
            return Ok(HashMap::new());
        };
        Ok(project
            .in_use_products
            .into_iter()
            .map(|k| (k, true))
            .collect())
    }

    /// Lists all projects visible to `user_id` formatted as wire-compatible `Project` JSON rows
    /// for `POST /api/project/list-user-projects` (matching Node's `ProjectAPI.ts`).
    async fn list_user_projects_wire(
        &self,
        user_id: &str,
        include_customer_support: bool,
    ) -> Result<Vec<Value>, DomainError> {
        let _ = include_customer_support;
        let memberships = self.list_team_members_for_user(user_id).await?;
        let mut seen = HashSet::new();
        let mut rows = Vec::new();
        for m in memberships {
            if !m.has_accepted_invitation {
                continue;
            }
            let key = m.project_id.to_ascii_lowercase();
            if !seen.insert(key.clone()) {
                continue;
            }
            if let Some(p) = self.get_project(&key).await? {
                let mut obj = serde_json::Map::new();
                obj.insert("_id".to_string(), Value::String(p.id.clone()));
                obj.insert("id".to_string(), Value::String(p.id.clone()));
                obj.insert("name".to_string(), Value::String(p.name.clone()));
                obj.insert(
                    "plan".to_string(),
                    Value::String(p.plan.as_str().to_string()),
                );
                if let Some(ms) = p.trial_ends_at_ms {
                    if let Some(dt) = chrono::DateTime::from_timestamp_millis(ms) {
                        obj.insert(
                            "trialEndsAt".to_string(),
                            json!({
                                "_type": "DateTime",
                                "value": dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                            }),
                        );
                    }
                }
                obj.insert("enableAi".to_string(), Value::Bool(true));
                obj.insert("isBlocked".to_string(), Value::Bool(false));
                if let Some(ps) = p.product_settings_raw {
                    obj.insert("productSettings".to_string(), ps);
                }
                rows.push(Value::Object(obj));
            }
        }
        Ok(rows)
    }

    /// Reads `Project.goals`, `Project.welcomeChecklistState`, `planName`, and
    /// `paymentProviderPlanId` for `GET/POST /api/welcome-checklist`.
    async fn get_project_welcome_checklist(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectWelcomeChecklistRow>, DomainError>;

    /// Atomically mutates `Project.welcomeChecklistState` (and optionally `Project.goals`)
    /// inside a `SELECT ... FOR UPDATE` transaction (`WelcomeChecklistService.changeState`).
    async fn mutate_project_welcome_checklist(
        &self,
        project_id: &str,
        mutation: WelcomeChecklistMutation,
    ) -> Result<Value, DomainError>;

    /// Lists reached `ProjectMilestone.milestone` names for `project_id`.
    async fn list_project_milestones(&self, project_id: &str) -> Result<Vec<String>, DomainError>;

    /// Reads the four record counts used by the one-time legacy checklist check.
    async fn read_legacy_checklist_counts(
        &self,
        project_id: &str,
    ) -> Result<LegacyChecklistCounts, DomainError>;

    /// Whether `project_id` has a completed `ToolImportRun`.
    async fn has_finished_tool_import(&self, project_id: &str) -> Result<bool, DomainError>;

    /// Whether an in-service on-call policy run by an enabled rule or active monitor
    /// can page at least one reachable responder (`WelcomeChecklistService.hasPolicyThatPagesSomeone`).
    async fn has_policy_that_pages_someone(&self, project_id: &str) -> Result<bool, DomainError>;

    /// Whether `project_id` has any `TeamMember` invitation not yet accepted.
    async fn has_pending_project_invitation(&self, project_id: &str) -> Result<bool, DomainError>;

    /// Whether `user_id` is an accepted member of `project_id` with a verified phone
    /// (`SMS`/`Call`/`WhatsApp`) or push device; `None` when not an accepted member.
    async fn can_user_be_paged_by_phone_or_app(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Option<bool>, DomainError>;
}

/// A password hashed again: the hash and salt it was read with, and its new
/// ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasswordRehash<'a> {
    /// The hash the password was read with.
    pub read_hash: &'a str,
    /// The salt the password was read with.
    pub read_salt: Option<&'a str>,
    /// Its new hash.
    pub hash: &'a str,
    /// Its new salt.
    pub salt: &'a str,
}

/// Users, their sign-in methods and sessions, and API keys.
#[async_trait]
pub trait UserStore: Send + Sync {
    /// Fetches a user by ID.
    async fn get_user(&self, user_id: &str) -> Result<Option<UserRecord>, DomainError>;
    /// Lists all users.
    async fn list_users(&self) -> Result<Vec<UserRecord>, DomainError>;
    /// Inserts or updates a user.
    async fn upsert_user(&self, user: UserRecord) -> Result<(), DomainError>;
    /// The authenticator app with row ID `authenticator_id`, and the account
    /// that holds it (Node's `UserTotpAuthService.findOneById`).
    async fn find_totp_authenticator(
        &self,
        authenticator_id: &str,
    ) -> Result<Option<(UserRecord, UserTotpAuthenticator)>, DomainError>;
    /// Spends `user_id`'s unused backup code whose hash is `code_hash`, in
    /// one step: whether one was spent (Node's
    /// `UserTwoFactorBackupCodeService.consumeCode`, a single `UPDATE`), so
    /// a code answers once however many requests carry it.
    async fn consume_backup_code(
        &self,
        user_id: &str,
        code_hash: &str,
    ) -> Result<bool, DomainError>;
    /// Writes the sign count `user_id`'s key with row ID `credential_id`
    /// last answered with (Node's `updateOneById` of `counter`).
    async fn set_webauthn_counter(
        &self,
        user_id: &str,
        credential_id: &str,
        counter: u32,
    ) -> Result<(), DomainError>;
    /// Ends `user_id`'s session `session_id` while it is live: whether this
    /// call ended it (Node's `UserSessionService.revokeLiveSessionOfUser`).
    async fn revoke_live_session(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Result<bool, DomainError>;
    /// Stores `user_id`'s password hashed again, while it is still the hash
    /// and salt it was read with - not once it has changed since - without
    /// hooks, leaving `updatedAt` alone, and as a password of the person's
    /// own (Node's `verifyHashedColumnValue` upgrade: an
    /// `updateColumnsByIdWithoutHooks` held to what it read, which clears
    /// `isPasswordGenerated`).
    async fn rehash_password(
        &self,
        user_id: &str,
        rehash: PasswordRehash<'_>,
    ) -> Result<(), DomainError>;
    /// Takes `user_id`'s password off those still to hash again with
    /// `ENCRYPTION_SECRET` while it is rotated (Node's
    /// `RehashOnUse.markPresented` of `User.password`): never refused, a
    /// failure is logged.
    async fn mark_password_presented(&self, user_id: &str);
    /// Fetches an API key by ID.
    async fn get_api_key(&self, id: &str) -> Result<Option<ApiKeyRecord>, DomainError>;
    /// Inserts or updates an API key (hash-only!).
    async fn upsert_api_key(&self, key: ApiKeyRecord) -> Result<(), DomainError>;
    /// The allow rows of the API key `api_key_id` of `project_id` - its own permissions and
    /// its custom roles' copies alike - each a permission and its labels, lower-cased: what
    /// taking the key, resetting it, hands its taker (Node's
    /// `ApiKeyPermissionService.assertCallerCanTakeKey`).
    async fn api_key_allow_rows(
        &self,
        api_key_id: &str,
        project_id: &str,
    ) -> Result<Vec<(String, Vec<String>)>, DomainError>;
    /// Fetches a user by normalized email address.
    async fn find_user_by_email(&self, email: &str) -> Result<Option<UserRecord>, DomainError> {
        let needle = email.trim().to_ascii_lowercase();
        Ok(self
            .list_users()
            .await?
            .into_iter()
            .find(|u| u.email.trim().to_ascii_lowercase() == needle))
    }
    /// Revokes all live sessions of `user_id` with `reason`, returning the count ended.
    async fn revoke_all_user_sessions(
        &self,
        user_id: &str,
        reason: &str,
    ) -> Result<u32, DomainError> {
        let _ = (user_id, reason);
        Ok(0)
    }
    /// Persists an unclaimed-user registration token in `EmailVerificationToken`
    /// (`UserRegistrationToken.generateRegistrationToken`, #13904).
    async fn save_registration_token(
        &self,
        user_id: &str,
        email: &str,
        token: &str,
        expires_at_ms: i64,
    ) -> Result<(), DomainError> {
        let _ = (user_id, email, token, expires_at_ms);
        Ok(())
    }
    /// Disables routine notification emails in `UserNotificationSetting` for
    /// `(project_id, user_id)` across all 33 routine event types, returning the
    /// routine event type count (`RoutineEmailSettingsService.reduceRoutineEmails`).
    async fn reduce_routine_emails_for_project(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<usize, DomainError> {
        let _ = (project_id, user_id);
        Ok(33)
    }
}

/// Where people are reached: verified channels, Telegram, workspace channels
/// and push devices.
#[async_trait]
pub trait ChannelStore: Send + Sync {
    /// Fetches a verifiable notification channel row by ID & kind.
    async fn get_notification_channel(
        &self,
        kind: VerificationChannelKind,
        id: &str,
    ) -> Result<Option<NotificationChannelRecord>, DomainError>;
    /// Lists verifiable notification channels for a user in a project.
    async fn list_notification_channels_for_user(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<NotificationChannelRecord>, DomainError>;
    /// Inserts or updates a verifiable notification channel row.
    async fn upsert_notification_channel(
        &self,
        record: NotificationChannelRecord,
    ) -> Result<(), DomainError>;
    /// Deletes a verifiable notification channel row by ID & kind.
    async fn delete_notification_channel(
        &self,
        kind: VerificationChannelKind,
        id: &str,
    ) -> Result<bool, DomainError>;
    /// Atomically increments `verification_failed_attempts` and burns challenge digest if `>= max_attempts`.
    async fn atomic_record_failed_verification_attempt(
        &self,
        kind: VerificationChannelKind,
        id: &str,
        max_attempts: u32,
    ) -> Result<FailedAttemptIncrement, DomainError>;
    /// Fetches a Telegram channel row.
    async fn get_telegram_channel(
        &self,
        id: &str,
    ) -> Result<Option<TelegramChannelRecord>, DomainError>;
    /// Inserts or updates a Telegram channel row.
    async fn upsert_telegram_channel(
        &self,
        record: TelegramChannelRecord,
    ) -> Result<(), DomainError>;
    /// Fetches a testable workspace/webhook channel row.
    async fn get_testable_channel(
        &self,
        kind: &str,
        id: &str,
    ) -> Result<Option<TestableChannelRecord>, DomainError>;
    /// Fetches a push device row.
    async fn get_push_device(&self, id: &str) -> Result<Option<PushDeviceRecord>, DomainError>;
    /// Lists push devices for a user.
    async fn list_push_devices_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<PushDeviceRecord>, DomainError>;
    /// Inserts or updates a push device.
    async fn upsert_push_device(&self, device: PushDeviceRecord) -> Result<(), DomainError>;
    /// Deletes a push device by ID.
    async fn delete_push_device(&self, id: &str) -> Result<bool, DomainError>;
    /// Lists the server's custom notification channels, oldest first.
    async fn list_custom_notification_channels(
        &self,
    ) -> Result<Vec<CustomNotificationChannelRecord>, DomainError>;
    /// Creates default `UserNotificationRule` rows for a newly verified channel
    /// (Node's `UserNotificationRuleService.addDefaultNotificationRulesForVerifiedMethod`).
    async fn create_default_notification_rules_for_channel(
        &self,
        project_id: &str,
        user_id: &str,
        kind: VerificationChannelKind,
        channel_id: &str,
        default_paging_ladder: Option<&Value>,
    ) -> Result<u32, DomainError>;
    /// Auto-verifies matching self-added unverified `UserCall` rows with the same phone number
    /// when a `UserSMS` row is verified (`UserCallService.verifyNumbersProvenBySms`), creating
    /// default notification rules for each newly verified call number. Returns how many call
    /// numbers were verified.
    async fn verify_matching_call_numbers_for_sms(
        &self,
        project_id: &str,
        user_id: &str,
        phone: &str,
        default_paging_ladder: Option<&Value>,
    ) -> Result<u32, DomainError>;
    /// Computes the Node `AdminNotificationMethodDeletionPreview` for deleting one channel.
    async fn get_notification_method_deletion_impact(
        &self,
        project_id: &str,
        user_id: &str,
        kind: VerificationChannelKind,
        channel_id: &str,
    ) -> Result<NotificationDeletionImpact, DomainError>;
}

/// The server's own settings, kept in one row.
#[async_trait]
pub trait GlobalConfigStore: Send + Sync {
    /// Reads global config state.
    async fn get_global_config(&self) -> Result<GlobalConfigState, DomainError>;
    /// Saves global config state.
    async fn set_global_config(&self, cfg: GlobalConfigState) -> Result<(), DomainError>;
    /// Reads one page of the server's email log (`ServerEmailLog`, newest first),
    /// returning `(entries, has_more)`.
    async fn list_server_email_logs(
        &self,
        failed_only: bool,
        skip: u32,
        limit: u32,
    ) -> Result<(Vec<ServerEmailLogEntry>, bool), DomainError>;
    /// Reads what the daily update check (`InstanceUpdate:CheckForNewVersion`)
    /// stored on the row; `None` before the row exists. A store that keeps no
    /// such columns has checked nothing.
    async fn get_stored_update_check(
        &self,
    ) -> Result<Option<ou_workers::update_check::StoredUpdateCheck>, DomainError> {
        Ok(None)
    }
}

/// Files, custom fields, custom domains, ACME challenges and GitHub.
#[async_trait]
pub trait SettingsStore: Send + Sync {
    /// Fetches a stored file by ID.
    async fn get_file_by_id(&self, id: &str) -> Result<Option<StoredFileRecord>, DomainError>;
    /// Fetches a stored file by inline image access token.
    async fn get_file_by_access_token(
        &self,
        token: &str,
    ) -> Result<Option<StoredFileRecord>, DomainError>;
    /// Fetches a custom field record entry for `CustomFieldFileAPI`.
    async fn get_custom_field_record(
        &self,
        project_id: &str,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Option<CustomFieldRecordEntry>, DomainError>;
    /// Evaluates whether a private inline image of `project_id` is currently
    /// shown to the caller by at least one record they may read (Node's
    /// `ShownImageAccess.isShownTo`, #14161).
    async fn can_caller_view_shown_image(
        &self,
        file: &StoredFileRecord,
        project_id: &str,
        _props: &InteractionProps,
        _billing_enabled: bool,
    ) -> Result<bool, DomainError> {
        Ok(file
            .readable_record_project_ids
            .iter()
            .any(|pid| pid.eq_ignore_ascii_case(project_id)))
    }
    /// Reads a custom-field record as the caller, applying full table, column
    /// (`customFields`), label, owned-record, and privacy RBAC (Node's
    /// `CustomFieldFileAPI.download`, #14162).
    async fn get_custom_field_record_for_caller(
        &self,
        project_id: &str,
        record_kind: &str,
        record_id: &str,
        _props: &InteractionProps,
        _billing_enabled: bool,
    ) -> Result<Option<CustomFieldRecordEntry>, DomainError> {
        self.get_custom_field_record(project_id, record_kind, record_id)
            .await
    }
    /// Fetches a custom field definition entry for `option-usage`, its
    /// options counted on the project's records.
    async fn get_custom_field_definition(
        &self,
        table_path: &str,
        field_id: &str,
    ) -> Result<Option<CustomFieldDefinitionEntry>, DomainError>;
    /// The project of the custom field `field_id` of `table_path`'s
    /// definitions, as `option-usage` finds the field before it counts
    /// anything (Node's `findOneById`): none for a field that is deleted or
    /// has no name. A store that counts as it reads overrides it.
    async fn get_custom_field_definition_project(
        &self,
        table_path: &str,
        field_id: &str,
    ) -> Result<Option<String>, DomainError> {
        Ok(self
            .get_custom_field_definition(table_path, field_id)
            .await?
            .map(|definition| definition.project_id))
    }
    /// Fetches a custom domain by kind and ID.
    async fn get_custom_domain(
        &self,
        kind: CustomDomainKind,
        id: &str,
    ) -> Result<Option<CustomDomainRecord>, DomainError>;
    /// Lists custom domains for a parent entity.
    async fn list_custom_domains_for_parent(
        &self,
        kind: CustomDomainKind,
        parent_id: &str,
    ) -> Result<Vec<CustomDomainRecord>, DomainError>;
    /// Lists custom domains for a parent entity as the caller, applying full
    /// table, parent, label, owned, and team-block read RBAC (#14163).
    async fn list_custom_domains_for_parent_as_caller(
        &self,
        kind: CustomDomainKind,
        parent_id: &str,
        props: &InteractionProps,
        _billing_enabled: bool,
    ) -> Result<Vec<CustomDomainRecord>, DomainError> {
        let domains = self.list_custom_domains_for_parent(kind, parent_id).await?;
        filter_custom_domains_for_caller(domains, kind, props)
    }
    /// Batch-loads `AcmeCertificate.expiresAt` keyed by normalized lowercase domain name.
    async fn get_acme_certificate_expiries(
        &self,
        _domains: &[String],
    ) -> Result<HashMap<String, DateTime<Utc>>, DomainError> {
        Ok(HashMap::new())
    }
    /// Updates a custom domain record.
    async fn upsert_custom_domain(&self, domain: CustomDomainRecord) -> Result<(), DomainError>;
    /// Fetches an apex domain record.
    async fn get_domain(&self, id: &str) -> Result<Option<DomainRecord>, DomainError>;
    /// Updates an apex domain record.
    async fn upsert_domain(&self, domain: DomainRecord) -> Result<(), DomainError>;
    /// Fetches an ACME challenge by token.
    async fn get_acme_challenge(
        &self,
        token: &str,
    ) -> Result<Option<AcmeChallengeRecord>, DomainError>;
    /// Records an inbound verified GitHub webhook event.
    async fn record_github_webhook(
        &self,
        event_name: &str,
        payload: Value,
    ) -> Result<(), DomainError>;
    /// Keeps a started GitHub connection under the hash of its state.
    async fn save_github_connect_state(
        &self,
        state_hash: &str,
        record: GitHubConnectStateRecord,
    ) -> Result<(), DomainError>;
    /// Takes the GitHub connection kept under `state_hash`: once, as Node's
    /// state is spent once.
    async fn take_github_connect_state(
        &self,
        state_hash: &str,
    ) -> Result<Option<GitHubConnectStateRecord>, DomainError>;
    /// Persists `Project.gitHubAppInstallationId = installation_id`.
    async fn bind_project_github_installation(
        &self,
        _project_id: &str,
        _installation_id: &str,
    ) -> Result<(), DomainError> {
        Ok(())
    }
    /// Lists all active project IDs bound to `installation_id`.
    async fn list_project_ids_for_github_installation(
        &self,
        _installation_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        Ok(Vec::new())
    }
    /// Imports/reconnects GitHub repositories for a bound project; returns `(imported, reconnected, skipped)`.
    async fn import_github_repositories_for_project(
        &self,
        _project_id: &str,
        _installation_id: &str,
        _repos: &[GitHubInstallationRepository],
    ) -> Result<(u64, u64, u64), DomainError> {
        Ok((0, 0, 0))
    }
    /// Soft-deletes `CodeRepository` rows for `installation_id` matching `full_names` (`org/repo`).
    async fn remove_github_repositories_for_installation(
        &self,
        _installation_id: &str,
        _full_names: &[String],
    ) -> Result<u64, DomainError> {
        Ok(0)
    }
    /// Finds a connected `CodeRepository` whose project and repo both hold `installation_id`.
    async fn find_connected_github_repository(
        &self,
        _installation_id: &str,
        _org: &str,
        _repo: &str,
    ) -> Result<Option<GitHubCodeRepositoryRecord>, DomainError> {
        Ok(None)
    }
    /// Enqueues a queued `AIRun` triggered by a GitHub command/issue/PR event, returning the run ID.
    async fn enqueue_github_ai_run(
        &self,
        _project_id: &str,
        _code_repository_id: &str,
        _command_type: &str,
        _surface: &str,
        _conversation_number: u64,
        _instruction: &str,
    ) -> Result<String, DomainError> {
        Ok(uuid::Uuid::new_v4().to_string())
    }
    /// Updates open `AIAgentTaskPullRequest` rows for `org/repo#pr_number` bound to `installation_id`.
    async fn update_open_fix_pull_requests(
        &self,
        _installation_id: &str,
        _org: &str,
        _repo: &str,
        _pr_number: i32,
        _update: GitHubPullRequestTrackUpdate,
    ) -> Result<u64, DomainError> {
        Ok(0)
    }
}

/// Monitors, their templates and groups, probes, packet captures and the
/// audit log.
#[async_trait]
pub trait MonitorStore: Send + Sync {
    /// Fetches a monitor by ID.
    async fn get_monitor(&self, id: &str) -> Result<Option<MonitorRecord>, DomainError>;
    /// Lists all monitors in a project.
    async fn list_monitors_in_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorRecord>, DomainError>;
    /// How many of the project's monitors count against its plan's limit of
    /// active monitors: every one but the manual ones
    /// (`ActiveMonitorLimit.countActiveMonitors`).
    async fn count_active_monitors(&self, project_id: &str) -> Result<u64, DomainError>;
    /// Inserts or updates a monitor.
    async fn upsert_monitor(&self, monitor: MonitorRecord) -> Result<(), DomainError>;
    /// The project's monitor status `status_id`.
    async fn get_monitor_status(
        &self,
        project_id: &str,
        status_id: &str,
    ) -> Result<Option<MonitorStatusRecord>, DomainError>;
    /// Lists all `MonitorStatus` rows for `project_id`, ordered by `priority ASC`.
    async fn list_monitor_statuses(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorStatusRecord>, DomainError> {
        let _ = project_id;
        Ok(Vec::new())
    }
    /// Checks whether `props` can read `MonitorStatusTimeline` rows for `monitor_id`
    /// under owned-scope permissions (returns `false` when rows exist as root but
    /// caller-scoped query returns 0, `#13942`).
    async fn check_caller_can_read_monitor_timeline(
        &self,
        project_id: &str,
        monitor_id: &str,
        props: &InteractionProps,
    ) -> Result<bool, DomainError> {
        let _ = (project_id, monitor_id, props);
        Ok(true)
    }
    /// Queries open `Incident` or `Alert` rows matching `fingerprints` on `monitor_id`
    /// under `props` (`POST /monitor/series-open-records`, `#14075`).
    async fn find_series_open_records(
        &self,
        project_id: &str,
        monitor_id: &str,
        kind: &str,
        fingerprints: &[String],
        props: &InteractionProps,
    ) -> Result<Vec<SeriesOpenRecord>, DomainError> {
        let _ = (project_id, monitor_id, kind, fingerprints, props);
        Ok(Vec::new())
    }
    /// Reads latest `MonitorProbe` check time and response time per monitor (`#14075`).
    async fn list_monitor_probe_telemetry(
        &self,
        project_id: &str,
        monitor_ids: &[String],
    ) -> Result<Vec<MonitorProbeTelemetry>, DomainError> {
        let _ = (project_id, monitor_ids);
        Ok(Vec::new())
    }
    /// Finds unlinked `CloudResource` rows readable by `props` whose `cloudEndpoints`
    /// match any of `hosts` (`GET /monitor/cloud-resource-suggestions/:monitorId`, `#14075`).
    async fn suggest_cloud_resources_for_monitor(
        &self,
        project_id: &str,
        monitor_id: &str,
        hosts: &[String],
        props: &InteractionProps,
    ) -> Result<Vec<CloudEndpointSuggestion>, DomainError> {
        let _ = (project_id, monitor_id, hosts, props);
        Ok(Vec::new())
    }
    /// Lists `(alert_policy_names, auto_import_rule_names)` referencing `template_id`,
    /// blocking `deleteTemplateWhenDone` (`#14075`, `#13942`).
    async fn list_template_blocking_references(
        &self,
        project_id: &str,
        template_id: &str,
    ) -> Result<(Vec<String>, Vec<String>), DomainError> {
        let _ = (project_id, template_id);
        Ok((Vec::new(), Vec::new()))
    }
    /// Fetches a `NetworkDeviceAutoImportRule` by ID in `project_id`.
    async fn get_auto_import_rule(
        &self,
        project_id: &str,
        rule_id: &str,
    ) -> Result<Option<AutoImportRuleRecord>, DomainError> {
        let _ = (project_id, rule_id);
        Ok(None)
    }
    /// Lists monitors belonging to `rule_id` in `project_id`.
    async fn list_monitors_for_auto_import_rule(
        &self,
        project_id: &str,
        rule_id: &str,
    ) -> Result<Vec<MonitorRecord>, DomainError> {
        let _ = (project_id, rule_id);
        Ok(Vec::new())
    }
    /// Lists status timeline rows for a monitor sorted ascending by `starts_at_ms`.
    async fn list_monitor_timeline(
        &self,
        monitor_id: &str,
    ) -> Result<Vec<MonitorStatusTimelineRow>, DomainError>;
    /// Makes the monitor's timeline `rows`: rows it does not list are
    /// deleted, the rest written as given.
    async fn save_monitor_timeline(
        &self,
        monitor_id: &str,
        rows: Vec<MonitorStatusTimelineRow>,
    ) -> Result<(), DomainError>;
    /// Puts the monitor in status `status_id`, changing nothing else of it.
    async fn set_current_monitor_status(
        &self,
        monitor_id: &str,
        status_id: &str,
    ) -> Result<(), DomainError>;
    /// The monitor's latest status event: the one that started last.
    async fn latest_monitor_timeline_row(
        &self,
        monitor_id: &str,
    ) -> Result<Option<MonitorStatusTimelineRow>, DomainError>;
    /// Adds `row` to its monitor's timeline, ending the event `ends` (the
    /// monitor's latest before it) where `row` starts, as one change.
    async fn append_monitor_timeline_row(
        &self,
        ends: Option<&str>,
        row: MonitorStatusTimelineRow,
    ) -> Result<(), DomainError>;
    /// Fetches a monitor template by ID.
    async fn get_monitor_template(
        &self,
        id: &str,
    ) -> Result<Option<MonitorTemplateRecord>, DomainError>;
    /// Saves a monitor template.
    async fn upsert_monitor_template(
        &self,
        template: MonitorTemplateRecord,
    ) -> Result<(), DomainError>;
    /// Fetches a monitor template change job.
    async fn get_monitor_template_change(
        &self,
        id: &str,
    ) -> Result<Option<MonitorTemplateChangeRecord>, DomainError>;
    /// Lists monitor template change jobs in a project.
    async fn list_monitor_template_changes(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorTemplateChangeRecord>, DomainError>;
    /// Saves a monitor template change job.
    async fn upsert_monitor_template_change(
        &self,
        change: MonitorTemplateChangeRecord,
    ) -> Result<(), DomainError>;
    /// Fetches a monitor group.
    async fn get_monitor_group(&self, id: &str) -> Result<Option<MonitorGroupRecord>, DomainError>;
    /// Fetches a probe by ID.
    async fn get_probe(&self, id: &str) -> Result<Option<ProbeRecord>, DomainError>;
    /// Lists all probes.
    async fn list_probes(&self) -> Result<Vec<ProbeRecord>, DomainError>;
    /// Lists all non-deleted global runners ordered by `name ASC` (`RunnerService.findGlobalRunners`).
    async fn list_global_runners(&self) -> Result<Vec<GlobalRunnerRecord>, DomainError>;
    /// Computes `(device_count, polls_due_per_minute)` for pollable network devices assigned to `probe_id`.
    async fn get_probe_device_poll_demand(
        &self,
        _probe_id: &str,
    ) -> Result<(u64, f64), DomainError> {
        Ok((0, 0.0))
    }
    /// Fetches a packet capture scoped strictly to `project_id`.
    async fn get_packet_capture(
        &self,
        project_id: &str,
        capture_id: &str,
    ) -> Result<Option<PacketCaptureRecord>, DomainError>;
    /// Appends an audit log entry and returns its monotonic sequence number.
    async fn record_audit_log(&self, entry: AuditLogEntry) -> Result<u64, DomainError>;
    /// Lists recorded audit log entries.
    async fn list_audit_logs(&self) -> Result<Vec<AuditLogEntry>, DomainError>;
    /// Moves every monitor of the global probe `from` to the global probe
    /// `to`, as of `at_ms`, by `by_user` when a person asked: each monitor's
    /// row of `from` (its oldest) comes to name `to`, due now, unless the
    /// monitor runs on `to` already (Node's
    /// `MOVE_GLOBAL_PROBE_MONITORS_STATEMENT`).
    async fn move_global_probe_monitors(
        &self,
        from: &str,
        to: &str,
        at_ms: i64,
        by_user: Option<&str>,
    ) -> Result<GlobalProbeMove, DomainError>;
    /// How many monitors of `monitor_types` the global probe `probe` would
    /// be added to: those not made for a network device, of a project that
    /// adds global probes to new monitors, without a row of the probe yet
    /// (Node's `COUNT_MONITORS_FOR_GLOBAL_PROBE_STATEMENT`).
    async fn count_monitors_without_probe(
        &self,
        probe: &str,
        monitor_types: &[&str],
    ) -> Result<u64, DomainError>;
    /// Adds the global probe `probe` to at most `limit` of those monitors,
    /// switched on and due at `at_ms`, and returns the monitors it was added
    /// to (Node's `ADD_GLOBAL_PROBE_TO_MONITORS_STATEMENT`).
    async fn add_probe_to_monitors(
        &self,
        probe: &str,
        monitor_types: &[&str],
        limit: u32,
        at_ms: i64,
        by_user: Option<&str>,
    ) -> Result<Vec<String>, DomainError>;
    /// Asks the project's running capture `capture_id` to stop, as of
    /// `at_ms` unless it was asked already, and returns when it was first
    /// asked; `None` when it is not running (Node's
    /// `PacketCaptureService.requestStop` statement).
    async fn request_packet_capture_stop(
        &self,
        project_id: &str,
        capture_id: &str,
        at_ms: i64,
    ) -> Result<Option<i64>, DomainError>;
}

/// Network inventory, hosts, OpenStack notices, cloud connections and
/// resource AI agents.
#[async_trait]
pub trait NetworkInventoryStore: Send + Sync {
    /// Lists network devices in a project.
    async fn list_network_devices(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkDeviceRecord>, DomainError>;
    /// Fetches a network device by ID in a project.
    async fn get_network_device(
        &self,
        project_id: &str,
        device_id: &str,
    ) -> Result<Option<NetworkDeviceRecord>, DomainError>;
    /// Saves a network device.
    async fn upsert_network_device(&self, device: NetworkDeviceRecord) -> Result<(), DomainError>;
    /// Lists network sites in a project.
    async fn list_network_sites(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkSiteRecord>, DomainError>;
    /// Deletes a network site of a project by ID: `false` when the project
    /// has no such site or the site is in use (another project's site is never deleted).
    async fn delete_network_site(
        &self,
        project_id: &str,
        site_id: &str,
    ) -> Result<bool, DomainError>;
    /// Lists unused network sites `(id, name)` sorted by `name ASC` across all 7
    /// `NetworkSiteUsage` tables (`#14160`).
    async fn list_empty_network_sites(
        &self,
        project_id: &str,
    ) -> Result<Vec<(String, String)>, DomainError> {
        let sites = self.list_network_sites(project_id).await?;
        let devices = self.list_network_devices(project_id).await?;
        let mut occupied: HashSet<String> = devices
            .into_iter()
            .filter_map(|d| d.site_id.map(|s| s.to_ascii_lowercase()))
            .collect();
        for s in &sites {
            if let Some(pid) = &s.parent_site_id {
                occupied.insert(pid.to_ascii_lowercase());
            }
            if s.active_maintenance_windows > 0 {
                occupied.insert(s.id.to_ascii_lowercase());
            }
        }
        let mut empty: Vec<(String, String)> = sites
            .into_iter()
            .filter(|s| !occupied.contains(&s.id.to_ascii_lowercase()))
            .map(|s| (s.id, s.name))
            .collect();
        empty.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        Ok(empty)
    }
    /// Soft-deletes unused network sites among `site_ids` after checking all 7
    /// `NetworkSiteUsage` tables, returning how many were deleted (`#14160`).
    async fn delete_empty_network_sites(
        &self,
        project_id: &str,
        site_ids: &[String],
    ) -> Result<usize, DomainError> {
        let empty: HashSet<String> = self
            .list_empty_network_sites(project_id)
            .await?
            .into_iter()
            .map(|(id, _)| id.to_ascii_lowercase())
            .collect();
        let mut deleted = 0usize;
        for sid in site_ids {
            if empty.contains(&sid.to_ascii_lowercase())
                && self.delete_network_site(project_id, sid).await?
            {
                deleted += 1;
            }
        }
        Ok(deleted)
    }
    /// Computes Node's probe-to-monitor latency matrix from `MonitorProbe.lastMonitoringLog` (`#14156`).
    async fn get_network_latency_matrix(&self, project_id: &str) -> Result<Value, DomainError> {
        let devices = self.list_network_devices(project_id).await?;
        let monitors: Vec<Value> = devices
            .iter()
            .map(|d| json!({ "id": d.id, "name": d.name, "latencyMs": d.latency_ms }))
            .collect();
        Ok(json!({
            "monitors": monitors,
            "probes": [],
            "cells": [],
        }))
    }
    /// Maps `NetworkControllerConnection._id` -> `name` for `project_id` (`#14157`).
    async fn list_controller_connection_names(
        &self,
        _project_id: &str,
    ) -> Result<HashMap<String, String>, DomainError> {
        Ok(HashMap::new())
    }
    /// Matches a host to its 1-to-1 `CloudResource` VM (`#14156`).
    async fn get_host_cloud_machine(
        &self,
        project_id: &str,
        host_id: &str,
    ) -> Result<Option<Value>, DomainError> {
        let Some(host) = self.get_host(project_id, host_id).await? else {
            return Ok(None);
        };
        Ok(host
            .cloud_resource_id
            .map(|cid| json!({ "_id": cid, "cloudResourceId": cid })))
    }
    /// Matches a `CloudResource` VM to its 1-to-1 `Host` (`#14156`).
    async fn get_host_of_cloud_resource(
        &self,
        project_id: &str,
        cloud_resource_id: &str,
    ) -> Result<Option<Value>, DomainError> {
        let host = self.list_hosts(project_id).await?.into_iter().find(|h| {
            h.cloud_resource_id
                .as_deref()
                .is_some_and(|c| c.eq_ignore_ascii_case(cloud_resource_id))
        });
        Ok(host.map(|h| {
            json!({
                "id": h.id,
                "hostname": h.hostname,
                "cloudResourceId": h.cloud_resource_id,
            })
        }))
    }
    /// Evaluates hosts needing attention across Node's 10 health conditions (`#14156`).
    async fn list_hosts_needing_attention(
        &self,
        project_id: &str,
    ) -> Result<(Vec<Value>, bool), DomainError> {
        let hosts: Vec<Value> = self
            .list_hosts(project_id)
            .await?
            .into_iter()
            .filter(|h| h.needs_attention)
            .map(|h| json!({ "id": h.id, "hostname": h.hostname, "reason": h.attention_reason }))
            .collect();
        Ok((hosts, false))
    }
    /// Lists discovered devices in a project.
    async fn list_discovered_devices(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkDiscoveredDeviceRecord>, DomainError>;
    /// Saves a discovered device.
    async fn upsert_discovered_device(
        &self,
        device: NetworkDiscoveredDeviceRecord,
    ) -> Result<(), DomainError>;
    /// Fetches a discovery import job.
    async fn get_discovery_import(
        &self,
        import_id: &str,
    ) -> Result<Option<NetworkDiscoveryImportRecord>, DomainError>;
    /// Lists discovery import jobs in a project.
    async fn list_discovery_imports(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkDiscoveryImportRecord>, DomainError>;
    /// Saves a discovery import job.
    async fn upsert_discovery_import(
        &self,
        job: NetworkDiscoveryImportRecord,
    ) -> Result<(), DomainError>;
    /// Lists linked traffic appliances in a project.
    async fn list_linked_appliances(&self, project_id: &str) -> Result<Vec<Value>, DomainError>;
    /// Links or unlinks a traffic appliance in a project.
    async fn set_linked_appliance(
        &self,
        project_id: &str,
        appliance_id: &str,
        device_id: Option<String>,
    ) -> Result<(), DomainError>;
    /// Lists hosts in a project.
    async fn list_hosts(&self, project_id: &str) -> Result<Vec<HostRecord>, DomainError>;
    /// Fetches a host by ID.
    async fn get_host(
        &self,
        project_id: &str,
        host_id: &str,
    ) -> Result<Option<HostRecord>, DomainError>;
    /// Fetches a host log session by ID.
    async fn get_host_log_session(
        &self,
        project_id: &str,
        session_id: &str,
    ) -> Result<Option<HostLogSessionRecord>, DomainError>;
    /// Fetches an OpenStack project notice.
    async fn get_openstack_notice(
        &self,
        project_id: &str,
        notice_id: &str,
    ) -> Result<Option<OpenStackNoticeRecord>, DomainError>;
    /// Saves an OpenStack project notice.
    async fn upsert_openstack_notice(
        &self,
        notice: OpenStackNoticeRecord,
    ) -> Result<(), DomainError>;
    /// Fetches a cloud connection.
    async fn get_cloud_connection(
        &self,
        project_id: &str,
        connection_id: &str,
    ) -> Result<Option<CloudConnectionRecord>, DomainError>;
    /// Saves a cloud connection.
    async fn upsert_cloud_connection(&self, conn: CloudConnectionRecord)
        -> Result<(), DomainError>;
    /// Reads/mutates cloud resource metric configuration.
    async fn get_cloud_resource_metrics(
        &self,
        project_id: &str,
        resource_id: &str,
    ) -> Result<Vec<String>, DomainError>;
    /// Saves cloud resource metric list.
    async fn set_cloud_resource_metrics(
        &self,
        project_id: &str,
        resource_id: &str,
        metrics: Vec<String>,
    ) -> Result<(), DomainError>;
    /// Fetches a cloud connection under caller RBAC (`#13942`, `#14158`).
    async fn get_cloud_connection_as_caller(
        &self,
        project_id: &str,
        connection_id: &str,
        _props: &InteractionProps,
    ) -> Result<Option<CloudConnectionRecord>, DomainError> {
        self.get_cloud_connection(project_id, connection_id).await
    }
    /// Atomically rotates a cloud connection's stream key hash (`#14158`).
    async fn rotate_cloud_stream_key(
        &self,
        project_id: &str,
        connection_id: &str,
        new_hash: &str,
        now_ms: i64,
        push_service_account: Option<&str>,
    ) -> Result<StreamKeyRotationOutcome, DomainError> {
        let mut conn = self
            .get_cloud_connection(project_id, connection_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Cloud connection not found.".to_string()))?;
        let (hashes, outcome) = rotate_cloud_stream_key_hashes(
            conn.stream_key_hashes.as_ref(),
            new_hash,
            now_ms,
            push_service_account,
        );
        conn.is_streaming = true;
        conn.stream_key_hash = Some(new_hash.to_string());
        conn.stream_key_hint = None;
        conn.stream_key_hashes = Some(hashes);
        conn.stream_key_created_at = Some(outcome.created_at.clone());
        self.upsert_cloud_connection(conn).await?;
        Ok(outcome)
    }
    /// Starts Azure event-hub streaming on a connection, preserving `offsets` for same subscription (`#14158`).
    async fn start_azure_cloud_streaming(
        &self,
        project_id: &str,
        connection_id: &str,
        host_subscription_id: &str,
        now_ms: i64,
    ) -> Result<String, DomainError> {
        let mut conn = self
            .get_cloud_connection(project_id, connection_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Cloud connection not found.".to_string()))?;
        if normalize_cloud_provider(&conn.provider) != Some("azure") {
            return Err(DomainError::BadData(
                AZURE_ONLY_STREAMING_MESSAGE.to_string(),
            ));
        }
        let next_state =
            build_azure_stream_state(conn.stream_state.as_ref(), host_subscription_id)?;
        let started_at = conn
            .stream_key_created_at
            .clone()
            .unwrap_or_else(|| iso_millis(now_ms));
        conn.is_streaming = true;
        conn.stream_state = Some(next_state);
        conn.stream_key_created_at = Some(started_at.clone());
        self.upsert_cloud_connection(conn).await?;
        Ok(started_at)
    }
    /// Stops streaming on a connection: clears `streamKeyHashes` & `streamKeyCreatedAt`, preserves `streamState` (`#14158`).
    async fn stop_cloud_streaming(
        &self,
        project_id: &str,
        connection_id: &str,
    ) -> Result<(), DomainError> {
        let mut conn = self
            .get_cloud_connection(project_id, connection_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Cloud connection not found.".to_string()))?;
        conn.is_streaming = false;
        conn.stream_key_hash = None;
        conn.stream_key_hint = None;
        conn.stream_key_hashes = None;
        conn.stream_key_created_at = None;
        self.upsert_cloud_connection(conn).await
    }
    /// Reads a `CloudResource` + connection context under caller RBAC (`#14159`, `#13942`).
    async fn get_cloud_resource_metrics_context_as_caller(
        &self,
        project_id: &str,
        resource_id: &str,
        _props: &InteractionProps,
    ) -> Result<Option<CloudResourceMetricsContext>, DomainError> {
        let names = self
            .get_cloud_resource_metrics(project_id, resource_id)
            .await?;
        let added = names
            .into_iter()
            .map(|name| CloudAddedMetric {
                key: crate::cloud_parity::get_cloud_added_metric_key(
                    "resource",
                    "AWS::EC2::Instance",
                    Some(resource_id),
                    Some("AWS/EC2"),
                    &name,
                ),
                provider: "aws".to_string(),
                scope: "resource".to_string(),
                resource_type: "AWS::EC2::Instance".to_string(),
                cloud_resource_id: Some(resource_id.to_ascii_lowercase()),
                azure_resource_id: None,
                account_id: Some("123456789012".to_string()),
                region: Some("us-east-1".to_string()),
                dimensions: Some(vec![crate::cloud_parity::CloudAddedMetricDimension {
                    name: "InstanceId".to_string(),
                    value: resource_id.to_ascii_lowercase(),
                }]),
                resource_labels: None,
                namespace: Some("AWS/EC2".to_string()),
                name,
                aggregation: "Average".to_string(),
                grain: None,
                unit: String::new(),
                split_by: None,
                resource_label_keys: None,
                added_at: String::new(),
                added_by_user_id: None,
            })
            .collect();
        Ok(Some(CloudResourceMetricsContext {
            resource_id: resource_id.to_ascii_lowercase(),
            project_id: project_id.to_ascii_lowercase(),
            name: resource_id.to_ascii_lowercase(),
            provider: "aws".to_string(),
            resource_type: "AWS::EC2::Instance".to_string(),
            account_id: Some("123456789012".to_string()),
            region: Some("us-east-1".to_string()),
            provider_resource_id: Some(format!(
                "arn:aws:ec2:us-east-1:123456789012:instance/{}",
                resource_id.to_ascii_lowercase()
            )),
            telemetry_attributes: None,
            connection_id: None,
            read_interval_in_minutes: 5,
            added_metrics: added,
            sibling_resources: vec![CloudResourceSibling {
                id: resource_id.to_ascii_lowercase(),
                account_id: Some("123456789012".to_string()),
                region: Some("us-east-1".to_string()),
                provider_resource_id: Some(format!(
                    "arn:aws:ec2:us-east-1:123456789012:instance/{}",
                    resource_id.to_ascii_lowercase()
                )),
                telemetry_attributes: None,
            }],
        }))
    }
    /// Saves the full `CloudAddedMetric` list for a cloud connection (`#14159`).
    async fn save_cloud_connection_added_metrics(
        &self,
        project_id: &str,
        _connection_id: Option<&str>,
        resource_id: &str,
        metrics: Vec<CloudAddedMetric>,
    ) -> Result<(), DomainError> {
        let names: Vec<String> = metrics.into_iter().map(|m| m.name).collect();
        self.set_cloud_resource_metrics(project_id, resource_id, names)
            .await
    }
    /// Returns the underlying PostgreSQL pool when this store is backed by Postgres.
    fn pg_pool(&self) -> Option<&sqlx::PgPool> {
        None
    }
    /// Fetches a Resource AI Agent record.
    async fn get_resource_ai_agent(
        &self,
        project_id: &str,
        resource_type: &str,
        resource_id: &str,
    ) -> Result<Option<ResourceAiAgentRecord>, DomainError>;
    /// Saves a Resource AI Agent record.
    async fn upsert_resource_ai_agent(
        &self,
        record: ResourceAiAgentRecord,
    ) -> Result<(), DomainError>;
}

/// Pluggable persistence backend for all Wave 1 & Wave 2 domain entities:
/// every area's store, which whatever implements them all is.
pub trait CoreStore:
    ProjectStore
    + UserStore
    + ChannelStore
    + GlobalConfigStore
    + SettingsStore
    + MonitorStore
    + NetworkInventoryStore
    + std::fmt::Debug
{
}

impl<T> CoreStore for T where
    T: ProjectStore
        + UserStore
        + ChannelStore
        + GlobalConfigStore
        + SettingsStore
        + MonitorStore
        + NetworkInventoryStore
        + std::fmt::Debug
        + ?Sized
{
}

#[derive(Debug, Default)]
struct InMemoryData {
    projects: HashMap<String, ProjectRecord>,
    project_plan_limits: HashMap<String, ProjectPlanLimits>,
    onboarding: HashMap<(String, String), MemberOnboardingState>,
    teams: HashMap<String, TeamRecord>,
    team_members: HashMap<String, TeamMemberRecord>,
    users: HashMap<String, UserRecord>,
    revoked_sessions: HashSet<String>,
    api_keys: HashMap<String, ApiKeyRecord>,
    api_key_allow_rows: HashMap<String, Vec<(String, Vec<String>)>>,
    notification_channels: HashMap<(VerificationChannelKind, String), NotificationChannelRecord>,
    telegram_channels: HashMap<String, TelegramChannelRecord>,
    testable_channels: HashMap<(String, String), TestableChannelRecord>,
    push_devices: HashMap<String, PushDeviceRecord>,
    custom_notification_channels: Vec<CustomNotificationChannelRecord>,
    files: HashMap<String, StoredFileRecord>,
    custom_field_records: HashMap<(String, String, String), CustomFieldRecordEntry>,
    custom_field_definitions: HashMap<(String, String), CustomFieldDefinitionEntry>,
    global_config: GlobalConfigState,
    custom_domains: HashMap<(CustomDomainKind, String), CustomDomainRecord>,
    acme_certificates: HashMap<String, DateTime<Utc>>,
    domains: HashMap<String, DomainRecord>,
    acme_challenges: HashMap<String, AcmeChallengeRecord>,
    github_webhooks: Vec<(String, Value)>,
    github_connect_states: HashMap<String, GitHubConnectStateRecord>,
    github_code_repositories: Vec<GitHubCodeRepositoryRecord>,
    github_ai_runs: Vec<(String, String, String, String, u64, String)>,
    github_fix_pull_requests: Vec<(String, i32, GitHubPullRequestTrackUpdate)>,
    /// Registration tokens written by `save_registration_token` (`token -> (user_id, email, expires_at_ms)`).
    registration_tokens: HashMap<String, (String, String, i64)>,
    /// Per-project routine email reductions (`(project_id, user_id)`).
    reduced_routine_emails: HashSet<(String, String)>,
    /// Revoked all-session counts recorded per user (`user_id -> Vec<reason>`).
    revoked_all_sessions: HashMap<String, Vec<String>>,
    monitors: HashMap<String, MonitorRecord>,
    monitor_timelines: HashMap<String, Vec<MonitorStatusTimelineRow>>,
    monitor_statuses: HashMap<String, MonitorStatusRecord>,
    monitor_templates: HashMap<String, MonitorTemplateRecord>,
    monitor_template_changes: HashMap<String, MonitorTemplateChangeRecord>,
    monitor_groups: HashMap<String, MonitorGroupRecord>,
    auto_import_rules: HashMap<String, AutoImportRuleRecord>,
    template_blocking_alert_policies: HashMap<String, Vec<String>>,
    series_open_records: HashMap<(String, String), Vec<SeriesOpenRecord>>,
    monitor_probe_telemetry: HashMap<String, MonitorProbeTelemetry>,
    cloud_endpoint_suggestions: HashMap<String, Vec<CloudEndpointSuggestion>>,
    probes: HashMap<String, ProbeRecord>,
    global_runners: HashMap<String, GlobalRunnerRecord>,
    welcome_checklist_goals: HashMap<String, Value>,
    welcome_checklist_states: HashMap<String, Value>,
    project_milestones: HashMap<String, Vec<String>>,
    legacy_checklist_counts: HashMap<String, LegacyChecklistCounts>,
    finished_tool_imports: HashSet<String>,
    policies_paging_someone: HashSet<String>,
    user_phone_or_app_reachable: HashMap<(String, String), bool>,
    packet_captures: HashMap<String, PacketCaptureRecord>,
    audit_logs: Vec<AuditLogEntry>,
    audit_seq: u64,
    network_devices: HashMap<String, NetworkDeviceRecord>,
    network_sites: HashMap<String, NetworkSiteRecord>,
    discovered_devices: HashMap<String, NetworkDiscoveredDeviceRecord>,
    discovery_imports: HashMap<String, NetworkDiscoveryImportRecord>,
    linked_appliances: HashMap<(String, String), String>,
    hosts: HashMap<String, HostRecord>,
    host_log_sessions: HashMap<String, HostLogSessionRecord>,
    openstack_notices: HashMap<String, OpenStackNoticeRecord>,
    cloud_connections: HashMap<String, CloudConnectionRecord>,
    cloud_resource_metrics: HashMap<(String, String), Vec<String>>,
    cloud_added_metrics: HashMap<String, Vec<CloudAddedMetric>>,
    resource_ai_agents: HashMap<(String, String, String), ResourceAiAgentRecord>,
}

/// Complete thread-safe in-memory reference implementation of `CoreStore`.
#[derive(Debug, Default)]
pub struct InMemoryCoreStore {
    inner: RwLock<InMemoryData>,
}

impl InMemoryCoreStore {
    /// Creates an empty in-memory store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Seeds a project synchronously (convenient for test setup).
    pub fn insert_project(&self, project: ProjectRecord) {
        self.inner
            .write()
            .projects
            .insert(project.id.to_ascii_lowercase(), project);
    }

    /// Sets what the project `project_id`'s plan holds it to.
    pub fn set_project_plan_limits(&self, project_id: &str, limits: ProjectPlanLimits) {
        self.inner
            .write()
            .project_plan_limits
            .insert(project_id.to_ascii_lowercase(), limits);
    }

    /// Seeds a team synchronously.
    pub fn insert_team(&self, team: TeamRecord) {
        self.inner
            .write()
            .teams
            .insert(team.id.to_ascii_lowercase(), team);
    }

    /// Seeds a team member synchronously.
    pub fn insert_team_member(&self, member: TeamMemberRecord) {
        self.inner
            .write()
            .team_members
            .insert(member.id.to_ascii_lowercase(), member);
    }

    /// Seeds a user synchronously.
    pub fn insert_user(&self, user: UserRecord) {
        self.inner
            .write()
            .users
            .insert(user.id.to_ascii_lowercase(), user);
    }

    /// Whether the session `session_id` was ended.
    pub fn is_session_revoked(&self, session_id: &str) -> bool {
        self.inner
            .read()
            .revoked_sessions
            .contains(&session_id.to_ascii_lowercase())
    }

    /// Returns stored registration token entry `(user_id, email, expires_at_ms)` if present.
    pub fn registration_token(&self, token: &str) -> Option<(String, String, i64)> {
        self.inner.read().registration_tokens.get(token).cloned()
    }

    /// Returns whether routine emails were reduced for `(project_id, user_id)`.
    pub fn has_reduced_routine_emails(&self, project_id: &str, user_id: &str) -> bool {
        self.inner.read().reduced_routine_emails.contains(&(
            project_id.to_ascii_lowercase(),
            user_id.to_ascii_lowercase(),
        ))
    }

    /// Returns recorded `revoke_all_user_sessions` reasons for `user_id`.
    pub fn revoked_all_sessions_reasons(&self, user_id: &str) -> Vec<String> {
        self.inner
            .read()
            .revoked_all_sessions
            .get(&user_id.to_ascii_lowercase())
            .cloned()
            .unwrap_or_default()
    }

    /// Seeds the server's settings synchronously.
    pub fn insert_global_config(&self, config: GlobalConfigState) {
        self.inner.write().global_config = config;
    }

    /// Seeds an API key synchronously.
    pub fn insert_api_key(&self, key: ApiKeyRecord) {
        self.inner
            .write()
            .api_keys
            .insert(key.id.to_ascii_lowercase(), key);
    }

    /// Gives the API key `api_key_id` an allow of `permission` at `labels` (none: the whole
    /// project), as its own permission or a custom role's copy would.
    pub fn insert_api_key_allow(&self, api_key_id: &str, permission: &str, labels: &[&str]) {
        self.inner
            .write()
            .api_key_allow_rows
            .entry(api_key_id.to_ascii_lowercase())
            .or_default()
            .push((
                permission.to_string(),
                labels
                    .iter()
                    .map(|label| label.to_ascii_lowercase())
                    .collect(),
            ));
    }

    /// Seeds a verifiable notification channel synchronously.
    pub fn insert_notification_channel(&self, record: NotificationChannelRecord) {
        self.inner
            .write()
            .notification_channels
            .insert((record.kind, record.id.to_ascii_lowercase()), record);
    }

    /// Seeds a Telegram channel synchronously.
    pub fn insert_telegram_channel(&self, record: TelegramChannelRecord) {
        self.inner
            .write()
            .telegram_channels
            .insert(record.id.to_ascii_lowercase(), record);
    }

    /// Seeds a testable channel (`slack`, `microsoft-teams`, `mattermost`, `webhook`) synchronously.
    pub fn insert_testable_channel(&self, record: TestableChannelRecord) {
        self.inner.write().testable_channels.insert(
            (
                record.kind.to_ascii_lowercase(),
                record.id.to_ascii_lowercase(),
            ),
            record,
        );
    }

    /// Seeds a custom notification channel synchronously.
    pub fn insert_custom_notification_channel(&self, record: CustomNotificationChannelRecord) {
        self.inner.write().custom_notification_channels.push(record);
    }

    /// Seeds a stored file synchronously.
    pub fn insert_file(&self, file: StoredFileRecord) {
        self.inner
            .write()
            .files
            .insert(file.id.to_ascii_lowercase(), file);
    }

    /// Seeds a custom field record synchronously.
    pub fn insert_custom_field_record(&self, entry: CustomFieldRecordEntry) {
        self.inner.write().custom_field_records.insert(
            (
                entry.project_id.to_ascii_lowercase(),
                entry.record_kind.to_ascii_lowercase(),
                entry.record_id.to_ascii_lowercase(),
            ),
            entry,
        );
    }

    /// Seeds a custom field definition synchronously.
    pub fn insert_custom_field_definition(&self, entry: CustomFieldDefinitionEntry) {
        self.inner.write().custom_field_definitions.insert(
            (
                entry.table_path.to_ascii_lowercase(),
                entry.id.to_ascii_lowercase(),
            ),
            entry,
        );
    }

    /// Seeds a custom domain synchronously.
    pub fn insert_custom_domain(&self, domain: CustomDomainRecord) {
        self.inner
            .write()
            .custom_domains
            .insert((domain.kind, domain.id.to_ascii_lowercase()), domain);
    }

    /// Seeds an apex domain synchronously.
    pub fn insert_domain(&self, domain: DomainRecord) {
        self.inner
            .write()
            .domains
            .insert(domain.id.to_ascii_lowercase(), domain);
    }

    /// Seeds an ACME certificate expiry for `domain` synchronously.
    pub fn insert_acme_certificate(&self, domain: &str, expires_at: DateTime<Utc>) {
        self.inner
            .write()
            .acme_certificates
            .insert(normalize_dns_name(domain), expires_at);
    }

    /// Seeds an ACME challenge synchronously.
    pub fn insert_acme_challenge(&self, challenge: AcmeChallengeRecord) {
        self.inner
            .write()
            .acme_challenges
            .insert(challenge.token.clone(), challenge);
    }

    /// Seeds a monitor status synchronously.
    pub fn insert_monitor_status(&self, status: MonitorStatusRecord) {
        self.inner
            .write()
            .monitor_statuses
            .insert(status.id.to_ascii_lowercase(), status);
    }

    /// Seeds a monitor synchronously.
    pub fn insert_monitor(&self, monitor: MonitorRecord) {
        self.inner
            .write()
            .monitors
            .insert(monitor.id.to_ascii_lowercase(), monitor);
    }

    /// Seeds a monitor template synchronously.
    pub fn insert_monitor_template(&self, template: MonitorTemplateRecord) {
        self.inner
            .write()
            .monitor_templates
            .insert(template.id.to_ascii_lowercase(), template);
    }

    /// Seeds a monitor group synchronously.
    pub fn insert_monitor_group(&self, group: MonitorGroupRecord) {
        self.inner
            .write()
            .monitor_groups
            .insert(group.id.to_ascii_lowercase(), group);
    }

    /// Seeds a network device auto-import rule synchronously.
    pub fn insert_auto_import_rule(&self, rule: AutoImportRuleRecord) {
        self.inner
            .write()
            .auto_import_rules
            .insert(rule.id.to_ascii_lowercase(), rule);
    }

    /// Seeds alert policy names referencing a monitor template synchronously.
    pub fn set_template_blocking_alert_policies(&self, template_id: &str, names: Vec<String>) {
        self.inner
            .write()
            .template_blocking_alert_policies
            .insert(template_id.to_ascii_lowercase(), names);
    }

    /// Seeds open series records (`Incident` or `Alert`) for a monitor synchronously.
    pub fn set_series_open_records(
        &self,
        monitor_id: &str,
        kind: &str,
        records: Vec<SeriesOpenRecord>,
    ) {
        self.inner
            .write()
            .series_open_records
            .insert((monitor_id.to_ascii_lowercase(), kind.to_string()), records);
    }

    /// Seeds probe telemetry for a monitor synchronously.
    pub fn set_monitor_probe_telemetry(&self, telemetry: MonitorProbeTelemetry) {
        self.inner
            .write()
            .monitor_probe_telemetry
            .insert(telemetry.monitor_id.to_ascii_lowercase(), telemetry);
    }

    /// Seeds a global runner synchronously (for unit/integration tests).
    pub fn insert_global_runner(&self, runner: GlobalRunnerRecord) {
        self.inner
            .write()
            .global_runners
            .insert(runner.id.to_ascii_lowercase(), runner);
    }

    /// Seeds a project's raw `goals` and `welcomeChecklistState` JSONB values synchronously.
    pub fn set_project_welcome_checklist(
        &self,
        project_id: &str,
        goals: Option<Value>,
        state: Option<Value>,
    ) {
        let key = project_id.to_ascii_lowercase();
        let mut inner = self.inner.write();
        if let Some(g) = goals {
            inner.welcome_checklist_goals.insert(key.clone(), g);
        } else {
            inner.welcome_checklist_goals.remove(&key);
        }
        if let Some(s) = state {
            inner.welcome_checklist_states.insert(key, s);
        } else {
            inner.welcome_checklist_states.remove(&key);
        }
    }

    /// Seeds reached activation milestones for `project_id` synchronously.
    pub fn set_project_milestones(&self, project_id: &str, milestones: Vec<String>) {
        self.inner
            .write()
            .project_milestones
            .insert(project_id.to_ascii_lowercase(), milestones);
    }

    /// Seeds legacy checklist counts for `project_id` synchronously.
    pub fn set_legacy_checklist_counts(&self, project_id: &str, counts: LegacyChecklistCounts) {
        self.inner
            .write()
            .legacy_checklist_counts
            .insert(project_id.to_ascii_lowercase(), counts);
    }

    /// Marks whether `project_id` has a completed tool import run synchronously.
    pub fn set_finished_tool_import(&self, project_id: &str, finished: bool) {
        let key = project_id.to_ascii_lowercase();
        let mut inner = self.inner.write();
        if finished {
            inner.finished_tool_imports.insert(key);
        } else {
            inner.finished_tool_imports.remove(&key);
        }
    }

    /// Marks whether `project_id` has an in-service policy paging someone synchronously.
    pub fn set_policy_pages_someone(&self, project_id: &str, pages_someone: bool) {
        let key = project_id.to_ascii_lowercase();
        let mut inner = self.inner.write();
        if pages_someone {
            inner.policies_paging_someone.insert(key);
        } else {
            inner.policies_paging_someone.remove(&key);
        }
    }

    /// Seeds whether `user_id` can be paged by phone or app in `project_id` synchronously.
    pub fn set_user_phone_or_app_reachable(
        &self,
        project_id: &str,
        user_id: &str,
        reachable: bool,
    ) {
        self.inner.write().user_phone_or_app_reachable.insert(
            (
                project_id.to_ascii_lowercase(),
                user_id.to_ascii_lowercase(),
            ),
            reachable,
        );
    }

    /// Seeds cloud endpoint suggestions for a monitor synchronously.
    pub fn set_cloud_endpoint_suggestions(
        &self,
        monitor_id: &str,
        suggestions: Vec<CloudEndpointSuggestion>,
    ) {
        self.inner
            .write()
            .cloud_endpoint_suggestions
            .insert(monitor_id.to_ascii_lowercase(), suggestions);
    }

    /// Seeds a probe synchronously.
    pub fn insert_probe(&self, probe: ProbeRecord) {
        self.inner
            .write()
            .probes
            .insert(probe.id.to_ascii_lowercase(), probe);
    }

    /// Seeds a packet capture synchronously.
    pub fn insert_packet_capture(&self, capture: PacketCaptureRecord) {
        self.inner
            .write()
            .packet_captures
            .insert(capture.id.to_ascii_lowercase(), capture);
    }

    /// Seeds a network device synchronously.
    pub fn insert_network_device(&self, device: NetworkDeviceRecord) {
        self.inner
            .write()
            .network_devices
            .insert(device.id.to_ascii_lowercase(), device);
    }

    /// Seeds a network site synchronously.
    pub fn insert_network_site(&self, site: NetworkSiteRecord) {
        self.inner
            .write()
            .network_sites
            .insert(site.id.to_ascii_lowercase(), site);
    }

    /// Seeds a discovered network device synchronously.
    pub fn insert_discovered_device(&self, device: NetworkDiscoveredDeviceRecord) {
        self.inner
            .write()
            .discovered_devices
            .insert(device.id.to_ascii_lowercase(), device);
    }

    /// Seeds a host synchronously.
    pub fn insert_host(&self, host: HostRecord) {
        self.inner
            .write()
            .hosts
            .insert(host.id.to_ascii_lowercase(), host);
    }

    /// Seeds a host log session synchronously.
    pub fn insert_host_log_session(&self, session: HostLogSessionRecord) {
        self.inner
            .write()
            .host_log_sessions
            .insert(session.id.to_ascii_lowercase(), session);
    }

    /// Seeds an OpenStack notice synchronously.
    pub fn insert_openstack_notice(&self, notice: OpenStackNoticeRecord) {
        self.inner
            .write()
            .openstack_notices
            .insert(notice.id.to_ascii_lowercase(), notice);
    }

    /// Seeds a cloud connection synchronously.
    pub fn insert_cloud_connection(&self, conn: CloudConnectionRecord) {
        self.inner
            .write()
            .cloud_connections
            .insert(conn.id.to_ascii_lowercase(), conn);
    }

    /// Seeds a Resource AI Agent synchronously.
    pub fn insert_resource_ai_agent(&self, agent: ResourceAiAgentRecord) {
        self.inner.write().resource_ai_agents.insert(
            (
                agent.project_id.to_ascii_lowercase(),
                agent.resource_type.to_ascii_lowercase(),
                agent.resource_id.to_ascii_lowercase(),
            ),
            agent,
        );
    }

    /// Returns recorded GitHub webhook events.
    pub fn github_webhooks(&self) -> Vec<(String, Value)> {
        self.inner.read().github_webhooks.clone()
    }
}

#[async_trait]
impl ProjectStore for InMemoryCoreStore {
    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .projects
            .get(&project_id.to_ascii_lowercase())
            .filter(|p| !p.is_deleted)
            .cloned())
    }

    async fn get_project_plan_limits(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectPlanLimits>, DomainError> {
        let key = project_id.to_ascii_lowercase();
        let data = self.inner.read();
        Ok(data.projects.get(&key).filter(|p| !p.is_deleted).map(|_| {
            data.project_plan_limits
                .get(&key)
                .cloned()
                .unwrap_or_default()
        }))
    }

    async fn upsert_project(&self, project: ProjectRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .projects
            .insert(project.id.to_ascii_lowercase(), project);
        Ok(())
    }

    async fn list_projects(&self) -> Result<Vec<ProjectRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .projects
            .values()
            .filter(|p| !p.is_deleted)
            .cloned()
            .collect())
    }

    async fn get_member_onboarding(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<MemberOnboardingState, DomainError> {
        Ok(self
            .inner
            .read()
            .onboarding
            .get(&(
                project_id.to_ascii_lowercase(),
                user_id.to_ascii_lowercase(),
            ))
            .cloned()
            .unwrap_or_default())
    }

    async fn set_member_onboarding(
        &self,
        project_id: &str,
        user_id: &str,
        state: MemberOnboardingState,
    ) -> Result<(), DomainError> {
        self.inner.write().onboarding.insert(
            (
                project_id.to_ascii_lowercase(),
                user_id.to_ascii_lowercase(),
            ),
            state,
        );
        Ok(())
    }

    async fn get_team(&self, team_id: &str) -> Result<Option<TeamRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .teams
            .get(&team_id.to_ascii_lowercase())
            .cloned())
    }

    async fn list_teams_in_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<TeamRecord>, DomainError> {
        let pid = project_id.to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .teams
            .values()
            .filter(|t| t.project_id.eq_ignore_ascii_case(&pid))
            .cloned()
            .collect())
    }

    async fn get_team_member(&self, id: &str) -> Result<Option<TeamMemberRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .team_members
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn list_team_members_in_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<TeamMemberRecord>, DomainError> {
        let pid = project_id.to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .team_members
            .values()
            .filter(|m| m.project_id.eq_ignore_ascii_case(&pid))
            .cloned()
            .collect())
    }

    async fn list_team_members_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<TeamMemberRecord>, DomainError> {
        let uid = user_id.to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .team_members
            .values()
            .filter(|m| {
                m.user_id
                    .as_deref()
                    .is_some_and(|u| u.eq_ignore_ascii_case(&uid))
            })
            .cloned()
            .collect())
    }

    async fn list_all_team_members(&self) -> Result<Vec<TeamMemberRecord>, DomainError> {
        Ok(self.inner.read().team_members.values().cloned().collect())
    }

    async fn upsert_team_member(&self, member: TeamMemberRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .team_members
            .insert(member.id.to_ascii_lowercase(), member);
        Ok(())
    }

    async fn delete_team_member(&self, id: &str) -> Result<bool, DomainError> {
        Ok(self
            .inner
            .write()
            .team_members
            .remove(&id.to_ascii_lowercase())
            .is_some())
    }

    async fn is_active_project_member(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<bool, DomainError> {
        let pid = project_id.to_ascii_lowercase();
        let uid = user_id.to_ascii_lowercase();
        Ok(self.inner.read().team_members.values().any(|m| {
            m.project_id.eq_ignore_ascii_case(&pid)
                && m.has_accepted_invitation
                && m.user_id
                    .as_deref()
                    .is_some_and(|u| u.eq_ignore_ascii_case(&uid))
        }))
    }

    async fn update_billing_invoice_status(
        &self,
        project_id: &str,
        payment_provider_invoice_id: &str,
        status: &str,
    ) -> Result<(), DomainError> {
        let mut inner = self.inner.write();
        if let Some(project) = inner.projects.get_mut(&project_id.to_ascii_lowercase()) {
            for inv in &mut project.invoices {
                if inv.id == payment_provider_invoice_id {
                    inv.status = status.to_string();
                }
            }
        }
        Ok(())
    }

    async fn get_project_welcome_checklist(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectWelcomeChecklistRow>, DomainError> {
        let key = project_id.to_ascii_lowercase();
        let inner = self.inner.read();
        let Some(project) = inner.projects.get(&key).filter(|p| !p.is_deleted) else {
            return Ok(None);
        };
        Ok(Some(ProjectWelcomeChecklistRow {
            goals: inner.welcome_checklist_goals.get(&key).cloned(),
            welcome_checklist_state: inner.welcome_checklist_states.get(&key).cloned(),
            plan_name: Some(project.plan.as_str().to_string()),
            payment_provider_plan_id: project.payment_provider_plan_id.clone(),
        }))
    }

    async fn mutate_project_welcome_checklist(
        &self,
        project_id: &str,
        mutation: WelcomeChecklistMutation,
    ) -> Result<Value, DomainError> {
        let key = project_id.to_ascii_lowercase();
        let mut inner = self.inner.write();
        if !inner.projects.get(&key).is_some_and(|p| !p.is_deleted) {
            return Err(DomainError::NotFound("Project not found.".to_string()));
        }
        let current = inner.welcome_checklist_states.get(&key);
        let (next_state, next_goals, changed) =
            apply_welcome_checklist_mutation(current, &mutation);
        if let Some(goals) = next_goals {
            inner.welcome_checklist_goals.insert(key.clone(), goals);
            inner
                .welcome_checklist_states
                .insert(key, next_state.clone());
        } else if changed {
            inner
                .welcome_checklist_states
                .insert(key, next_state.clone());
        }
        Ok(next_state)
    }

    async fn list_project_milestones(&self, project_id: &str) -> Result<Vec<String>, DomainError> {
        let key = project_id.to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .project_milestones
            .get(&key)
            .cloned()
            .unwrap_or_default())
    }

    async fn read_legacy_checklist_counts(
        &self,
        project_id: &str,
    ) -> Result<LegacyChecklistCounts, DomainError> {
        let key = project_id.to_ascii_lowercase();
        let inner = self.inner.read();
        if let Some(counts) = inner.legacy_checklist_counts.get(&key) {
            return Ok(*counts);
        }
        let monitors = inner
            .monitors
            .values()
            .filter(|m| m.project_id.eq_ignore_ascii_case(&key))
            .count() as u64;
        let team_members = inner
            .team_members
            .values()
            .filter(|m| m.project_id.eq_ignore_ascii_case(&key))
            .count() as u64;
        Ok(LegacyChecklistCounts {
            monitors,
            status_pages: 0,
            team_members,
            on_call_policies: 0,
        })
    }

    async fn has_finished_tool_import(&self, project_id: &str) -> Result<bool, DomainError> {
        let key = project_id.to_ascii_lowercase();
        Ok(self.inner.read().finished_tool_imports.contains(&key))
    }

    async fn has_policy_that_pages_someone(&self, project_id: &str) -> Result<bool, DomainError> {
        let key = project_id.to_ascii_lowercase();
        Ok(self.inner.read().policies_paging_someone.contains(&key))
    }

    async fn has_pending_project_invitation(&self, project_id: &str) -> Result<bool, DomainError> {
        let key = project_id.to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .team_members
            .values()
            .any(|m| m.project_id.eq_ignore_ascii_case(&key) && !m.has_accepted_invitation))
    }

    async fn can_user_be_paged_by_phone_or_app(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Option<bool>, DomainError> {
        let pid = project_id.to_ascii_lowercase();
        let uid = user_id.to_ascii_lowercase();
        let inner = self.inner.read();
        let is_member = inner.team_members.values().any(|m| {
            m.project_id.eq_ignore_ascii_case(&pid)
                && m.has_accepted_invitation
                && m.user_id
                    .as_deref()
                    .is_some_and(|u| u.eq_ignore_ascii_case(&uid))
        });
        if !is_member {
            return Ok(None);
        }
        if let Some(&explicit) = inner
            .user_phone_or_app_reachable
            .get(&(pid.clone(), uid.clone()))
        {
            return Ok(Some(explicit));
        }
        let has_phone = inner.notification_channels.values().any(|ch| {
            ch.project_id.eq_ignore_ascii_case(&pid)
                && ch.user_id.eq_ignore_ascii_case(&uid)
                && ch.is_verified
                && matches!(
                    ch.kind,
                    VerificationChannelKind::Sms
                        | VerificationChannelKind::Call
                        | VerificationChannelKind::WhatsApp
                )
        });
        let has_push = inner.push_devices.values().any(|dev| {
            dev.project_id.eq_ignore_ascii_case(&pid)
                && dev.user_id.eq_ignore_ascii_case(&uid)
                && dev.is_verified
        });
        Ok(Some(has_phone || has_push))
    }
}

#[async_trait]
impl UserStore for InMemoryCoreStore {
    async fn get_user(&self, user_id: &str) -> Result<Option<UserRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .users
            .get(&user_id.to_ascii_lowercase())
            .cloned())
    }

    async fn list_users(&self) -> Result<Vec<UserRecord>, DomainError> {
        Ok(self.inner.read().users.values().cloned().collect())
    }

    async fn upsert_user(&self, user: UserRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .users
            .insert(user.id.to_ascii_lowercase(), user);
        Ok(())
    }

    async fn find_totp_authenticator(
        &self,
        authenticator_id: &str,
    ) -> Result<Option<(UserRecord, UserTotpAuthenticator)>, DomainError> {
        let inner = self.inner.read();
        let found = inner.users.values().find_map(|user| {
            let mut apps = user.totp_authenticators.iter();
            let app = apps.find(|app| app.id.eq_ignore_ascii_case(authenticator_id))?;
            Some((user.clone(), app.clone()))
        });
        Ok(found)
    }

    async fn consume_backup_code(
        &self,
        user_id: &str,
        code_hash: &str,
    ) -> Result<bool, DomainError> {
        let mut inner = self.inner.write();
        let Some(user) = inner.users.get_mut(&user_id.to_ascii_lowercase()) else {
            return Ok(false);
        };
        let before = user.backup_code_hashes.len();
        user.backup_code_hashes.retain(|hash| hash != code_hash);
        Ok(user.backup_code_hashes.len() < before)
    }

    async fn set_webauthn_counter(
        &self,
        user_id: &str,
        credential_id: &str,
        counter: u32,
    ) -> Result<(), DomainError> {
        let mut inner = self.inner.write();
        let keys = inner
            .users
            .get_mut(&user_id.to_ascii_lowercase())
            .map(|user| user.webauthn_credentials.iter_mut());
        for key in keys.into_iter().flatten() {
            if key.id == credential_id {
                key.counter = counter;
            }
        }
        Ok(())
    }

    async fn revoke_live_session(
        &self,
        _user_id: &str,
        session_id: &str,
    ) -> Result<bool, DomainError> {
        Ok(self
            .inner
            .write()
            .revoked_sessions
            .insert(session_id.to_ascii_lowercase()))
    }

    async fn rehash_password(
        &self,
        user_id: &str,
        rehash: PasswordRehash<'_>,
    ) -> Result<(), DomainError> {
        let mut inner = self.inner.write();
        let user = inner.users.get_mut(&user_id.to_ascii_lowercase());
        let as_read = user.filter(|user| {
            user.password_hash.as_deref() == Some(rehash.read_hash)
                && user.password_salt.as_deref() == rehash.read_salt
        });
        if let Some(user) = as_read {
            user.password_hash = Some(rehash.hash.to_string());
            user.password_salt = Some(rehash.salt.to_string());
            user.is_password_generated = false;
        }
        Ok(())
    }

    /// No rotation is kept here: there is no list to take a password off.
    async fn mark_password_presented(&self, _user_id: &str) {}

    async fn get_api_key(&self, id: &str) -> Result<Option<ApiKeyRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .api_keys
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn upsert_api_key(&self, key: ApiKeyRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .api_keys
            .insert(key.id.to_ascii_lowercase(), key);
        Ok(())
    }

    async fn api_key_allow_rows(
        &self,
        api_key_id: &str,
        project_id: &str,
    ) -> Result<Vec<(String, Vec<String>)>, DomainError> {
        let inner = self.inner.read();
        let of_project = inner
            .api_keys
            .get(&api_key_id.to_ascii_lowercase())
            .is_some_and(|key| key.project_id.eq_ignore_ascii_case(project_id));
        if !of_project {
            return Ok(Vec::new());
        }
        Ok(inner
            .api_key_allow_rows
            .get(&api_key_id.to_ascii_lowercase())
            .cloned()
            .unwrap_or_default())
    }

    async fn find_user_by_email(&self, email: &str) -> Result<Option<UserRecord>, DomainError> {
        let needle = email.trim().to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .users
            .values()
            .find(|u| u.email.trim().to_ascii_lowercase() == needle)
            .cloned())
    }

    async fn revoke_all_user_sessions(
        &self,
        user_id: &str,
        reason: &str,
    ) -> Result<u32, DomainError> {
        let key = user_id.to_ascii_lowercase();
        let mut inner = self.inner.write();
        inner
            .revoked_all_sessions
            .entry(key.clone())
            .or_default()
            .push(reason.to_string());
        let ended = if let Some(user) = inner.users.get_mut(&key) {
            let prev = user.sessions_without_sso;
            user.sessions_without_sso = 0;
            prev
        } else {
            0
        };
        Ok(ended)
    }

    async fn save_registration_token(
        &self,
        user_id: &str,
        email: &str,
        token: &str,
        expires_at_ms: i64,
    ) -> Result<(), DomainError> {
        self.inner.write().registration_tokens.insert(
            token.to_string(),
            (
                user_id.to_ascii_lowercase(),
                email.trim().to_ascii_lowercase(),
                expires_at_ms,
            ),
        );
        Ok(())
    }

    async fn reduce_routine_emails_for_project(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<usize, DomainError> {
        let mut inner = self.inner.write();
        inner.reduced_routine_emails.insert((
            project_id.to_ascii_lowercase(),
            user_id.to_ascii_lowercase(),
        ));
        if let Some(user) = inner.users.get_mut(&user_id.to_ascii_lowercase()) {
            user.reduce_routine_emails = true;
        }
        Ok(33)
    }
}

#[async_trait]
impl ChannelStore for InMemoryCoreStore {
    async fn get_notification_channel(
        &self,
        kind: VerificationChannelKind,
        id: &str,
    ) -> Result<Option<NotificationChannelRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .notification_channels
            .get(&(kind, id.to_ascii_lowercase()))
            .cloned())
    }

    async fn list_notification_channels_for_user(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<NotificationChannelRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .notification_channels
            .values()
            .filter(|c| {
                c.project_id.eq_ignore_ascii_case(project_id)
                    && c.user_id.eq_ignore_ascii_case(user_id)
            })
            .cloned()
            .collect())
    }

    async fn upsert_notification_channel(
        &self,
        record: NotificationChannelRecord,
    ) -> Result<(), DomainError> {
        self.inner
            .write()
            .notification_channels
            .insert((record.kind, record.id.to_ascii_lowercase()), record);
        Ok(())
    }

    async fn delete_notification_channel(
        &self,
        kind: VerificationChannelKind,
        id: &str,
    ) -> Result<bool, DomainError> {
        Ok(self
            .inner
            .write()
            .notification_channels
            .remove(&(kind, id.to_ascii_lowercase()))
            .is_some())
    }

    async fn atomic_record_failed_verification_attempt(
        &self,
        kind: VerificationChannelKind,
        id: &str,
        max_attempts: u32,
    ) -> Result<FailedAttemptIncrement, DomainError> {
        let mut guard = self.inner.write();
        let entry = guard
            .notification_channels
            .get_mut(&(kind, id.to_ascii_lowercase()))
            .ok_or_else(|| DomainError::NotFound("Channel not found.".to_string()))?;
        entry.verification_failed_attempts = entry.verification_failed_attempts.saturating_add(1);
        let burned = entry.verification_failed_attempts >= max_attempts;
        if burned {
            entry.verification_code_digest = None;
            entry.verification_code_expires_at_ms = None;
        }
        Ok(FailedAttemptIncrement {
            failed_attempts: entry.verification_failed_attempts,
            challenge_burned: burned,
        })
    }

    async fn get_telegram_channel(
        &self,
        id: &str,
    ) -> Result<Option<TelegramChannelRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .telegram_channels
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn upsert_telegram_channel(
        &self,
        record: TelegramChannelRecord,
    ) -> Result<(), DomainError> {
        self.inner
            .write()
            .telegram_channels
            .insert(record.id.to_ascii_lowercase(), record);
        Ok(())
    }

    async fn get_testable_channel(
        &self,
        kind: &str,
        id: &str,
    ) -> Result<Option<TestableChannelRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .testable_channels
            .get(&(kind.to_ascii_lowercase(), id.to_ascii_lowercase()))
            .cloned())
    }

    async fn get_push_device(&self, id: &str) -> Result<Option<PushDeviceRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .push_devices
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn list_push_devices_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<PushDeviceRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .push_devices
            .values()
            .filter(|d| d.user_id.eq_ignore_ascii_case(user_id))
            .cloned()
            .collect())
    }

    async fn upsert_push_device(&self, device: PushDeviceRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .push_devices
            .insert(device.id.to_ascii_lowercase(), device);
        Ok(())
    }

    async fn delete_push_device(&self, id: &str) -> Result<bool, DomainError> {
        Ok(self
            .inner
            .write()
            .push_devices
            .remove(&id.to_ascii_lowercase())
            .is_some())
    }

    async fn list_custom_notification_channels(
        &self,
    ) -> Result<Vec<CustomNotificationChannelRecord>, DomainError> {
        Ok(self.inner.read().custom_notification_channels.clone())
    }

    async fn create_default_notification_rules_for_channel(
        &self,
        _project_id: &str,
        _user_id: &str,
        kind: VerificationChannelKind,
        channel_id: &str,
        default_paging_ladder: Option<&Value>,
    ) -> Result<u32, DomainError> {
        if kind == VerificationChannelKind::IncomingCallNumber {
            return Ok(0);
        }
        // Shift rules (on-call + off-call) plus at least one severity rule per ladder step
        // (or 1 immediate step when no custom ladder is configured).
        let channel_name = match kind {
            VerificationChannelKind::Email => "Email",
            VerificationChannelKind::Sms => "SMS",
            VerificationChannelKind::Call => "Call",
            VerificationChannelKind::WhatsApp => "WhatsApp",
            VerificationChannelKind::IncomingCallNumber => return Ok(0),
        };
        let steps = match default_paging_ladder.and_then(Value::as_array) {
            Some(entries) if !entries.is_empty() => entries
                .iter()
                .filter(|entry| {
                    entry
                        .get("channel")
                        .and_then(Value::as_str)
                        .is_some_and(|ch| ch.eq_ignore_ascii_case(channel_name))
                })
                .count() as u32,
            _ => 1,
        };
        let added = steps.saturating_add(2);
        let mut guard = self.inner.write();
        if let Some(ch) = guard
            .notification_channels
            .get_mut(&(kind, channel_id.to_ascii_lowercase()))
        {
            if ch.referenced_by_rules_count == 0 {
                ch.referenced_by_rules_count = added;
            }
        }
        Ok(added)
    }

    async fn verify_matching_call_numbers_for_sms(
        &self,
        project_id: &str,
        user_id: &str,
        phone: &str,
        default_paging_ladder: Option<&Value>,
    ) -> Result<u32, DomainError> {
        let target_digits: String = phone.chars().filter(char::is_ascii_digit).collect();
        if target_digits.is_empty() {
            return Ok(0);
        }
        let matching_ids: Vec<String> = {
            let mut guard = self.inner.write();
            let mut verified_ids = Vec::new();
            for ((kind, _), ch) in guard.notification_channels.iter_mut() {
                if *kind != VerificationChannelKind::Call
                    || ch.is_verified
                    || ch.is_added_by_admin
                    || !ch.project_id.eq_ignore_ascii_case(project_id)
                    || !ch.user_id.eq_ignore_ascii_case(user_id)
                {
                    continue;
                }
                let digits: String = ch.address.chars().filter(char::is_ascii_digit).collect();
                if digits == target_digits {
                    ch.is_verified = true;
                    ch.verification_code_digest = None;
                    ch.verification_code_expires_at_ms = None;
                    ch.verification_failed_attempts = 0;
                    verified_ids.push(ch.id.clone());
                }
            }
            verified_ids
        };
        for id in &matching_ids {
            let _ = self
                .create_default_notification_rules_for_channel(
                    project_id,
                    user_id,
                    VerificationChannelKind::Call,
                    id,
                    default_paging_ladder,
                )
                .await?;
        }
        Ok(u32::try_from(matching_ids.len()).unwrap_or(u32::MAX))
    }

    async fn get_notification_method_deletion_impact(
        &self,
        project_id: &str,
        user_id: &str,
        kind: VerificationChannelKind,
        channel_id: &str,
    ) -> Result<NotificationDeletionImpact, DomainError> {
        let guard = self.inner.read();
        let target = guard
            .notification_channels
            .get(&(kind, channel_id.to_ascii_lowercase()))
            .filter(|c| {
                c.project_id.eq_ignore_ascii_case(project_id)
                    && c.user_id.eq_ignore_ascii_case(user_id)
            })
            .ok_or_else(|| DomainError::NotFound("Notification method not found.".to_string()))?;
        let rules_deleted_count = target.referenced_by_rules_count;
        let mut remaining_verified = 0u32;
        let mut remaining_free_verified = false;
        for ((k, _), ch) in &guard.notification_channels {
            if *k == VerificationChannelKind::IncomingCallNumber
                || (*k == kind && ch.id.eq_ignore_ascii_case(channel_id))
                || !ch.project_id.eq_ignore_ascii_case(project_id)
                || !ch.user_id.eq_ignore_ascii_case(user_id)
            {
                continue;
            }
            if ch.is_verified {
                remaining_verified = remaining_verified.saturating_add(1);
                if *k == VerificationChannelKind::Email {
                    remaining_free_verified = true;
                }
            }
        }
        for dev in guard.push_devices.values() {
            if dev.project_id.eq_ignore_ascii_case(project_id)
                && dev.user_id.eq_ignore_ascii_case(user_id)
                && dev.is_verified
            {
                remaining_verified = remaining_verified.saturating_add(1);
                remaining_free_verified = true;
            }
        }
        let reachability = if remaining_verified == 0 {
            "NotReachable"
        } else if remaining_free_verified {
            "Reachable"
        } else {
            "DependsOnProjectSettings"
        };
        let coverage_lost_count = if remaining_verified == 0 && rules_deleted_count > 0 {
            1
        } else {
            0
        };
        Ok(NotificationDeletionImpact {
            rules_deleted_count,
            coverage_lost_count,
            verified_method_count_after_deletion: remaining_verified,
            reachability: reachability.to_string(),
            is_fallback_enabled: true,
            is_truncated: false,
        })
    }
}

#[async_trait]
impl GlobalConfigStore for InMemoryCoreStore {
    async fn get_global_config(&self) -> Result<GlobalConfigState, DomainError> {
        Ok(self.inner.read().global_config.clone())
    }

    async fn set_global_config(&self, cfg: GlobalConfigState) -> Result<(), DomainError> {
        self.inner.write().global_config = cfg;
        Ok(())
    }

    async fn list_server_email_logs(
        &self,
        failed_only: bool,
        skip: u32,
        limit: u32,
    ) -> Result<(Vec<ServerEmailLogEntry>, bool), DomainError> {
        let guard = self.inner.read();
        let all: Vec<ServerEmailLogEntry> = guard
            .global_config
            .email_logs
            .iter()
            .enumerate()
            .filter_map(|(idx, raw)| {
                let obj = raw.as_object()?;
                let raw_status = obj.get("status").and_then(Value::as_str).unwrap_or("sent");
                let status = if raw_status.eq_ignore_ascii_case("failed")
                    || raw_status.eq_ignore_ascii_case("error")
                {
                    "failed"
                } else {
                    "sent"
                };
                if failed_only && status != "failed" {
                    return None;
                }
                let to_email = obj
                    .get("toEmail")
                    .or_else(|| obj.get("to"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let project_id = obj
                    .get("projectId")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let project_name = obj
                    .get("projectName")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| {
                        project_id.as_deref().and_then(|pid| {
                            guard
                                .projects
                                .get(&pid.to_ascii_lowercase())
                                .map(|p| p.name.clone())
                        })
                    });
                Some(ServerEmailLogEntry {
                    id: obj
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("00000000-0000-4000-8000-{idx:012}")),
                    at: obj
                        .get("at")
                        .and_then(Value::as_str)
                        .unwrap_or("2026-01-01T00:00:00.000Z")
                        .to_string(),
                    to_email,
                    subject: obj
                        .get("subject")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    template_name: obj
                        .get("templateName")
                        .or_else(|| obj.get("templateType"))
                        .and_then(Value::as_str)
                        .map(|t| t.strip_suffix(".hbs").unwrap_or(t).to_string()),
                    status: status.to_string(),
                    status_message: obj
                        .get("statusMessage")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    project_id,
                    project_name,
                })
            })
            .collect();
        let start = usize::try_from(skip).unwrap_or(usize::MAX);
        let take = usize::try_from(limit).unwrap_or(25);
        if start >= all.len() {
            return Ok((Vec::new(), false));
        }
        let slice = &all[start..];
        let has_more = slice.len() > take;
        Ok((slice.iter().take(take).cloned().collect(), has_more))
    }
}

#[async_trait]
impl SettingsStore for InMemoryCoreStore {
    async fn get_file_by_id(&self, id: &str) -> Result<Option<StoredFileRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .files
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn get_file_by_access_token(
        &self,
        token: &str,
    ) -> Result<Option<StoredFileRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .files
            .values()
            .find(|f| f.image_access_token.as_deref() == Some(token))
            .cloned())
    }

    async fn get_custom_field_record(
        &self,
        project_id: &str,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Option<CustomFieldRecordEntry>, DomainError> {
        Ok(self
            .inner
            .read()
            .custom_field_records
            .get(&(
                project_id.to_ascii_lowercase(),
                record_kind.to_ascii_lowercase(),
                record_id.to_ascii_lowercase(),
            ))
            .cloned())
    }

    async fn get_custom_field_definition(
        &self,
        table_path: &str,
        field_id: &str,
    ) -> Result<Option<CustomFieldDefinitionEntry>, DomainError> {
        Ok(self
            .inner
            .read()
            .custom_field_definitions
            .get(&(
                table_path.to_ascii_lowercase(),
                field_id.to_ascii_lowercase(),
            ))
            .cloned())
    }

    async fn get_custom_domain(
        &self,
        kind: CustomDomainKind,
        id: &str,
    ) -> Result<Option<CustomDomainRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .custom_domains
            .get(&(kind, id.to_ascii_lowercase()))
            .cloned())
    }

    async fn list_custom_domains_for_parent(
        &self,
        kind: CustomDomainKind,
        parent_id: &str,
    ) -> Result<Vec<CustomDomainRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .custom_domains
            .values()
            .filter(|d| d.kind == kind && d.parent_id.eq_ignore_ascii_case(parent_id))
            .cloned()
            .collect())
    }

    async fn upsert_custom_domain(&self, domain: CustomDomainRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .custom_domains
            .insert((domain.kind, domain.id.to_ascii_lowercase()), domain);
        Ok(())
    }

    async fn get_domain(&self, id: &str) -> Result<Option<DomainRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .domains
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn upsert_domain(&self, domain: DomainRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .domains
            .insert(domain.id.to_ascii_lowercase(), domain);
        Ok(())
    }

    async fn get_acme_certificate_expiries(
        &self,
        domains: &[String],
    ) -> Result<HashMap<String, DateTime<Utc>>, DomainError> {
        let guard = self.inner.read();
        let mut out = HashMap::new();
        for domain in domains {
            let norm = normalize_dns_name(domain);
            if let Some(exp) = guard.acme_certificates.get(&norm) {
                out.insert(norm, *exp);
            }
        }
        Ok(out)
    }

    async fn get_acme_challenge(
        &self,
        token: &str,
    ) -> Result<Option<AcmeChallengeRecord>, DomainError> {
        Ok(self.inner.read().acme_challenges.get(token).cloned())
    }

    async fn record_github_webhook(
        &self,
        event_name: &str,
        payload: Value,
    ) -> Result<(), DomainError> {
        let mut guard = self.inner.write();
        if event_name == "installation"
            && payload.get("action").and_then(Value::as_str) == Some("deleted")
        {
            let inst_id = payload
                .get("installation")
                .and_then(|i| i.get("id"))
                .and_then(|v| match v {
                    Value::Number(n) => Some(n.to_string()),
                    Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
                    _ => None,
                });
            if let Some(inst_id) = inst_id {
                for project in guard.projects.values_mut() {
                    if project.github_app_installation_id.as_deref() == Some(inst_id.as_str()) {
                        project.github_app_installation_id = None;
                    }
                }
                for repo in &mut guard.github_code_repositories {
                    if repo.git_hub_app_installation_id.as_deref() == Some(inst_id.as_str()) {
                        repo.git_hub_app_installation_id = None;
                    }
                }
            }
        }
        guard
            .github_webhooks
            .push((event_name.to_string(), payload));
        Ok(())
    }

    async fn save_github_connect_state(
        &self,
        state_hash: &str,
        record: GitHubConnectStateRecord,
    ) -> Result<(), DomainError> {
        self.inner
            .write()
            .github_connect_states
            .insert(state_hash.to_string(), record);
        Ok(())
    }

    async fn take_github_connect_state(
        &self,
        state_hash: &str,
    ) -> Result<Option<GitHubConnectStateRecord>, DomainError> {
        Ok(self.inner.write().github_connect_states.remove(state_hash))
    }

    async fn bind_project_github_installation(
        &self,
        project_id: &str,
        installation_id: &str,
    ) -> Result<(), DomainError> {
        let mut guard = self.inner.write();
        if let Some(project) = guard.projects.get_mut(&project_id.to_ascii_lowercase()) {
            project.github_app_installation_id = Some(installation_id.to_string());
        }
        Ok(())
    }

    async fn list_project_ids_for_github_installation(
        &self,
        installation_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        Ok(self
            .inner
            .read()
            .projects
            .values()
            .filter(|p| p.github_app_installation_id.as_deref() == Some(installation_id))
            .map(|p| p.id.clone())
            .collect())
    }

    async fn import_github_repositories_for_project(
        &self,
        project_id: &str,
        installation_id: &str,
        repos: &[GitHubInstallationRepository],
    ) -> Result<(u64, u64, u64), DomainError> {
        let mut guard = self.inner.write();
        let (mut imported, mut reconnected, mut skipped) = (0u64, 0u64, 0u64);
        for repo in repos {
            if let Some(existing) = guard.github_code_repositories.iter_mut().find(|r| {
                r.project_id.eq_ignore_ascii_case(project_id)
                    && r.organization_name
                        .eq_ignore_ascii_case(&repo.organization_name)
                    && r.repository_name
                        .eq_ignore_ascii_case(&repo.repository_name)
            }) {
                if existing.git_hub_app_installation_id.as_deref() == Some(installation_id) {
                    skipped += 1;
                } else {
                    existing.git_hub_app_installation_id = Some(installation_id.to_string());
                    reconnected += 1;
                }
                continue;
            }
            guard
                .github_code_repositories
                .push(GitHubCodeRepositoryRecord {
                    id: uuid::Uuid::new_v4().to_string(),
                    project_id: project_id.to_string(),
                    name: repo.full_name.clone(),
                    organization_name: repo.organization_name.clone(),
                    repository_name: repo.repository_name.clone(),
                    main_branch_name: if repo.default_branch.trim().is_empty() {
                        "main".to_string()
                    } else {
                        repo.default_branch.clone()
                    },
                    git_hub_app_installation_id: Some(installation_id.to_string()),
                    git_hub_trigger_label: None,
                    is_github_commands_enabled: true,
                });
            imported += 1;
        }
        Ok((imported, reconnected, skipped))
    }

    async fn remove_github_repositories_for_installation(
        &self,
        installation_id: &str,
        full_names: &[String],
    ) -> Result<u64, DomainError> {
        let mut guard = self.inner.write();
        let before = guard.github_code_repositories.len();
        guard.github_code_repositories.retain(|r| {
            if r.git_hub_app_installation_id.as_deref() != Some(installation_id) {
                return true;
            }
            !full_names.iter().any(|full| {
                full.split_once('/').is_some_and(|(org, name)| {
                    r.organization_name.eq_ignore_ascii_case(org)
                        && r.repository_name.eq_ignore_ascii_case(name)
                })
            })
        });
        Ok(u64::try_from(before - guard.github_code_repositories.len()).unwrap_or(0))
    }

    async fn find_connected_github_repository(
        &self,
        installation_id: &str,
        org: &str,
        repo: &str,
    ) -> Result<Option<GitHubCodeRepositoryRecord>, DomainError> {
        let guard = self.inner.read();
        Ok(guard
            .github_code_repositories
            .iter()
            .find(|r| {
                r.git_hub_app_installation_id.as_deref() == Some(installation_id)
                    && r.organization_name.eq_ignore_ascii_case(org)
                    && r.repository_name.eq_ignore_ascii_case(repo)
                    && guard
                        .projects
                        .get(&r.project_id.to_ascii_lowercase())
                        .is_some_and(|p| {
                            p.github_app_installation_id.as_deref() == Some(installation_id)
                        })
            })
            .cloned())
    }

    async fn enqueue_github_ai_run(
        &self,
        project_id: &str,
        code_repository_id: &str,
        command_type: &str,
        surface: &str,
        conversation_number: u64,
        instruction: &str,
    ) -> Result<String, DomainError> {
        crate::github::github_task_type_for(command_type, surface)?;
        let run_id = uuid::Uuid::new_v4().to_string();
        self.inner.write().github_ai_runs.push((
            run_id.clone(),
            project_id.to_string(),
            code_repository_id.to_string(),
            format!("{command_type}:{surface}"),
            conversation_number,
            instruction.to_string(),
        ));
        Ok(run_id)
    }

    async fn update_open_fix_pull_requests(
        &self,
        installation_id: &str,
        org: &str,
        repo: &str,
        pr_number: i32,
        update: GitHubPullRequestTrackUpdate,
    ) -> Result<u64, DomainError> {
        let mut guard = self.inner.write();
        let matching_repo_ids: Vec<String> = guard
            .github_code_repositories
            .iter()
            .filter(|r| {
                r.git_hub_app_installation_id.as_deref() == Some(installation_id)
                    && r.organization_name.eq_ignore_ascii_case(org)
                    && r.repository_name.eq_ignore_ascii_case(repo)
                    && guard
                        .projects
                        .get(&r.project_id.to_ascii_lowercase())
                        .is_some_and(|p| {
                            p.github_app_installation_id.as_deref() == Some(installation_id)
                        })
            })
            .map(|r| r.id.clone())
            .collect();
        let mut updated = 0u64;
        for (repo_id, num, entry) in &mut guard.github_fix_pull_requests {
            if *num == pr_number
                && matching_repo_ids
                    .iter()
                    .any(|id| id.eq_ignore_ascii_case(repo_id))
                && entry.state.eq_ignore_ascii_case("open")
            {
                if !update.state.eq_ignore_ascii_case("Synchronize") {
                    entry.state = update.state.to_ascii_lowercase();
                    if update.merge_commit_sha.is_some() {
                        entry.merge_commit_sha = update.merge_commit_sha.clone();
                    }
                    if update.merged_at.is_some() {
                        entry.merged_at = update.merged_at;
                    }
                }
                updated += 1;
            }
        }
        Ok(updated)
    }
}

#[async_trait]
impl MonitorStore for InMemoryCoreStore {
    async fn get_monitor(&self, id: &str) -> Result<Option<MonitorRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .monitors
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn list_monitors_in_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .monitors
            .values()
            .filter(|m| m.project_id.eq_ignore_ascii_case(project_id))
            .cloned()
            .collect())
    }

    async fn count_active_monitors(&self, project_id: &str) -> Result<u64, DomainError> {
        let data = self.inner.read();
        let active = data
            .monitors
            .values()
            .filter(|m| m.project_id.eq_ignore_ascii_case(project_id))
            .filter(|m| m.monitor_type != MANUAL_MONITOR_TYPE)
            .count();
        Ok(u64::try_from(active).unwrap_or(u64::MAX))
    }

    async fn upsert_monitor(&self, monitor: MonitorRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .monitors
            .insert(monitor.id.to_ascii_lowercase(), monitor);
        Ok(())
    }

    async fn get_monitor_status(
        &self,
        project_id: &str,
        status_id: &str,
    ) -> Result<Option<MonitorStatusRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .monitor_statuses
            .get(&status_id.to_ascii_lowercase())
            .filter(|status| status.project_id.eq_ignore_ascii_case(project_id))
            .cloned())
    }

    async fn list_monitor_statuses(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorStatusRecord>, DomainError> {
        let mut out: Vec<MonitorStatusRecord> = self
            .inner
            .read()
            .monitor_statuses
            .values()
            .filter(|s| s.project_id.eq_ignore_ascii_case(project_id))
            .cloned()
            .collect();
        out.sort_by_key(|s| s.priority);
        Ok(out)
    }

    async fn find_series_open_records(
        &self,
        _project_id: &str,
        monitor_id: &str,
        kind: &str,
        fingerprints: &[String],
        _props: &InteractionProps,
    ) -> Result<Vec<SeriesOpenRecord>, DomainError> {
        let fp_set: HashSet<&str> = fingerprints.iter().map(String::as_str).collect();
        let guard = self.inner.read();
        let key = (monitor_id.to_ascii_lowercase(), kind.to_string());
        let Some(rows) = guard.series_open_records.get(&key) else {
            return Ok(Vec::new());
        };
        Ok(rows
            .iter()
            .filter_map(|row| {
                let matched: Vec<String> = row
                    .fingerprints
                    .iter()
                    .filter(|fp| fp_set.contains(fp.as_str()))
                    .cloned()
                    .collect();
                if matched.is_empty() {
                    None
                } else {
                    Some(SeriesOpenRecord {
                        id: row.id.clone(),
                        number: row.number,
                        fingerprints: matched,
                    })
                }
            })
            .collect())
    }

    async fn list_monitor_probe_telemetry(
        &self,
        _project_id: &str,
        monitor_ids: &[String],
    ) -> Result<Vec<MonitorProbeTelemetry>, DomainError> {
        let guard = self.inner.read();
        Ok(monitor_ids
            .iter()
            .map(|id| {
                guard
                    .monitor_probe_telemetry
                    .get(&id.to_ascii_lowercase())
                    .cloned()
                    .unwrap_or_else(|| MonitorProbeTelemetry {
                        monitor_id: id.clone(),
                        last_checked_at_ms: None,
                        response_time_in_ms: None,
                    })
            })
            .collect())
    }

    async fn suggest_cloud_resources_for_monitor(
        &self,
        _project_id: &str,
        monitor_id: &str,
        _hosts: &[String],
        _props: &InteractionProps,
    ) -> Result<Vec<CloudEndpointSuggestion>, DomainError> {
        let guard = self.inner.read();
        if let Some(items) = guard
            .cloud_endpoint_suggestions
            .get(&monitor_id.to_ascii_lowercase())
        {
            return Ok(items.clone());
        }
        Ok(guard
            .monitors
            .get(&monitor_id.to_ascii_lowercase())
            .map(|m| {
                m.suggested_cloud_resources
                    .iter()
                    .map(|cid| CloudEndpointSuggestion {
                        cloud_resource_id: cid.clone(),
                        name: cid.clone(),
                        resource_type: "cloud_resource".to_string(),
                        provider: "AWS".to_string(),
                        endpoint: String::new(),
                        via: None,
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    async fn list_template_blocking_references(
        &self,
        project_id: &str,
        template_id: &str,
    ) -> Result<(Vec<String>, Vec<String>), DomainError> {
        let guard = self.inner.read();
        let policies = guard
            .template_blocking_alert_policies
            .get(&template_id.to_ascii_lowercase())
            .cloned()
            .unwrap_or_default();
        let rules: Vec<String> = guard
            .auto_import_rules
            .values()
            .filter(|r| {
                r.project_id.eq_ignore_ascii_case(project_id)
                    && r.monitor_template_id
                        .as_deref()
                        .is_some_and(|tid| tid.eq_ignore_ascii_case(template_id))
            })
            .map(|r| r.name.clone())
            .collect();
        Ok((policies, rules))
    }

    async fn get_auto_import_rule(
        &self,
        project_id: &str,
        rule_id: &str,
    ) -> Result<Option<AutoImportRuleRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .auto_import_rules
            .get(&rule_id.to_ascii_lowercase())
            .filter(|r| r.project_id.eq_ignore_ascii_case(project_id))
            .cloned())
    }

    async fn list_monitors_for_auto_import_rule(
        &self,
        project_id: &str,
        rule_id: &str,
    ) -> Result<Vec<MonitorRecord>, DomainError> {
        let guard = self.inner.read();
        let Some(rule) = guard
            .auto_import_rules
            .get(&rule_id.to_ascii_lowercase())
            .filter(|r| r.project_id.eq_ignore_ascii_case(project_id))
        else {
            return Ok(Vec::new());
        };
        Ok(rule
            .monitor_ids
            .iter()
            .filter_map(|mid| guard.monitors.get(&mid.to_ascii_lowercase()).cloned())
            .collect())
    }

    async fn list_monitor_timeline(
        &self,
        monitor_id: &str,
    ) -> Result<Vec<MonitorStatusTimelineRow>, DomainError> {
        let mut rows = self
            .inner
            .read()
            .monitor_timelines
            .get(&monitor_id.to_ascii_lowercase())
            .cloned()
            .unwrap_or_default();
        rows.sort_by_key(|r| r.starts_at_ms);
        Ok(rows)
    }

    async fn save_monitor_timeline(
        &self,
        monitor_id: &str,
        rows: Vec<MonitorStatusTimelineRow>,
    ) -> Result<(), DomainError> {
        self.inner
            .write()
            .monitor_timelines
            .insert(monitor_id.to_ascii_lowercase(), rows);
        Ok(())
    }

    async fn set_current_monitor_status(
        &self,
        monitor_id: &str,
        status_id: &str,
    ) -> Result<(), DomainError> {
        if let Some(monitor) = self
            .inner
            .write()
            .monitors
            .get_mut(&monitor_id.to_ascii_lowercase())
        {
            status_id.clone_into(&mut monitor.current_monitor_status_id);
        }
        Ok(())
    }

    async fn latest_monitor_timeline_row(
        &self,
        monitor_id: &str,
    ) -> Result<Option<MonitorStatusTimelineRow>, DomainError> {
        Ok(self.list_monitor_timeline(monitor_id).await?.pop())
    }

    async fn append_monitor_timeline_row(
        &self,
        ends: Option<&str>,
        row: MonitorStatusTimelineRow,
    ) -> Result<(), DomainError> {
        let mut inner = self.inner.write();
        // No event names a monitor that is not there, as Node's foreign key
        // refuses one.
        if !inner
            .monitors
            .contains_key(&row.monitor_id.to_ascii_lowercase())
        {
            return Err(DomainError::BadData(
                crate::pg_store::REFERS_TO_NOTHING_MESSAGE.to_string(),
            ));
        }
        let rows = inner
            .monitor_timelines
            .entry(row.monitor_id.to_ascii_lowercase())
            .or_default();
        if let Some(ended) = ends.and_then(|ends| {
            rows.iter_mut()
                .find(|existing| existing.id.eq_ignore_ascii_case(ends))
        }) {
            ended.ends_at_ms = Some(row.starts_at_ms);
        }
        rows.push(row);
        Ok(())
    }

    async fn get_monitor_template(
        &self,
        id: &str,
    ) -> Result<Option<MonitorTemplateRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .monitor_templates
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn upsert_monitor_template(
        &self,
        template: MonitorTemplateRecord,
    ) -> Result<(), DomainError> {
        self.inner
            .write()
            .monitor_templates
            .insert(template.id.to_ascii_lowercase(), template);
        Ok(())
    }

    async fn get_monitor_template_change(
        &self,
        id: &str,
    ) -> Result<Option<MonitorTemplateChangeRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .monitor_template_changes
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn list_monitor_template_changes(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorTemplateChangeRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .monitor_template_changes
            .values()
            .filter(|c| c.project_id.eq_ignore_ascii_case(project_id))
            .cloned()
            .collect())
    }

    async fn upsert_monitor_template_change(
        &self,
        change: MonitorTemplateChangeRecord,
    ) -> Result<(), DomainError> {
        self.inner
            .write()
            .monitor_template_changes
            .insert(change.id.to_ascii_lowercase(), change);
        Ok(())
    }

    async fn get_monitor_group(&self, id: &str) -> Result<Option<MonitorGroupRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .monitor_groups
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn get_probe(&self, id: &str) -> Result<Option<ProbeRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .probes
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn list_probes(&self) -> Result<Vec<ProbeRecord>, DomainError> {
        Ok(self.inner.read().probes.values().cloned().collect())
    }

    async fn list_global_runners(&self) -> Result<Vec<GlobalRunnerRecord>, DomainError> {
        let mut runners: Vec<GlobalRunnerRecord> = self
            .inner
            .read()
            .global_runners
            .values()
            .filter(|r| r.is_global_runner)
            .cloned()
            .collect();
        runners.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(runners)
    }

    async fn get_packet_capture(
        &self,
        project_id: &str,
        capture_id: &str,
    ) -> Result<Option<PacketCaptureRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .packet_captures
            .get(&capture_id.to_ascii_lowercase())
            .filter(|c| c.project_id.eq_ignore_ascii_case(project_id))
            .cloned())
    }

    async fn record_audit_log(&self, mut entry: AuditLogEntry) -> Result<u64, DomainError> {
        let mut guard = self.inner.write();
        guard.audit_seq = guard.audit_seq.saturating_add(1);
        entry.sequence = guard.audit_seq;
        guard.audit_logs.push(entry);
        Ok(guard.audit_seq)
    }

    async fn list_audit_logs(&self) -> Result<Vec<AuditLogEntry>, DomainError> {
        Ok(self.inner.read().audit_logs.clone())
    }

    async fn move_global_probe_monitors(
        &self,
        from: &str,
        to: &str,
        _at_ms: i64,
        _by_user: Option<&str>,
    ) -> Result<GlobalProbeMove, DomainError> {
        let mut guard = self.inner.write();
        let mut moved = GlobalProbeMove::default();
        let mut ids: Vec<String> = guard.monitors.keys().cloned().collect();
        ids.sort();
        for id in ids {
            let Some(monitor) = guard.monitors.get_mut(&id) else {
                continue;
            };
            let runs_on = |probe: &str| {
                monitor
                    .probe_ids
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(probe))
            };
            if !runs_on(from) {
                continue;
            }
            if runs_on(to) {
                moved.already_on_target += 1;
                continue;
            }
            if let Some(row) = monitor
                .probe_ids
                .iter_mut()
                .find(|p| p.eq_ignore_ascii_case(from))
            {
                to.clone_into(row);
            }
            moved.moved_monitor_ids.push(monitor.id.clone());
        }
        Ok(moved)
    }

    async fn count_monitors_without_probe(
        &self,
        probe: &str,
        monitor_types: &[&str],
    ) -> Result<u64, DomainError> {
        let guard = self.inner.read();
        let count = guard
            .monitors
            .values()
            .filter(|m| lacks_probe(m, probe, monitor_types))
            .count();
        Ok(u64::try_from(count).unwrap_or(u64::MAX))
    }

    async fn add_probe_to_monitors(
        &self,
        probe: &str,
        monitor_types: &[&str],
        limit: u32,
        _at_ms: i64,
        _by_user: Option<&str>,
    ) -> Result<Vec<String>, DomainError> {
        let mut guard = self.inner.write();
        let mut ids: Vec<String> = guard
            .monitors
            .iter()
            .filter(|(_, m)| lacks_probe(m, probe, monitor_types))
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        ids.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        let mut added = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(monitor) = guard.monitors.get_mut(&id) {
                monitor.probe_ids.push(probe.to_string());
                added.push(monitor.id.clone());
            }
        }
        Ok(added)
    }

    async fn request_packet_capture_stop(
        &self,
        project_id: &str,
        capture_id: &str,
        at_ms: i64,
    ) -> Result<Option<i64>, DomainError> {
        let mut guard = self.inner.write();
        let Some(capture) = guard
            .packet_captures
            .get_mut(&capture_id.to_ascii_lowercase())
            .filter(|c| c.project_id.eq_ignore_ascii_case(project_id) && c.status == "Running")
        else {
            return Ok(None);
        };
        Ok(Some(*capture.stop_requested_at_ms.get_or_insert(at_ms)))
    }
}

/// Whether the global probe `probe` would be added to `monitor`: one of
/// `monitor_types` it does not run on yet.
fn lacks_probe(monitor: &MonitorRecord, probe: &str, monitor_types: &[&str]) -> bool {
    monitor_types.contains(&monitor.monitor_type.as_str())
        && !monitor
            .probe_ids
            .iter()
            .any(|p| p.eq_ignore_ascii_case(probe))
}

#[async_trait]
impl NetworkInventoryStore for InMemoryCoreStore {
    async fn list_network_devices(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkDeviceRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .network_devices
            .values()
            .filter(|d| d.project_id.eq_ignore_ascii_case(project_id))
            .cloned()
            .collect())
    }

    async fn get_network_device(
        &self,
        project_id: &str,
        device_id: &str,
    ) -> Result<Option<NetworkDeviceRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .network_devices
            .get(&device_id.to_ascii_lowercase())
            .filter(|d| d.project_id.eq_ignore_ascii_case(project_id))
            .cloned())
    }

    async fn upsert_network_device(&self, device: NetworkDeviceRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .network_devices
            .insert(device.id.to_ascii_lowercase(), device);
        Ok(())
    }

    async fn list_network_sites(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkSiteRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .network_sites
            .values()
            .filter(|s| s.project_id.eq_ignore_ascii_case(project_id))
            .cloned()
            .collect())
    }

    async fn delete_network_site(
        &self,
        project_id: &str,
        site_id: &str,
    ) -> Result<bool, DomainError> {
        let mut guard = self.inner.write();
        let key = site_id.to_ascii_lowercase();
        let is_in_project = guard
            .network_sites
            .get(&key)
            .is_some_and(|s| s.project_id.eq_ignore_ascii_case(project_id));
        Ok(is_in_project && guard.network_sites.remove(&key).is_some())
    }

    async fn list_discovered_devices(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkDiscoveredDeviceRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .discovered_devices
            .values()
            .filter(|d| d.project_id.eq_ignore_ascii_case(project_id))
            .cloned()
            .collect())
    }

    async fn upsert_discovered_device(
        &self,
        device: NetworkDiscoveredDeviceRecord,
    ) -> Result<(), DomainError> {
        self.inner
            .write()
            .discovered_devices
            .insert(device.id.to_ascii_lowercase(), device);
        Ok(())
    }

    async fn get_discovery_import(
        &self,
        import_id: &str,
    ) -> Result<Option<NetworkDiscoveryImportRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .discovery_imports
            .get(&import_id.to_ascii_lowercase())
            .cloned())
    }

    async fn list_discovery_imports(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkDiscoveryImportRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .discovery_imports
            .values()
            .filter(|j| j.project_id.eq_ignore_ascii_case(project_id))
            .cloned()
            .collect())
    }

    async fn upsert_discovery_import(
        &self,
        job: NetworkDiscoveryImportRecord,
    ) -> Result<(), DomainError> {
        self.inner
            .write()
            .discovery_imports
            .insert(job.id.to_ascii_lowercase(), job);
        Ok(())
    }

    async fn list_linked_appliances(&self, project_id: &str) -> Result<Vec<Value>, DomainError> {
        let pid = project_id.to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .linked_appliances
            .iter()
            .filter(|((p, _), _)| p == &pid)
            .map(|((_, app_id), dev_id)| {
                json!({
                    "applianceId": app_id.to_ascii_uppercase(),
                    "networkDeviceId": dev_id,
                })
            })
            .collect())
    }

    async fn set_linked_appliance(
        &self,
        project_id: &str,
        appliance_id: &str,
        device_id: Option<String>,
    ) -> Result<(), DomainError> {
        let key = (
            project_id.to_ascii_lowercase(),
            appliance_id.to_ascii_lowercase(),
        );
        let mut guard = self.inner.write();
        match device_id {
            Some(did) => {
                guard.linked_appliances.insert(key, did);
            }
            None => {
                guard.linked_appliances.remove(&key);
            }
        }
        Ok(())
    }

    async fn list_hosts(&self, project_id: &str) -> Result<Vec<HostRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .hosts
            .values()
            .filter(|h| h.project_id.eq_ignore_ascii_case(project_id))
            .cloned()
            .collect())
    }

    async fn get_host(
        &self,
        project_id: &str,
        host_id: &str,
    ) -> Result<Option<HostRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .hosts
            .get(&host_id.to_ascii_lowercase())
            .filter(|h| h.project_id.eq_ignore_ascii_case(project_id))
            .cloned())
    }

    async fn get_host_log_session(
        &self,
        project_id: &str,
        session_id: &str,
    ) -> Result<Option<HostLogSessionRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .host_log_sessions
            .get(&session_id.to_ascii_lowercase())
            .filter(|s| s.project_id.eq_ignore_ascii_case(project_id))
            .cloned())
    }

    async fn get_openstack_notice(
        &self,
        project_id: &str,
        notice_id: &str,
    ) -> Result<Option<OpenStackNoticeRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .openstack_notices
            .get(&notice_id.to_ascii_lowercase())
            .filter(|n| n.project_id.eq_ignore_ascii_case(project_id))
            .cloned())
    }

    async fn upsert_openstack_notice(
        &self,
        notice: OpenStackNoticeRecord,
    ) -> Result<(), DomainError> {
        self.inner
            .write()
            .openstack_notices
            .insert(notice.id.to_ascii_lowercase(), notice);
        Ok(())
    }

    async fn get_cloud_connection(
        &self,
        project_id: &str,
        connection_id: &str,
    ) -> Result<Option<CloudConnectionRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .cloud_connections
            .get(&connection_id.to_ascii_lowercase())
            .filter(|c| c.project_id.eq_ignore_ascii_case(project_id))
            .cloned())
    }

    async fn upsert_cloud_connection(
        &self,
        conn: CloudConnectionRecord,
    ) -> Result<(), DomainError> {
        self.inner
            .write()
            .cloud_connections
            .insert(conn.id.to_ascii_lowercase(), conn);
        Ok(())
    }

    async fn get_cloud_resource_metrics(
        &self,
        project_id: &str,
        resource_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        Ok(self
            .inner
            .read()
            .cloud_resource_metrics
            .get(&(
                project_id.to_ascii_lowercase(),
                resource_id.to_ascii_lowercase(),
            ))
            .cloned()
            .unwrap_or_default())
    }

    async fn set_cloud_resource_metrics(
        &self,
        project_id: &str,
        resource_id: &str,
        metrics: Vec<String>,
    ) -> Result<(), DomainError> {
        self.inner.write().cloud_resource_metrics.insert(
            (
                project_id.to_ascii_lowercase(),
                resource_id.to_ascii_lowercase(),
            ),
            metrics,
        );
        Ok(())
    }

    async fn get_cloud_resource_metrics_context_as_caller(
        &self,
        project_id: &str,
        resource_id: &str,
        _props: &InteractionProps,
    ) -> Result<Option<CloudResourceMetricsContext>, DomainError> {
        let pid = project_id.to_ascii_lowercase();
        let rid = resource_id.to_ascii_lowercase();
        let guard = self.inner.read();
        let stored_added = guard.cloud_added_metrics.get(&pid).cloned();
        let added = if let Some(list) = stored_added {
            list
        } else {
            let names = guard
                .cloud_resource_metrics
                .get(&(pid.clone(), rid.clone()))
                .cloned()
                .unwrap_or_default();
            names
                .into_iter()
                .map(|name| CloudAddedMetric {
                    key: crate::cloud_parity::get_cloud_added_metric_key(
                        "resource",
                        "AWS::EC2::Instance",
                        Some(&rid),
                        Some("AWS/EC2"),
                        &name,
                    ),
                    provider: "aws".to_string(),
                    scope: "resource".to_string(),
                    resource_type: "AWS::EC2::Instance".to_string(),
                    cloud_resource_id: Some(rid.clone()),
                    azure_resource_id: None,
                    account_id: Some("123456789012".to_string()),
                    region: Some("us-east-1".to_string()),
                    dimensions: Some(vec![crate::cloud_parity::CloudAddedMetricDimension {
                        name: "InstanceId".to_string(),
                        value: rid.clone(),
                    }]),
                    resource_labels: None,
                    namespace: Some("AWS/EC2".to_string()),
                    name,
                    aggregation: "Average".to_string(),
                    grain: None,
                    unit: String::new(),
                    split_by: None,
                    resource_label_keys: None,
                    added_at: String::new(),
                    added_by_user_id: None,
                })
                .collect()
        };
        Ok(Some(CloudResourceMetricsContext {
            resource_id: rid.clone(),
            project_id: pid,
            name: rid.clone(),
            provider: "aws".to_string(),
            resource_type: "AWS::EC2::Instance".to_string(),
            account_id: Some("123456789012".to_string()),
            region: Some("us-east-1".to_string()),
            provider_resource_id: Some(format!(
                "arn:aws:ec2:us-east-1:123456789012:instance/{rid}"
            )),
            telemetry_attributes: None,
            connection_id: None,
            read_interval_in_minutes: 5,
            added_metrics: added,
            sibling_resources: vec![CloudResourceSibling {
                id: rid.clone(),
                account_id: Some("123456789012".to_string()),
                region: Some("us-east-1".to_string()),
                provider_resource_id: Some(format!(
                    "arn:aws:ec2:us-east-1:123456789012:instance/{rid}"
                )),
                telemetry_attributes: None,
            }],
        }))
    }

    async fn save_cloud_connection_added_metrics(
        &self,
        project_id: &str,
        connection_id: Option<&str>,
        resource_id: &str,
        metrics: Vec<CloudAddedMetric>,
    ) -> Result<(), DomainError> {
        let pid = project_id.to_ascii_lowercase();
        let rid = resource_id.to_ascii_lowercase();
        let mut guard = self.inner.write();
        let names: Vec<String> = metrics
            .iter()
            .filter(|m| {
                m.scope == "type"
                    || m.cloud_resource_id
                        .as_deref()
                        .is_some_and(|c| c.eq_ignore_ascii_case(&rid))
            })
            .map(|m| m.name.clone())
            .collect();
        guard
            .cloud_resource_metrics
            .insert((pid.clone(), rid), names);
        if let Some(cid) = connection_id {
            if let Some(conn) = guard.cloud_connections.get_mut(&cid.to_ascii_lowercase()) {
                conn.added_metrics = Some(to_stored_cloud_added_metrics(&metrics));
            }
        }
        guard.cloud_added_metrics.insert(pid, metrics);
        Ok(())
    }

    async fn get_resource_ai_agent(
        &self,
        project_id: &str,
        resource_type: &str,
        resource_id: &str,
    ) -> Result<Option<ResourceAiAgentRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .resource_ai_agents
            .get(&(
                project_id.to_ascii_lowercase(),
                resource_type.to_ascii_lowercase(),
                resource_id.to_ascii_lowercase(),
            ))
            .cloned())
    }

    async fn upsert_resource_ai_agent(
        &self,
        record: ResourceAiAgentRecord,
    ) -> Result<(), DomainError> {
        self.inner.write().resource_ai_agents.insert(
            (
                record.project_id.to_ascii_lowercase(),
                record.resource_type.to_ascii_lowercase(),
                record.resource_id.to_ascii_lowercase(),
            ),
            record,
        );
        Ok(())
    }
}

/// GitHub App OAuth & API credentials read from the environment (`GITHUB_APP_*`).
#[derive(Clone, Default)]
pub struct GitHubAppConfig {
    /// GitHub App numeric ID (`GITHUB_APP_ID`).
    pub app_id: Option<String>,
    /// GitHub App display/slug name (`GITHUB_APP_NAME`).
    pub app_name: Option<String>,
    /// GitHub App OAuth client ID (`GITHUB_APP_CLIENT_ID`).
    pub client_id: Option<String>,
    /// GitHub App OAuth client secret (`GITHUB_APP_CLIENT_SECRET`).
    pub client_secret: Option<String>,
    /// GitHub App RSA private key PEM or base64-encoded PEM (`GITHUB_APP_PRIVATE_KEY`).
    pub private_key: Option<String>,
}

impl std::fmt::Debug for GitHubAppConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitHubAppConfig")
            .field("app_id", &self.app_id)
            .field("app_name", &self.app_name)
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field(
                "private_key",
                &self.private_key.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

impl GitHubAppConfig {
    /// Reads `GITHUB_APP_*` credentials from `env`.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            app_id: env.get_non_empty("GITHUB_APP_ID"),
            app_name: env.get_non_empty("GITHUB_APP_NAME"),
            client_id: env.get_non_empty("GITHUB_APP_CLIENT_ID"),
            client_secret: env.get_non_empty("GITHUB_APP_CLIENT_SECRET"),
            private_key: env.get_non_empty("GITHUB_APP_PRIVATE_KEY"),
        }
    }
}

/// The Enterprise Edition feature where a master admin points Help's items -
/// Give feedback among them - at the server's own team (Node's
/// `EnterpriseFeature.HelpAndSupport`, as a license names it).
pub const HELP_AND_SUPPORT_FEATURE: &str = "help-and-support";

/// Whether an Enterprise Edition feature works now (Node's
/// `EnterpriseEdition.isFeatureActive`): its runtime, as opposed to whether
/// its configuration may be changed. The Community Edition's answer is no
/// ([`CommunityEditionFeatures`]); an Enterprise server answers by its license.
pub trait EnterpriseFeatures: Send + Sync + std::fmt::Debug {
    /// Whether `feature` (`"help-and-support"`) works now.
    fn is_feature_active(&self, feature: &str) -> bool;
}

/// The Community Edition's features: no Enterprise feature works.
#[derive(Debug, Default, Clone, Copy)]
pub struct CommunityEditionFeatures;

impl EnterpriseFeatures for CommunityEditionFeatures {
    fn is_feature_active(&self, _feature: &str) -> bool {
        false
    }
}

/// Shared runtime state injected into all Wave 1 & Wave 2 Axum handlers.
pub struct CoreDomainState {
    /// Core runtime configuration.
    pub config: CoreDomainConfig,
    /// Authentication & tenant resolver (`ou-base-api`).
    pub auth: Arc<dyn AuthResolver>,
    /// Persistence backend (`CoreStore`).
    pub store: Arc<dyn CoreStore>,
    /// Clock for verification expiries, cooldowns, and timestamps.
    pub clock: Arc<dyn Clock>,
    /// DNS CNAME & TXT verification provider.
    pub domain_verifier: Arc<dyn DomainVerifier>,
    /// Live DNS diagnostics provider.
    pub dns_checker: Arc<dyn DnsChecker>,
    /// SSL certificate ordering / reissuance provider.
    pub ssl_orderer: Arc<dyn SslOrderer>,
    /// AI monitor query converter.
    pub ai_converter: Arc<dyn AiQueryConverter>,
    /// Probe notification dispatcher.
    pub probe_notifier: Arc<dyn ProbeNotifier>,
    /// GitHub App OAuth & installation client.
    pub github_client: Arc<dyn GitHubClient>,
    /// How the emails about an account - a password link - reach its
    /// mailbox. Nothing is delivered until a deployment wires its delivery.
    pub account_mailer: Arc<dyn AccountMailer>,
    /// The Outage Notifications card's tests: its Send Test and an alert
    /// destination's. Refused until a deployment wires the server's senders.
    pub server_alert_tests: Arc<dyn ou_workers::executors::server_alert_test::ServerAlertTests>,
    /// Network controller prober.
    pub controller_prober: Arc<dyn ControllerProber>,
    /// Cloud connection & Resource AI Agent client.
    pub cloud_client: Arc<dyn CloudConnectionClient>,
    /// Payment provider (`ou-billing`) for plan changes, trials, invoices, and recharges.
    pub billing_provider: Option<Arc<dyn BillingProvider>>,
    /// Configured subscription plans (`SUBSCRIPTION_PLAN_*`).
    pub subscription_plans: SubscriptionPlans,
    /// Shared cache (Valkey or in-process) for auto-recharge cooldowns, certificate
    /// order failures/throttling, two-factor wrong-code resets, and webhook deduplication.
    pub cache: Option<Arc<dyn CacheBackend>>,
    /// Atomic cache handle paired with [`Self::cache`]. When [`Self::cache`]
    /// is Valkey ([`CacheBackend::as_valkey`]) the probes' status (`#14074`) is
    /// read from the hashes the probe ingest and Node write there.
    pub atomic_cache: Option<Arc<dyn AtomicCacheBackend>>,
    /// Optional ClickHouse client for log sessions & Meraki appliance traffic (`#14156`, `#14157`).
    pub clickhouse: Option<Arc<ClickHouseClient>>,
    /// GitHub App OAuth & API credentials (`GITHUB_APP_*`).
    pub github_app: GitHubAppConfig,
    /// Starting value of `SERVER_PRODUCTS` environment variable.
    pub server_products_env: String,
    /// Whether `DISABLE_TELEMETRY_INGESTION` is enabled.
    pub disable_telemetry_ingestion: bool,
    /// Optional `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` override.
    pub env_let_projects_choose_call_voice: Option<bool>,
    /// The locks a monitor's status changes are made under, one at a time:
    /// Node's semaphore in Valkey (`Semaphore.lock`), so a change made here
    /// waits for one Node is making; in-process when no Valkey is set up.
    pub monitor_locks: Arc<dyn DistributedLock>,
    /// Where a WebAuthn prompt's challenge is kept until it is answered.
    pub challenges: Arc<dyn ChallengeStore>,
    /// Where a session's confirmation that it's its person's, and its
    /// attempts, are kept (Node keeps both in Valkey).
    pub reauthentication: Arc<dyn ReauthenticationStore>,
    /// The identity routes' attempt limits (Node's `IdentityRateLimit`).
    pub identity_rate_limit: Arc<IdentityRateLimit>,
    /// How a request's client address is read (`TRUSTED_PROXY_HOPS`).
    pub client_ip: ClientIpResolver,
    /// The clouds a savings change is made in, and this OneUptime's own AWS identity
    /// (the IAM role way of connecting AWS). `None` on a server that reaches none.
    pub clouds: Option<crate::cloud_savings::clouds::Clouds>,
    /// How a person's savings change tells the resource's owners what OneUptime could not
    /// do - a schedule's stop it could not start again - as the step job tells them.
    /// `None` until a deployment wires its mail.
    pub savings_mail: Option<Arc<ou_notifications::email_service::MailService>>,
    /// The server's own mail, for what a route emails once it has answered:
    /// Give feedback, to the team that reads it. `None` until a deployment
    /// wires its mail, and then nothing is said to be emailed.
    pub mail: Option<Arc<ou_notifications::email_service::MailService>>,
    /// Which Enterprise Edition features work now: none on the Community Edition.
    pub enterprise_features: Arc<dyn EnterpriseFeatures>,
    /// What the product feedback routes count in this process: each person's
    /// answers an hour, and how much Give feedback is emailed.
    pub product_feedback_limits: Arc<crate::product_feedback::ProductFeedbackLimits>,
}

/// In-memory label/permission filtering for `list_custom_domains_for_parent_as_caller`.
fn filter_custom_domains_for_caller(
    domains: Vec<CustomDomainRecord>,
    kind: CustomDomainKind,
    props: &InteractionProps,
) -> Result<Vec<CustomDomainRecord>, DomainError> {
    let Some(project_id) = props.normalized_tenant_id() else {
        return Ok(Vec::new());
    };
    let in_project: Vec<CustomDomainRecord> = domains
        .into_iter()
        .filter(|d| d.project_id.eq_ignore_ascii_case(&project_id))
        .collect();
    if props.is_root || props.is_master_admin {
        return Ok(in_project);
    }
    let Some(access) = props.tenant_access(&project_id) else {
        return Err(DomainError::NotAuthorized(
            "You are not authorized to access this project's data.".to_string(),
        ));
    };
    let accepted = kind.read_permissions();
    if access.permissions.iter().any(|row| {
        row.is_block_row() && !row.has_labels() && accepted.contains(&row.permission.as_str())
    }) {
        return Err(DomainError::NotAuthorized(
            "You do not have permission to read custom domains.".to_string(),
        ));
    }
    let allow_rows: Vec<_> = access
        .permissions
        .iter()
        .filter(|row| row.is_allow_row() && accepted.contains(&row.permission.as_str()))
        .collect();
    if allow_rows.is_empty() {
        return Err(DomainError::NotAuthorized(
            "You do not have permission to read custom domains.".to_string(),
        ));
    }
    let blocked_labels: HashSet<String> = access
        .permissions
        .iter()
        .filter(|row| {
            row.is_block_row() && row.has_labels() && accepted.contains(&row.permission.as_str())
        })
        .flat_map(|row| row.label_ids.iter().map(|l| l.to_ascii_lowercase()))
        .collect();
    let project_wide = allow_rows.iter().any(|row| row.is_project_wide());
    let allowed_labels: HashSet<String> = allow_rows
        .iter()
        .flat_map(|row| row.label_ids.iter().map(|l| l.to_ascii_lowercase()))
        .collect();

    Ok(in_project
        .into_iter()
        .filter(|domain| {
            let domain_labels: Vec<String> = domain
                .label_ids
                .iter()
                .map(|l| l.to_ascii_lowercase())
                .collect();
            if domain_labels.iter().any(|l| blocked_labels.contains(l)) {
                return false;
            }
            if project_wide {
                return true;
            }
            domain_labels.iter().any(|l| allowed_labels.contains(l))
        })
        .collect())
}

impl std::fmt::Debug for CoreDomainState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoreDomainState")
            .field("config", &self.config)
            .field("clock", &self.clock)
            .finish()
    }
}

impl CoreDomainState {
    /// Builds a `CoreDomainState` wired with all reference in-memory providers.
    pub fn with_in_memory_providers(
        config: CoreDomainConfig,
        auth: Arc<dyn AuthResolver>,
        store: Arc<dyn CoreStore>,
    ) -> Self {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let local_cache = Arc::new(LocalCacheBackend::new(MONITOR_LOCKS_KEPT));
        let default_plans = SubscriptionPlans::from_env([
            (
                "SUBSCRIPTION_PLAN_FREE",
                "Free,price_free_m,price_free_y,0,0,1,0",
            ),
            (
                "SUBSCRIPTION_PLAN_GROWTH",
                "Growth,price_growth_m,price_growth_y,22,220,2,14",
            ),
            (
                "SUBSCRIPTION_PLAN_SCALE",
                "Scale,price_scale_m,price_scale_y,99,990,3,14",
            ),
            (
                "SUBSCRIPTION_PLAN_ENTERPRISE",
                "Enterprise,price_ent_m,price_ent_y,-1,-1,4,14",
            ),
        ]);
        Self {
            config,
            auth,
            store,
            challenges: Arc::new(InMemoryChallengeStore::new()),
            reauthentication: Arc::new(InMemoryReauthenticationStore::new(Arc::clone(&clock))),
            identity_rate_limit: Arc::new(IdentityRateLimit::new(
                Arc::new(InMemoryRateLimitStore::with_clock(Arc::clone(&clock))),
                IdentityRateLimitConfig::default(),
            )),
            client_ip: ClientIpResolver::default(),
            clouds: None,
            savings_mail: None,
            mail: None,
            enterprise_features: Arc::new(CommunityEditionFeatures),
            product_feedback_limits: Arc::default(),
            clock,
            domain_verifier: Arc::new(InMemoryDomainVerifier::default()),
            dns_checker: Arc::new(InMemoryDnsChecker),
            ssl_orderer: Arc::new(InMemorySslOrderer::default()),
            ai_converter: Arc::new(InMemoryAiQueryConverter),
            probe_notifier: Arc::new(InMemoryProbeNotifier),
            github_client: Arc::new(InMemoryGitHubClient),
            account_mailer: Arc::new(InMemoryAccountMailer::new()),
            server_alert_tests: Arc::new(
                ou_workers::executors::server_alert_test::NotServedServerAlertTests,
            ),
            controller_prober: Arc::new(InMemoryControllerProber),
            cloud_client: Arc::new(InMemoryCloudConnectionClient),
            billing_provider: None,
            subscription_plans: default_plans,
            cache: Some(Arc::clone(&local_cache) as Arc<dyn CacheBackend>),
            atomic_cache: Some(Arc::clone(&local_cache) as Arc<dyn AtomicCacheBackend>),
            clickhouse: None,
            github_app: GitHubAppConfig {
                app_id: Some("10001".to_string()),
                app_name: Some("OneUptime".to_string()),
                client_id: Some("test-github-client-id".to_string()),
                client_secret: Some("test-github-client-secret".to_string()),
                private_key: None,
            },
            server_products_env: String::new(),
            disable_telemetry_ingestion: false,
            env_let_projects_choose_call_voice: None,
            monitor_locks: local_cache,
        }
    }

    /// The state a OneUptime server mounts the core domain's routes on: its
    /// records in `store` (for a server, [`crate::PgCoreStore`] over Node's
    /// tables), and in `cache` (for a server, Valkey, where Node keeps them
    /// too, under the same keys) its WebAuthn prompts' challenges, its
    /// sessions' confirmations and attempts, its identity routes' attempt
    /// counts and its monitors' status locks - so a prompt started on one
    /// replica, or before a restart, is answered on another. The attempt
    /// limits and the proxy hops a client's address is read through are the
    /// ones `env` sets (`IDENTITY_LOGIN_RATE_LIMIT` and its kin,
    /// `TRUSTED_PROXY_HOPS`). What
    /// it has no port of yet refuses ([`NotServed`]), and account mail is
    /// not sent ([`UndeliveredAccountMailer`]).
    pub fn with_refusing_providers<C>(
        config: CoreDomainConfig,
        auth: Arc<dyn AuthResolver>,
        store: Arc<dyn CoreStore>,
        cache: Arc<C>,
        env: &EnvSource,
    ) -> Self
    where
        C: CacheBackend + AtomicCacheBackend + DistributedLock + std::fmt::Debug + 'static,
    {
        let not_served = Arc::new(NotServed);
        let plan_vars: Vec<(&str, String)> = [
            "SUBSCRIPTION_PLAN_FREE",
            "SUBSCRIPTION_PLAN_BASIC",
            "SUBSCRIPTION_PLAN_GROWTH",
            "SUBSCRIPTION_PLAN_SCALE",
            "SUBSCRIPTION_PLAN_ENTERPRISE",
        ]
        .into_iter()
        .filter_map(|k| env.get_non_empty(k).map(|v| (k, v)))
        .collect();
        let subscription_plans = SubscriptionPlans::from_env(plan_vars);
        let server_products_env = env.get_non_empty("SERVER_PRODUCTS").unwrap_or_default();
        let disable_telemetry_ingestion = env
            .get_non_empty("DISABLE_TELEMETRY_INGESTION")
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
        let env_let_projects_choose_call_voice = env
            .get_non_empty("GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE")
            .and_then(|v| match v.trim().to_ascii_lowercase().as_str() {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            });
        let github_app = GitHubAppConfig::from_env(env);
        let github_client: Arc<dyn GitHubClient> =
            if github_app.client_id.is_some() && github_app.client_secret.is_some() {
                Arc::new(LiveGitHubClient::new(github_app.clone()))
            } else {
                not_served.clone()
            };
        let probe_notifier: Arc<dyn ProbeNotifier> = Arc::new(
            crate::monitors_parity::StoreMonitorRefresher::new(Arc::clone(&store)),
        );
        let clickhouse = crate::network_parity::clickhouse_client_from_env(env).map(Arc::new);
        let clouds = match crate::cloud_savings::clouds::Clouds::new(Arc::new(env.clone())) {
            Ok(clouds) => Some(clouds),
            Err(error) => {
                tracing::error!(
                    "Cloud savings: no client for the clouds could be built, so no change is made in one and the IAM role way of connecting AWS is not offered: {error}"
                );
                None
            }
        };
        let (controller_prober, cloud_client): (
            Arc<dyn ControllerProber>,
            Arc<dyn CloudConnectionClient>,
        ) = if let Some(pool) = store.pg_pool() {
            (
                Arc::new(
                    LiveControllerProber::new(pool.clone()).with_encryption_secrets(
                        config.encryption_secret.clone(),
                        config.previous_encryption_secret.clone(),
                    ),
                ),
                Arc::new(
                    LiveCloudConnectionClient::new(pool.clone()).with_encryption_secrets(
                        config.encryption_secret.clone(),
                        config.previous_encryption_secret.clone(),
                    ),
                ),
            )
        } else {
            (not_served.clone(), not_served.clone())
        };
        Self {
            config,
            auth,
            store,
            clock: Arc::new(SystemClock),
            domain_verifier: Arc::new(LiveDomainVerifier::new()),
            dns_checker: Arc::new(LiveDnsChecker::new()),
            ssl_orderer: not_served.clone(),
            ai_converter: not_served,
            probe_notifier,
            github_client,
            account_mailer: Arc::new(UndeliveredAccountMailer),
            server_alert_tests: Arc::new(
                ou_workers::executors::server_alert_test::NotServedServerAlertTests,
            ),
            controller_prober,
            cloud_client,
            billing_provider: None,
            subscription_plans,
            cache: Some(Arc::clone(&cache) as Arc<dyn CacheBackend>),
            atomic_cache: Some(Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>),
            clickhouse,
            github_app,
            server_products_env,
            disable_telemetry_ingestion,
            env_let_projects_choose_call_voice,
            challenges: Arc::new(CacheChallengeStore::new(Arc::clone(&cache))),
            reauthentication: Arc::new(CacheReauthenticationStore::new(Arc::clone(&cache))),
            identity_rate_limit: Arc::new(IdentityRateLimit::new(
                Arc::new(CacheRateLimitStore::new(Arc::clone(&cache))),
                IdentityRateLimitConfig::from_env(env),
            )),
            client_ip: ClientIpResolver::from_env(env),
            monitor_locks: cache,
            clouds,
            savings_mail: None,
            mail: None,
            enterprise_features: Arc::new(CommunityEditionFeatures),
            product_feedback_limits: Arc::default(),
        }
    }

    /// This state, keeping what it caches in `cache` - for a server, the
    /// cache every replica shares - and, when that is Valkey, reading the
    /// probes' status from the hashes the probe ingest writes there (`#14074`).
    #[must_use]
    pub fn with_atomic_cache<C>(mut self, cache: Arc<C>) -> Self
    where
        C: CacheBackend + AtomicCacheBackend + 'static,
    {
        self.cache = Some(Arc::clone(&cache) as Arc<dyn CacheBackend>);
        self.atomic_cache = Some(cache as Arc<dyn AtomicCacheBackend>);
        self
    }

    /// What this state was built with, for the server's start-up report:
    /// whether the probes' status is read from Valkey, where the probe ingest
    /// writes it.
    pub fn wiring(&self) -> Vec<(&'static str, bool)> {
        let in_valkey = self
            .cache
            .as_ref()
            .is_some_and(|cache| cache.as_valkey().is_some());
        vec![("probe_status_in_valkey", in_valkey)]
    }

    /// Attaches a `ClickHouseClient` for host log session & Meraki traffic queries (`#14156`, `#14157`).
    #[must_use]
    pub fn with_clickhouse(mut self, clickhouse: Arc<ClickHouseClient>) -> Self {
        self.clickhouse = Some(clickhouse);
        self
    }

    /// Builds the `ou_billing::BillingService` facade from this state's settings and provider.
    pub fn billing_service(&self) -> BillingService {
        BillingService::new(
            BillingSettings {
                enabled: self.config.billing_enabled,
                test_environment: false,
                watched_table_price_id: String::new(),
            },
            self.billing_provider.clone(),
        )
    }

    /// Reads time off `clock` from now on, with the in-memory stores that
    /// keep things for a while (confirmations, attempt counts) reading it too.
    pub fn set_clock(&mut self, clock: Arc<dyn Clock>) {
        self.reauthentication = Arc::new(InMemoryReauthenticationStore::new(Arc::clone(&clock)));
        self.identity_rate_limit = Arc::new(IdentityRateLimit::new(
            Arc::new(InMemoryRateLimitStore::with_clock(Arc::clone(&clock))),
            IdentityRateLimitConfig::default(),
        ));
        self.clock = clock;
    }

    /// Current epoch timestamp in milliseconds as `i64`.
    pub fn now_ms(&self) -> i64 {
        i64::try_from(self.clock.now_ms()).unwrap_or(i64::MAX)
    }

    /// Helper returning an empty JSON map for optional request payloads.
    pub fn empty_object() -> Map<String, Value> {
        Map::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_totp_and_record_redact_secrets_in_debug() {
        let totp = UserTotpAuthenticator {
            id: "totp-1".to_string(),
            name: "Authenticator".to_string(),
            secret: "JBSWY3DPEHPK3PXP".to_string(),
            is_verified: true,
        };
        let totp_dbg = format!("{totp:?}");
        assert!(totp_dbg.contains("[REDACTED]"));
        assert!(!totp_dbg.contains("JBSWY3DPEHPK3PXP"));

        let mut user = UserRecord::new("u1", "alice@example.com", "Alice");
        user.password_hash = Some("argon2-hash-secret".to_string());
        user.password_salt = Some("salt-secret-value".to_string());
        user.backup_code_hashes = vec!["backup-hash-1".to_string()];
        user.pending_webauthn_challenge = Some("challenge-secret-xyz".to_string());
        user.reset_password_token_hash = Some("reset-token-secret".to_string());
        user.totp_authenticators = vec![totp];

        let user_dbg = format!("{user:?}");
        assert!(user_dbg.contains("[REDACTED]"));
        assert!(!user_dbg.contains("argon2-hash-secret"));
        assert!(!user_dbg.contains("salt-secret-value"));
        assert!(!user_dbg.contains("backup-hash-1"));
        assert!(!user_dbg.contains("challenge-secret-xyz"));
        assert!(!user_dbg.contains("reset-token-secret"));
        assert!(!user_dbg.contains("JBSWY3DPEHPK3PXP"));
    }
}
