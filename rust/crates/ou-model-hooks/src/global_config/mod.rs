//! Hooks for `GlobalConfig` (Node's `GlobalConfigService`), split into configuration rules
//! (`mod.rs`), field & provider validation (`validation`), and `ModelHooks` (`hooks`).

mod channel_providers;
mod hooks;
mod overridden;
mod project_call_sms;
#[cfg(test)]
mod tests;
mod validation;

pub(crate) use validation::settle_ingestion_budgets;

use crate::account_writes::end_sessions_of_master_admins_without_two_factor;
use crate::deps::{HookCache, ReadinessCacheInvalidatorRelay};
use crate::user_totp_auth::{
    assert_reauthenticated, is_master_admin_two_factor_required, ReauthenticationPurpose,
};
use crate::webhook_addresses::WebhookAddresses;
use ou_db_pg::{
    find_table, AccessChangeAnnouncer, AccessChangeRelay, DbError, HookContext, InteractionProps,
    PgService,
};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tracing::warn;
use uuid::Uuid;

pub use project_call_sms::{
    check_new_project_twilio, check_project_twilio_update, settle_project_twilio,
};
pub use validation::{project_provider_type_error, used_for_error};

/// Valkey generation namespace bumped when notification-related `GlobalConfig` columns change.
pub const NOTIFICATION_GLOBAL_CONFIG_GENERATION_NAMESPACE: &str =
    "notification-global-config-generation";

/// Valkey generation key for notification global config.
pub const NOTIFICATION_GLOBAL_CONFIG_GENERATION_KEY: &str = "notification-global-config";

/// Valkey generation namespace bumped when `telegramWebhookSecretToken` changes.
pub const TELEGRAM_WEBHOOK_SECRET_GENERATION_NAMESPACE: &str =
    "global-config-security-telegram-webhook-secret-generation";

/// Valkey generation key for Telegram webhook secret.
pub const TELEGRAM_WEBHOOK_SECRET_GENERATION_KEY: &str = "telegram-webhook-secret";

const DEFAULT_CLICKHOUSE_PRUNING_THRESHOLD: i64 = 90;
const DEFAULT_CLICKHOUSE_PRUNING_TARGET: i64 = 80;
const MAX_TELEMETRY_RETENTION_DAYS: i64 = 3650;
const MIN_SESSION_MINUTES: i64 = 15;
const MAX_SESSION_MINUTES: i64 = 365 * 24 * 60;
const MAX_SESSION_IDLE_MINUTES: i64 = 30 * 24 * 60;
/// Exact Node refusal message for invalid session length values (`SessionLength.ts`, `#14489` #13).
pub const SESSION_LENGTH_PROBLEM: &str =
    "A session length must be a whole number of minutes from 15 to 525600 (a year), or empty for no limit.";
/// Exact Node refusal message for invalid idle timeout values (`SessionLength.ts`, `#14489` #13).
pub const SESSION_IDLE_TIMEOUT_PROBLEM: &str =
    "An idle timeout must be a whole number of minutes from 15 to 43200 (30 days), or empty for 30 days.";
/// Exact Node refusal message for invalid `useSeparateSsoSessionLengths` values (`SessionLength.ts`, `#14489` #13).
pub const SEPARATE_SSO_SESSION_LENGTHS_PROBLEM: &str =
    "Separate lengths for SSO sign-ins must be true or false.";
const MIN_TELEGRAM_SECRET_LEN: usize = 32;
const MAX_TELEGRAM_SECRET_LEN: usize = 100;

/// Columns stripped from `select`, `query`, and returned rows for every non-root caller.
pub const ROOT_ONLY_READ_COLUMNS: &[&str] = &[
    "masterApiKey",
    "masterApiKeyHint",
    "masterApiKeyCreatedAt",
    "masterApiKeyCreatedByUserId",
    "brandingProductName",
    "brandingWebsiteUrl",
    "brandingLogo",
    "brandingDarkLogo",
    "brandingFavicon",
    "brandingUpdatedAt",
    "helpAndSupport",
    "serverSendingHealth",
    "serverSetupChoices",
    "backupScriptLastRun",
    "hostChecks",
    "serverAlertState",
    "serverAlertDestinations",
    "slackAppHealth",
    "microsoftTeamsAppHealth",
    "serverProducts",
    "selfMonitoring",
];

/// Additional columns that non-root callers may never write (beside `ROOT_ONLY_READ_COLUMNS`).
const ROOT_ONLY_EXTRA_WRITE_COLUMNS: &[&str] = &[
    "instanceId",
    "enterpriseCompanyName",
    "enterpriseLicenseKey",
    "enterpriseLicenseExpiresAt",
    "enterpriseLicenseToken",
    "enterpriseLicenseUserLimit",
    "enterpriseLicenseCurrentUserCount",
    "enterpriseLicenseUserCountUpdatedAt",
    "enterpriseLicenseInstances",
    "enterpriseLicenseIsEvaluation",
    "enterpriseEditionFirstSeenAt",
    "enterpriseMarketplaceBilling",
    "latestReleaseVersion",
    "latestReleasePublishedAt",
    "latestReleaseCheckedAt",
    "latestReleaseChannel",
    "newerReleases",
    "securityAdvisories",
    "securityAdvisoriesCheckedAt",
    "securityAdvisoriesEmailed",
    "updateCheckLastAttemptAt",
    "updateCheckLastFailure",
    "lastMigratedVersion",
];

const MASTER_API_KEY_CHANGE_COLUMNS: &[&str] = &["isMasterApiKeyEnabled", "masterApiKey"];

const SIGN_IN_RULE_CHANGE_COLUMNS: &[&str] = &[
    "requireSsoForLogin",
    "disableMagicLinkLogin",
    "requireTwoFactorAuthForMasterAdmins",
    "disableSignup",
];

const SESSION_LENGTH_COLUMNS: &[&str] = &[
    "sessionLengthInMinutes",
    "sessionIdleTimeoutInMinutes",
    "useSeparateSsoSessionLengths",
    "ssoSessionLengthInMinutes",
    "ssoSessionIdleTimeoutInMinutes",
];

const NOTIFICATION_CONFIG_COLUMNS: &[&str] = &[
    "emailServerType",
    "smtpFromEmail",
    "smtpHost",
    "smtpPort",
    "smtpUsername",
    "smtpPassword",
    "isSMTPSecure",
    "smtpFromName",
    "smtpTransportType",
    "smtpAuthType",
    "smtpClientId",
    "smtpClientSecret",
    "smtpTokenUrl",
    "smtpScope",
    "smtpOAuthProviderType",
    "amazonSesAuthenticationType",
    "amazonSesAccessKeyId",
    "amazonSesSecretAccessKey",
    "amazonSesRegion",
    "amazonSesFromEmail",
    "amazonSesFromName",
    "mailgunApiKey",
    "mailgunDomain",
    "mailgunRegion",
    "mailgunFromEmail",
    "mailgunFromName",
    "postmarkServerToken",
    "postmarkFromEmail",
    "postmarkFromName",
    "resendApiKey",
    "resendFromEmail",
    "resendFromName",
    "sendgridApiKey",
    "sendgridFromEmail",
    "sendgridFromName",
    "sendgridEventWebhookVerificationKey",
    "mailgunWebhookSigningKey",
    "postmarkWebhookUsername",
    "postmarkWebhookPassword",
    "resendWebhookSigningSecret",
    "amazonSesEventTopicArns",
    "twilioAccountSID",
    "twilioAuthToken",
    "twilioPrimaryPhoneNumber",
    "twilioSecondaryPhoneNumbers",
    "twilioSmsPhoneNumbers",
    "twilioUsedFor",
    "twilioCallVoice",
    "callAndSmsProvider",
    "callAndSmsGatewayUrl",
    "callAndSmsGatewaySecret",
    "smsProvider",
    "callProvider",
    "smsProviderConfig",
    "smsProviderSecrets",
    "callProviderConfig",
    "callProviderSecrets",
    "metaWhatsAppAccessToken",
    "metaWhatsAppPhoneNumberId",
    "metaWhatsAppBusinessAccountId",
    "metaWhatsAppAppId",
    "metaWhatsAppAppSecret",
    "telegramBotToken",
    "telegramBotUsername",
    "telegramWebhookSecretToken",
    "telegramPollForUpdates",
];

/// Each a number of days, empty for the default.
const DAYS_KEPT_COLUMNS: &[&str] = &[
    "monitorLogRetentionInDays",
    "monitorMetricRetentionInDays",
    "telemetryUsageRetentionInDays",
];

/// Choice-validated log & history retention columns where `0`, `""`, or `null`
/// means "Forever" (stored as SQL `NULL`), matching `LogRetention.ts`,
/// `StoredCheckRetention.ts`, and `MonitorStatusHistoryRetention.ts`.
struct ChoiceRetentionRule {
    column: &'static str,
    noun: &'static str,
    choices: &'static [i64],
}

const CHOICE_LOG_RETENTION_RULES: &[ChoiceRetentionRule] = &[
    ChoiceRetentionRule {
        column: "notificationLogRetentionInDays",
        noun: "notification logs",
        choices: &[7, 14, 30, 60, 90, 180, 365],
    },
    ChoiceRetentionRule {
        column: "runLogRetentionInDays",
        noun: "run logs",
        choices: &[90, 180, 365, 730, 1095],
    },
    ChoiceRetentionRule {
        column: "aiHistoryRetentionInDays",
        noun: "AI tasks, investigations and chats",
        choices: &[30, 90, 180, 365, 730, 1095],
    },
    ChoiceRetentionRule {
        column: "fullCheckRetentionInDays",
        noun: "full checks",
        choices: &[30, 90, 180, 365, 730],
    },
    ChoiceRetentionRule {
        column: "monitorStatusHistoryRetentionInDays",
        noun: "monitor status changes",
        choices: &[400, 730, 1095, 1825],
    },
];

/// Allowed choices for resolved incident and alert retention limits
/// (`RESOLVED_RECORD_RETENTION_CHOICES_IN_DAYS`). `0` or empty clears (`NULL`).
const RESOLVED_RECORD_RETENTION_CHOICES: &[i64] = &[30, 60, 90, 180, 365, 730, 1095];

/// The voices that calls can speak with: the server's, and a project's own.
pub const CALL_VOICE_VALUES: &[&str] = &[
    "Polly.Joanna-Neural",
    "Polly.Matthew-Neural",
    "Polly.Amy-Neural",
    "Polly.Brian-Neural",
    "Google.en-US-Neural2-F",
    "Google.en-US-Neural2-J",
];

const TWILIO_CONFIG_USES: &[&str] = &["Calls and SMS", "SMS only", "Calls only"];

const CALL_AND_SMS_PROVIDERS: &[&str] = &["Twilio", "Gateway"];

/// Every provider a channel may send through, as Node's catalog lists them
/// (`CALL_AND_SMS_PROVIDER_TYPES`): the type, whether it sends SMS, whether it makes calls.
const PROVIDER_TYPES: &[(&str, bool, bool)] = &[
    ("Twilio", true, true),
    ("AWS End User Messaging", true, true),
    ("Amazon SNS", true, false),
    ("Telnyx", true, true),
    ("Vonage", true, true),
    ("Plivo", true, true),
    ("Azure Communication Services", true, true),
    ("Sinch", true, true),
    ("Gateway", true, true),
    ("HTTP Template", true, true),
    ("SMPP", true, false),
    ("SNPP", true, false),
    ("SIP Voice Gateway", false, true),
];

/// A channel a provider of the server's sends on (`TwilioMessageKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProviderChannel {
    Sms,
    Call,
}

/// The phone numbers an SMS list is split at (`PHONE_NUMBER_LIST_SEPARATOR`).
fn separates_phone_numbers(c: char) -> bool {
    matches!(c, ',' | ';' | '\n')
}

/// How a list of numbers is written, in its refusals (`PHONE_NUMBER_LIST_EXAMPLE`).
const PHONE_NUMBER_LIST_EXAMPLE: &str = "+14155550123, +447700900123";

/// The longest phone number grouped the way it is said (`ColumnLength.Phone`).
const MAX_PHONE_LENGTH: usize = 30;

/// Why projects may not choose their call voice here (`PROJECT_CALL_VOICES_NOT_ON_CLOUD_MESSAGE`).
const PROJECT_CALL_VOICES_NOT_ON_CLOUD_MESSAGE: &str = "Projects cannot choose the voice of their calls through OneUptime Cloud's Twilio account: OneUptime pays for it. A project chooses its voice with a Twilio config of its own.";

/// Why unverified admin-added phone numbers are not offered here
/// (`ADMIN_UNVERIFIED_PHONE_NOT_ON_CLOUD_MESSAGE`).
const ADMIN_UNVERIFIED_PHONE_NOT_ON_CLOUD_MESSAGE: &str = "Allowing SMS and call notifications to unverified admin-added phone numbers is only available on self-hosted installations.";

/// Whether people added to a team join at once, without an invitation to accept (#14611).
const ADD_WITHOUT_INVITATION_COLUMN: &str = "addTeamMembersWithoutInvitation";

/// Why that is not offered here: there, everybody added to a project is asked first.
const ADD_WITHOUT_INVITATION_NOT_ON_CLOUD_MESSAGE: &str =
    "Adding people to teams without an invitation is only available on self-hosted installations.";

const TWILIO_ACCOUNT_COLUMNS: &[&str] = &[
    "twilioAccountSID",
    "twilioAuthToken",
    "twilioPrimaryPhoneNumber",
    "twilioSecondaryPhoneNumbers",
    "twilioSmsPhoneNumbers",
    "twilioUsedFor",
];

const EMAIL_SETTINGS_COLUMNS: &[&str] = &[
    "emailServerType",
    "smtpFromEmail",
    "smtpHost",
    "smtpPort",
    "smtpUsername",
    "smtpPassword",
    "isSMTPSecure",
    "smtpFromName",
    "smtpTransportType",
    "smtpAuthType",
    "smtpClientId",
    "smtpClientSecret",
    "smtpTokenUrl",
    "smtpScope",
    "smtpOAuthProviderType",
    "amazonSesAuthenticationType",
    "amazonSesAccessKeyId",
    "amazonSesSecretAccessKey",
    "amazonSesRegion",
    "amazonSesFromEmail",
    "amazonSesFromName",
    "mailgunApiKey",
    "mailgunDomain",
    "mailgunRegion",
    "mailgunFromEmail",
    "mailgunFromName",
    "postmarkServerToken",
    "postmarkFromEmail",
    "postmarkFromName",
    "resendApiKey",
    "resendFromEmail",
    "resendFromName",
    "sendgridApiKey",
    "sendgridFromEmail",
    "sendgridFromName",
];

/// What the server's SMS go out through, and its calls, each chosen on its own.
const SMS_PROVIDER_COLUMNS: &[&str] = &["smsProvider", "smsProviderConfig", "smsProviderSecrets"];
const CALL_PROVIDER_COLUMNS: &[&str] =
    &["callProvider", "callProviderConfig", "callProviderSecrets"];
/// What both go out through, where neither was chosen on its own.
const PROVIDER_OF_BOTH_COLUMNS: &[&str] = &[
    "callAndSmsProvider",
    "callAndSmsGatewayUrl",
    "callAndSmsGatewaySecret",
];

/// The columns that set up each channel the server sends on, whose test a save of any of them
/// starts again (`SERVER_CHANNEL_SETTING_COLUMNS`, `SERVER_EXTENDED_CHANNEL_SETTING_COLUMNS`).
const SMS_SETTINGS_COLUMNS: &[&str] = &[
    "twilioAccountSID",
    "twilioAuthToken",
    "twilioPrimaryPhoneNumber",
    "twilioSecondaryPhoneNumbers",
    "twilioSmsPhoneNumbers",
    "twilioUsedFor",
    "callAndSmsProvider",
    "callAndSmsGatewayUrl",
    "callAndSmsGatewaySecret",
    "smsProvider",
    "smsProviderConfig",
    "smsProviderSecrets",
];
const CALL_SETTINGS_COLUMNS: &[&str] = &[
    "twilioAccountSID",
    "twilioAuthToken",
    "twilioPrimaryPhoneNumber",
    "twilioSecondaryPhoneNumbers",
    "twilioSmsPhoneNumbers",
    "twilioUsedFor",
    "callAndSmsProvider",
    "callAndSmsGatewayUrl",
    "callAndSmsGatewaySecret",
    "callProvider",
    "callProviderConfig",
    "callProviderSecrets",
];
const PUSH_SETTINGS_COLUMNS: &[&str] = &["disablePushNotifications"];
const WHATSAPP_SETTINGS_COLUMNS: &[&str] = &[
    "metaWhatsAppAccessToken",
    "metaWhatsAppPhoneNumberId",
    "metaWhatsAppBusinessAccountId",
    "metaWhatsAppAppId",
    "metaWhatsAppAppSecret",
];
const TELEGRAM_SETTINGS_COLUMNS: &[&str] = &["telegramBotToken", "telegramBotUsername"];

const MAX_TELEMETRY_BUDGET_VALUE: f64 = 1_000_000.0;

/// Whether whoever is added to a team joins at once, without an invitation to accept (#14611): a
/// master admin turned that on, on a server of their own. Never on OneUptime Cloud, where anybody
/// could bring a stranger's account into their project. Read from the database each time, so
/// turning it off works at once.
pub async fn adds_without_invitation(service: &PgService) -> Result<bool, DbError> {
    if service.rbac().is_billing_enabled {
        return Ok(false);
    }
    let Some(settings) = find_table("GlobalConfig") else {
        return Ok(false);
    };
    let column = ADD_WITHOUT_INVITATION_COLUMN;
    let select = Map::from_iter([(column.to_string(), Value::Bool(true))]);
    let root = InteractionProps::root_no_hooks();
    let found = service
        .find_one_by_id(settings, Uuid::nil(), Some(&select), &root)
        .await?;
    Ok(found.as_ref().and_then(|row| row.get(column)) == Some(&Value::Bool(true)))
}

/// Model hooks for `GlobalConfig`.
#[derive(Clone, Default)]
pub struct GlobalConfigHooks {
    cache: Option<Arc<dyn HookCache>>,
    access_changes: AccessChangeRelay,
    readiness_cache: ReadinessCacheInvalidatorRelay,
    change_log: Option<PgPool>,
    app_version: Option<String>,
    webhook_addresses: WebhookAddresses,
}

impl std::fmt::Debug for GlobalConfigHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GlobalConfigHooks")
            .field("cache", &self.cache.is_some())
            .field("access_changes", &self.access_changes)
            .field("change_log", &self.change_log.is_some())
            .finish()
    }
}

impl GlobalConfigHooks {
    /// Refuses a write of a setting that waits until the session that asks has confirmed it's its
    /// person's (Node's `Utils/Reauthentication`), when `needs_it`: the email settings decide
    /// which mail server carries a password reset link, the master API key is root in every
    /// project, the requirement is every master admin's second step, and without invitations
    /// anybody's account can be brought into a project unasked. OneUptime's own writes are not
    /// asked.
    async fn confirmed_when(
        &self,
        ctx: HookContext<'_>,
        needs_it: bool,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        if !needs_it {
            return Ok(());
        }
        assert_reauthenticated(
            self.cache.as_deref(),
            Some(ctx.service),
            props,
            ReauthenticationPurpose::AdminChange,
        )
        .await
    }

    /// Creates `GlobalConfigHooks` with the shared cache and access-change relay.
    pub fn new(cache: Option<Arc<dyn HookCache>>, access_changes: AccessChangeRelay) -> Self {
        Self {
            cache,
            access_changes,
            readiness_cache: ReadinessCacheInvalidatorRelay::new(),
            change_log: None,
            app_version: None,
            webhook_addresses: WebhookAddresses::default(),
        }
    }

    /// The same, clearing cached on-call readiness answers through `readiness_cache` when
    /// server-wide notification settings change (#13518, #21210).
    pub fn with_readiness_cache(mut self, readiness_cache: ReadinessCacheInvalidatorRelay) -> Self {
        self.readiness_cache = readiness_cache;
        self
    }

    /// The same, looking up the addresses of the server's SMS and call providers with
    /// `webhook_addresses`.
    pub fn with_webhook_addresses(mut self, webhook_addresses: WebhookAddresses) -> Self {
        self.webhook_addresses = webhook_addresses;
        self
    }

    /// The same, writing what a master admin changes to OneUptime Health's
    /// change log on `postgres` (`settings-changed`), as running
    /// `app_version` (the build's when `None`).
    pub fn with_change_log(
        mut self,
        postgres: Option<PgPool>,
        app_version: Option<String>,
    ) -> Self {
        self.change_log = postgres;
        self.app_version = app_version;
        self
    }
}

/// Two-factor authentication for master admins, once a write of it is saved, read back as every
/// sign-in reads it (`applyMasterAdminTwoFactorRequirementChange`): required, every master admin
/// whose own is off is signed out but in the session that saved it, so none stays signed in with
/// a password alone. Never fails the write, which is saved: while it is required, each of them
/// is asked at their next sign-in.
async fn apply_master_admin_two_factor_requirement(ctx: HookContext<'_>, props: &InteractionProps) {
    let ended = match is_master_admin_two_factor_required(ctx).await {
        Ok(true) => {
            let here = props.session_id.as_deref();
            end_sessions_of_master_admins_without_two_factor(ctx, here).await
        }
        Ok(false) => Ok(()),
        Err(err) => Err(err),
    };
    if let Err(err) = ended {
        tracing::error!(error = %err, "two-factor authentication for master admins was saved, but the sessions of master admins without it could not be ended");
    }
}
