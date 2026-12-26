//! Core Wave 1 domain model records (projects, teams, users, channels, global config, domains).

use super::*;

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
    /// What it was registered as (`isPasskey`): a passkey, which signs in on
    /// its own, or a second step only. `None` for a key from before OneUptime
    /// recorded it.
    pub is_passkey: Option<bool>,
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
    /// The 12- or 24-hour clock they chose (`clockFormat`): read for the emails they get, and
    /// never written with the record.
    pub clock_format: Option<String>,
    /// The language they read (`language`), if they chose one: read and not written, as the clock.
    pub language: Option<String>,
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
    /// The hash of the token a sign-in link carries (`magicLinkToken`): never the token itself.
    #[serde(default)]
    pub magic_link_token_hash: Option<String>,
    /// When that sign-in link stops working (`magicLinkExpires`), epoch ms.
    #[serde(default)]
    pub magic_link_expires_at_ms: Option<i64>,
    /// The bytes of their picture, for a store to keep. An account that is read comes without them
    /// (`UserStore::profile_picture` reads them).
    pub profile_picture_bytes: Option<Vec<u8>>,
    /// The type of that picture.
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

/// The picture of a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfilePicture {
    /// Its bytes.
    pub bytes: Vec<u8>,
    /// Its type, as its file says it.
    pub mime_type: Option<String>,
}

impl std::fmt::Debug for UserRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserRecord")
            .field("id", &self.id)
            .field("email", &self.email)
            .field("name", &self.name)
            .field("timezone", &self.timezone)
            .field("clock_format", &self.clock_format)
            .field("language", &self.language)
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
            .field(
                "magic_link_token_hash",
                &self.magic_link_token_hash.as_ref().map(|_| "[REDACTED]"),
            )
            .field("magic_link_expires_at_ms", &self.magic_link_expires_at_ms)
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
            clock_format: None,
            language: None,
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
            magic_link_token_hash: None,
            magic_link_expires_at_ms: None,
            profile_picture_bytes: None,
            profile_picture_mime: None,
            reduce_routine_emails: false,
            sessions_without_sso: 1,
            is_email_verified: false,
            backup_codes_total_count: 0,
        }
    }

    /// How they read the time in an email written in English.
    pub fn email_reader(&self) -> EmailReader<'_> {
        EmailReader {
            timezone: self.timezone.as_deref(),
            clock_format: self.clock_format.as_deref(),
            language: None,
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
    /// Where a test goes: the person's account in the chat tool, or the webhook's address.
    /// Empty for an account the tool has not told the id of.
    pub target: String,
    /// Whether the person proved the account is theirs. A webhook has nothing to prove.
    pub is_verified: bool,
    /// What a webhook's requests are signed with, when it has a secret.
    pub secret: Option<String>,
}

/// A phone or a browser a person's push notifications go to, in one project.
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
    /// What kind of device it is (`ios`, `android`, `unifiedpush` or `web`).
    pub platform: String,
    /// What the device calls itself: the name its owner knows it by in their list.
    pub device_name: Option<String>,
    /// Whether notifications reach it. One whose push service said its token is gone is
    /// kept, not verified, until it registers again.
    pub is_verified: bool,
    /// Whether a critical page rings through silent mode on it. Phones only.
    pub critical_alerts_enabled: bool,
    /// The alarm a critical page plays on it.
    pub critical_alert_sound: String,
    /// How loud that alarm is, in percent.
    pub critical_alert_volume: i32,
}

/// What a change writes on a push device, and what the device must still be for it to be
/// written. `None` leaves a column, or a condition, out.
#[derive(Debug, Clone, Default)]
pub struct PushDeviceChange {
    /// Its new push token.
    pub device_token: Option<String>,
    /// Its new kind.
    pub platform: Option<String>,
    /// Its new name.
    pub device_name: Option<String>,
    /// Whether notifications reach it now.
    pub is_verified: Option<bool>,
    /// Whether it gets its default rules after this, where it has none: a job is queued with the
    /// change that writes them where nothing else does.
    pub gives_default_rules: bool,
    /// Whether a critical page rings through silent mode on it now.
    pub critical_alerts_enabled: Option<bool>,
    /// Its new alarm.
    pub critical_alert_sound: Option<String>,
    /// How loud that alarm is now, in percent.
    pub critical_alert_volume: Option<i32>,
    /// Written only while the device still has this push token.
    pub only_with_token: Option<String>,
    /// Written only while the device is still verified, or still is not.
    pub only_while_verified: Option<bool>,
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
    /// Whether this server can send email (`ServerSendingStatus.canSendEmailPubliclyFrom`): set
    /// up, and not refused without ever having sent. Whether it is set up at all is
    /// `email_set_up_problem`.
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
    /// How the server's Slack app fares (`GlobalConfig.slackAppHealth`), as
    /// the code that uses it wrote it (`ou_notifications::workspace_app_recorder`).
    /// Read only: never written back with the rest of the settings.
    #[serde(default)]
    pub slack_app_health: Option<Value>,
    /// How the server's Microsoft Teams app fares
    /// (`GlobalConfig.microsoftTeamsAppHealth`), as the bot and
    /// `MicrosoftTeams:CheckApp` wrote it. Read only.
    #[serde(default)]
    pub microsoft_teams_app_health: Option<Value>,
    /// The last run of `npm run backup`, or of a Kubernetes install's own
    /// backups, that told the server it ran (`GlobalConfig.backupScriptLastRun`).
    /// Read only: `POST /api/admin/health/backup-run` writes it.
    #[serde(default)]
    pub backup_script_last_run: Option<Value>,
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
    /// Why email is not set up, if it is not (`ServerChannelSetup.getEmailSetUpProblem`): the
    /// email channel's status is "not set up" by this alone, as Node's was.
    #[serde(default)]
    pub email_set_up_problem: Option<String>,
    /// SMS setup problem string when known not set up.
    #[serde(default)]
    pub sms_set_up_problem: Option<String>,
    /// Call setup problem string when known not set up.
    #[serde(default)]
    pub call_set_up_problem: Option<String>,
    /// Whether the server's WhatsApp has its access token and phone number ID
    /// (`ServerChannelSetup.getExtendedSetUpProblem`).
    #[serde(default)]
    pub whatsapp_set_up: bool,
    /// Whether the server's Telegram has its bot token.
    #[serde(default)]
    pub telegram_set_up: bool,
    /// What the server's Telegram bot is called, which a person's link to it opens. Read with
    /// the settings, and written by the form it is typed in.
    #[serde(default)]
    pub telegram_bot_username: Option<String>,
    /// What takes the server's email (`getEmailSentThrough`): the mail
    /// server's host, or the provider's name; none while nothing is set up.
    #[serde(default)]
    pub email_sent_through: Option<String>,
    /// What takes the server's SMS (`getCallAndSmsSentThrough`): its
    /// gateway's host or the provider's name; none: Twilio.
    #[serde(default)]
    pub sms_sent_through: Option<String>,
    /// What takes the server's calls, as for its SMS.
    #[serde(default)]
    pub call_sent_through: Option<String>,
}

impl GlobalConfigState {
    /// What an admin saved on the Products page, read as Node's `ServerProducts.getSavedSettings`
    /// reads it: the `serverProducts` column as stored. A store that keeps only the switches (the
    /// in-memory one) counts as saved once it switched a product off. None while nobody saved -
    /// a `serverProducts` that is NULL, whose switches read all on - so `SERVER_PRODUCTS`' starting
    /// value holds until then.
    pub fn saved_server_products(&self) -> Option<ServerProductsSettings> {
        parse_server_products_settings(self.server_products_raw.as_ref()).or_else(|| {
            let off: Vec<ProductKey> = switchable_products()
                .filter(|product| self.server_products.get(product.as_str()) == Some(&false))
                .collect();
            (!off.is_empty()).then_some(ServerProductsSettings {
                off,
                changed_at: None,
                changed_by_user_id: None,
            })
        })
    }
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
            slack_app_health: None,
            microsoft_teams_app_health: None,
            backup_script_last_run: None,
            max_incident_retention_in_days: None,
            max_alert_retention_in_days: None,
            max_telemetry_retention_in_days: None,
            suggest_server_accounts_when_inviting: false,
            email_set_up_problem: None,
            sms_set_up_problem: None,
            call_set_up_problem: None,
            whatsapp_set_up: false,
            telegram_set_up: false,
            telegram_bot_username: None,
            email_sent_through: None,
            sms_sent_through: None,
            call_sent_through: None,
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
