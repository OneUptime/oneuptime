//! Hooks for `GlobalConfig` (Node's `GlobalConfigService`).
//!
//! - Strips root-only columns from `select`, `query`, and returned rows for non-root callers.
//! - Rejects non-root writes to root-only column groups on create and update (`NotAuthorized`).
//! - Validates `telegramWebhookSecretToken`, ClickHouse pruning percentages, telemetry/incident/alert
//!   retention bounds, session length bounds, and `callAndSmsGatewayUrl` (SSRF/URL checks).
//! - Waits for the master admin's session to confirm it's theirs before the server's email
//!   settings change, its master API key is turned on, or two-factor authentication is no longer
//!   required of master admins.
//! - Announces access changes via `deps.access_changes` (`MasterApiKeyChanged`, `SignInRulesChanged`,
//!   `SessionLengthsChanged`) and bumps Valkey cache generations on update.
//! - Signs out the master admins without two-factor authentication once it is required of them.

use crate::account_writes::end_sessions_of_master_admins_without_two_factor;
use crate::cache_generations::{bump_cache_generation, DEFAULT_GENERATION_TTL};
use crate::deps::HookCache;
use crate::js;
use crate::settings_changes::{record_settings_saved, remember_settings_before, SettingsBefore};
use crate::user_totp_auth::{
    assert_reauthenticated, is_master_admin_two_factor_required, ReauthenticationPurpose,
};
use async_trait::async_trait;
use ou_config::EnvSource;
use ou_db_pg::{
    AccessChange, AccessChangeAnnouncer, AccessChangeRelay, CarryForward, CreateBy, DbError,
    FindBy, HookContext, InteractionProps, ModelHooks, OnCreate, OnFind, OnUpdate, PgRow, UpdateBy,
};
use ou_http_kit::ssrf::{classify_ip, is_forbidden_hostname, AddressTier};
use rand::Rng;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::net::IpAddr;
use std::sync::Arc;
use tracing::warn;
use url::Url;
use uuid::Uuid;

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

const POSITIVE_RETENTION_COLUMNS: &[&str] = &[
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

const CALL_VOICE_VALUES: &[&str] = &[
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

/// Model hooks for `GlobalConfig`.
#[derive(Clone, Default)]
pub struct GlobalConfigHooks {
    cache: Option<Arc<dyn HookCache>>,
    access_changes: AccessChangeRelay,
    change_log: Option<PgPool>,
    app_version: Option<String>,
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
    /// project, and the requirement is every master admin's second step. OneUptime's own writes
    /// are not asked.
    async fn confirmed_when(
        &self,
        needs_it: bool,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        if !needs_it {
            return Ok(());
        }
        assert_reauthenticated(
            self.cache.as_deref(),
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
            change_log: None,
            app_version: None,
        }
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
            end_sessions_of_master_admins_without_two_factor(ctx, None, here).await
        }
        Ok(false) => Ok(()),
        Err(err) => Err(err),
    };
    if let Err(err) = ended {
        tracing::error!(error = %err, "two-factor authentication for master admins was saved, but the sessions of master admins without it could not be ended");
    }
}

fn is_root_only_write_column(column: &str) -> bool {
    ROOT_ONLY_READ_COLUMNS.contains(&column) || ROOT_ONLY_EXTRA_WRITE_COLUMNS.contains(&column)
}

fn check_no_root_only_writes(data: &PgRow, props: &InteractionProps) -> Result<(), DbError> {
    if props.is_root {
        return Ok(());
    }
    for key in data.keys() {
        if is_root_only_write_column(key) {
            return Err(DbError::NotAuthorized(format!(
                "GlobalConfig column '{key}' can only be written by the server."
            )));
        }
    }
    Ok(())
}

fn parse_integer_value(column: &str, value: &Value) -> Result<i64, DbError> {
    match value {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i)
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && f.fract() == 0.0 && f >= i64::MIN as f64 && f <= i64::MAX as f64
                {
                    Ok(f as i64)
                } else {
                    Err(DbError::BadData(format!(
                        "{column} must be a whole number."
                    )))
                }
            } else {
                Err(DbError::BadData(format!(
                    "{column} must be a whole number."
                )))
            }
        }
        Value::String(s) => {
            let trimmed = js::trim(s);
            let rest = trimmed.strip_prefix('-').unwrap_or(trimmed);
            if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
                trimmed
                    .parse::<i64>()
                    .map_err(|_| DbError::BadData(format!("{column} must be a whole number.")))
            } else {
                Err(DbError::BadData(format!(
                    "{column} must be a whole number."
                )))
            }
        }
        _ => Err(DbError::BadData(format!(
            "{column} must be a whole number."
        ))),
    }
}

fn format_choices_list(choices: &[i64]) -> String {
    match choices {
        [] => String::new(),
        [only] => only.to_string(),
        [head @ .., last] => {
            let joined = head
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            format!("{joined} or {last}")
        }
    }
}

fn is_empty_retention_value(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(s) => {
            let trimmed = js::trim(s);
            trimmed.is_empty() || trimmed == "0"
        }
        Value::Number(n) => n.as_i64() == Some(0) || n.as_f64() == Some(0.0),
        _ => false,
    }
}

fn validate_choice_log_retentions(data: &mut PgRow) -> Result<(), DbError> {
    for rule in CHOICE_LOG_RETENTION_RULES {
        let Some(raw) = data.get(rule.column).cloned() else {
            continue;
        };
        if is_empty_retention_value(&raw) {
            data.insert(rule.column.to_string(), Value::Null);
            continue;
        }
        let parsed = parse_integer_value(rule.column, &raw).ok();
        if let Some(days) = parsed.filter(|d| rule.choices.contains(d)) {
            data.insert(rule.column.to_string(), Value::from(days));
        } else {
            return Err(DbError::BadData(format!(
                "Pick how long {} are kept: {}\u{00A0}days, or leave it empty to keep every one.",
                rule.noun,
                format_choices_list(rule.choices)
            )));
        }
    }
    Ok(())
}

fn assert_not_set_by_environment(
    data: &PgRow,
    props: &InteractionProps,
    is_billing_enabled: bool,
) -> Result<(), DbError> {
    if props.is_root {
        return Ok(());
    }
    // The variables as the process holds them, as Node read `process.env`. None of the four is
    // read from a `*_FILE` secret, so a secret file that cannot be read never hides them.
    let env = EnvSource::from_os_pairs(std::env::vars_os());

    if touches_any(data, TWILIO_ACCOUNT_COLUMNS)
        && env.get_non_empty("GLOBAL_TWILIO_ACCOUNT_SID").is_some()
    {
        return Err(DbError::BadData(
            "This server's Twilio account is set by environment variables (GLOBAL_TWILIO_ACCOUNT_SID and the other GLOBAL_TWILIO_ variables), so it cannot be changed in the Admin Dashboard. Change those variables - twilio in the Helm chart's values, or config.env with Docker Compose - and restart OneUptime.".to_string(),
        ));
    }
    if data.contains_key("twilioCallVoice")
        && env.get_non_empty("GLOBAL_TWILIO_CALL_VOICE").is_some()
    {
        return Err(DbError::BadData(
            "This server's call voice is set by the GLOBAL_TWILIO_CALL_VOICE environment variable, so it cannot be changed in the Admin Dashboard. Change it - twilio.callVoice in the Helm chart's values, or config.env with Docker Compose - and restart OneUptime.".to_string(),
        ));
    }
    // On a server that bills its projects the variable is never the switch
    // (`readLetProjectsChooseCallVoice`): a write of it is the write's own to answer.
    if data.contains_key("letProjectsChooseCallVoice")
        && !is_billing_enabled
        && env
            .get_non_empty("GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE")
            .is_some()
    {
        return Err(DbError::BadData(
            "Whether projects choose their call voice is set by the GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE environment variable on this server, so it cannot be changed in the Admin Dashboard. Change it - twilio.letProjectsChooseCallVoice in the Helm chart's values, or config.env with Docker Compose - and restart OneUptime.".to_string(),
        ));
    }
    if touches_any(data, EMAIL_SETTINGS_COLUMNS)
        && env.get_non_empty("GLOBAL_EMAIL_SERVER_TYPE").is_some()
    {
        return Err(DbError::BadData(
            "This server's email settings are set by environment variables (GLOBAL_EMAIL_SERVER_TYPE and the other GLOBAL_EMAIL_ variables), so they cannot be changed in the Admin Dashboard. Change those variables - email in the Helm chart's values, or config.env with Docker Compose - and restart OneUptime.".to_string(),
        ));
    }
    Ok(())
}

/// `count` ASCII digits taken from the start of `chars`.
fn take_digits(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, count: usize) -> bool {
    (0..count).all(|_| chars.next_if(char::is_ascii_digit).is_some())
}

/// Whether `value` (trimmed) reads as `Phone` reads a number grouped three, three and four
/// (ITU-T E.123: `^[+]?[(]?[0-9]{3}[)]?[-\s.]?[0-9]{3}[-\s.]?[0-9]{4,7}$`).
fn is_grouped_phone(value: &str) -> bool {
    let mut chars = value.chars().peekable();
    let separator = |c: &char| *c == '-' || *c == '.' || js::is_space(*c);
    chars.next_if_eq(&'+');
    chars.next_if_eq(&'(');
    if !take_digits(&mut chars, 3) {
        return false;
    }
    chars.next_if_eq(&')');
    chars.next_if(separator);
    if !take_digits(&mut chars, 3) {
        return false;
    }
    chars.next_if(separator);
    let rest: Vec<char> = chars.collect();
    (4..=7).contains(&rest.len()) && rest.iter().all(char::is_ascii_digit)
}

/// Whether `entry` is a phone number as `Phone` takes one: grouped as E.123 writes it, or, once
/// the spaces, brackets, dots and dashes of a number of at most 30 characters are gone, eight to
/// fifteen digits after an optional `+`.
fn is_phone_number(entry: &str) -> bool {
    let value = js::trim(entry);
    if is_grouped_phone(value) {
        return true;
    }
    if js::length(value) > MAX_PHONE_LENGTH {
        return false;
    }
    let digits: String = value
        .chars()
        .filter(|c| !(js::is_space(*c) || matches!(c, '(' | ')' | '.' | '-')))
        .collect();
    let digits = digits.strip_prefix('+').unwrap_or(&digits);
    (8..=15).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
}

/// The server's SMS numbers, refused when they are typed rather than when an alert goes out
/// (`TwilioPhoneNumbers.assertListIsValid` with "Twilio SMS Phone Numbers"): each entry between
/// commas, semicolons or lines is a phone number.
fn validate_twilio_sms_numbers(data: &PgRow) -> Result<(), DbError> {
    const TITLE: &str = "Twilio SMS Phone Numbers";
    let Some(raw) = data.get("twilioSmsPhoneNumbers").filter(|v| !v.is_null()) else {
        return Ok(());
    };
    let Some(text) = raw.as_str() else {
        return Err(DbError::BadData(format!(
            "{TITLE} must be phone numbers separated by commas."
        )));
    };
    match sms_number_entries(text).into_iter().find(|entry| !is_phone_number(entry)) {
        Some(entry) => Err(DbError::BadData(format!(
            "{TITLE}: \"{}\" is not a phone number. Write each number with its country code and separate them with commas, like {PHONE_NUMBER_LIST_EXAMPLE}.",
            js::refused_value(entry)
        ))),
        None => Ok(()),
    }
}

/// The columns of the account's use and its numbers (`TWILIO_USE_AND_NUMBERS_KEYS`).
const TWILIO_USE_AND_NUMBER_COLUMNS: [&str; 3] = [
    "twilioUsedFor",
    "twilioPrimaryPhoneNumber",
    "twilioSmsPhoneNumbers",
];

/// `String(value)` of a column, or empty for none (`value ? String(value) : ""`).
fn js_text_of(value: &Value) -> String {
    if js::is_falsy(Some(value)) {
        String::new()
    } else {
        js::to_string(value)
    }
}

/// A column of the account's use and numbers as a change of it is compared
/// (`TwilioConfigWrite.getComparableValue`): the use it stands for, the entries of a list of
/// numbers, a number as written.
fn twilio_comparable(column: &str, value: Option<&Value>) -> String {
    let value = value.unwrap_or(&Value::Null);
    match column {
        "twilioUsedFor" => twilio_use_of(value).to_string(),
        "twilioSmsPhoneNumbers" => value
            .as_str()
            .map(|text| sms_number_entries(text).join(","))
            .unwrap_or_default(),
        _ => js::trim(&js_text_of(value)).to_string(),
    }
}

/// The use a column holds, or every use for none (`TwilioConfigUses.getUse`).
fn twilio_use_of(value: &Value) -> &str {
    value
        .as_str()
        .filter(|use_| TWILIO_CONFIG_USES.contains(use_))
        .unwrap_or("Calls and SMS")
}

/// The entries of a list of numbers, without the empty ones (`getListEntries`).
fn sms_number_entries(text: &str) -> Vec<&str> {
    text.split(separates_phone_numbers)
        .map(js::trim)
        .filter(|entry| !entry.is_empty())
        .collect()
}

/// What an update of the account's use or numbers leaves it without, when it changes any of
/// them (`TwilioConfigWrite.getUpdateError`): a number to make calls from unless it is used for
/// SMS only, SMS numbers when it is. An update that changes none of them is let through.
fn twilio_update_error(stored: &PgRow, written: &PgRow) -> Option<String> {
    let changes = TWILIO_USE_AND_NUMBER_COLUMNS.iter().any(|column| {
        written.contains_key(*column)
            && twilio_comparable(column, written.get(*column))
                != twilio_comparable(column, stored.get(*column))
    });
    if !changes {
        return None;
    }
    let as_written = |column: &str| written.get(column).or_else(|| stored.get(column));
    let use_ = twilio_use_of(as_written("twilioUsedFor").unwrap_or(&Value::Null));
    if use_ == "SMS only" {
        let has_sms = as_written("twilioSmsPhoneNumbers")
            .and_then(Value::as_str)
            .is_some_and(|text| !sms_number_entries(text).is_empty());
        return (!has_sms).then(|| {
            "A Twilio config used for SMS only needs at least one number in Twilio SMS Phone Numbers: every SMS goes out from one of them.".to_string()
        });
    }
    let has_primary = as_written("twilioPrimaryPhoneNumber")
        .is_some_and(|number| !js::trim(&js_text_of(number)).is_empty());
    let use_words = if use_ == "Calls only" {
        "calls only"
    } else {
        "calls and SMS"
    };
    (!has_primary).then(|| {
        format!(
            "A Twilio config used for {use_words} needs a Twilio Primary Phone Number: calls go out from it."
        )
    })
}

/// Why `value` is refused as a choice of `title` among `choices`, as Node refuses one: a text
/// is repeated, as far as a refusal repeats one; anything else is not text.
fn choice_refusal(title_and_choices: &str, value: &Value) -> String {
    match value.as_str() {
        Some(text) => format!("{title_and_choices}, not \"{}\".", js::refused_value(text)),
        None => format!("{title_and_choices}."),
    }
}

/// Why a channel's provider is refused (`CallAndSmsProviderTypes.getProviderTypeError`): one of
/// the providers that send on its channel, exactly as the list writes it.
fn provider_type_error(value: &Value, title: &str, channel: ProviderChannel) -> Option<String> {
    if value.is_null() {
        return None;
    }
    let allowed: Vec<&str> = PROVIDER_TYPES
        .iter()
        .filter(|(_, sms, call)| match channel {
            ProviderChannel::Sms => *sms,
            ProviderChannel::Call => *call,
        })
        .map(|(name, _, _)| *name)
        .collect();
    let text = value.as_str();
    if text.is_some_and(|text| allowed.contains(&text)) {
        return None;
    }
    let choices: Vec<String> = allowed.iter().map(|name| format!("\"{name}\"")).collect();
    let choices = choices.join(", ");
    if let Some(known) = text.filter(|text| PROVIDER_TYPES.iter().any(|(name, ..)| name == text)) {
        let word = match channel {
            ProviderChannel::Sms => "SMS",
            ProviderChannel::Call => "voice calls",
        };
        return Some(format!(
            "{title}: \"{known}\" does not support {word}. Choose one of: {choices}."
        ));
    }
    Some(choice_refusal(
        &format!("{title} must be one of {choices}"),
        value,
    ))
}

fn validate_twilio_and_provider_settings(
    data: &mut PgRow,
    is_billing_enabled: bool,
) -> Result<(), DbError> {
    validate_twilio_sms_numbers(data)?;

    // What the account is used for: one of the uses, as written (`getUseError`).
    if let Some(raw) = data.get("twilioUsedFor").filter(|v| !v.is_null()) {
        if !raw
            .as_str()
            .is_some_and(|use_| TWILIO_CONFIG_USES.contains(&use_))
        {
            let choices = r#"Used For must be "Calls and SMS", "SMS only" or "Calls only""#;
            return Err(DbError::BadData(choice_refusal(choices, raw)));
        }
    }

    // The voice: one from the list, around which spaces are let go, or none for the account's
    // default voice (`getCallVoiceError`, `toStoredCallVoice`).
    if let Some(raw) = data.get("twilioCallVoice").cloned() {
        let named = raw.as_str().map(js::trim);
        if named.is_some_and(|name| !name.is_empty() && !CALL_VOICE_VALUES.contains(&name))
            || !(raw.is_null() || raw.is_string())
        {
            return Err(DbError::BadData(format!(
                "The call voice \"{}\" is not one OneUptime offers. Choose one of {}, or leave it empty for your Twilio account's default voice.",
                js::slice(&js::to_string(&raw), 100),
                CALL_VOICE_VALUES.join(", ")
            )));
        }
        let stored = named.filter(|name| !name.is_empty()).map(str::to_string);
        data.insert(
            "twilioCallVoice".to_string(),
            stored.map_or(Value::Null, Value::String),
        );
    }

    if is_billing_enabled && data.get("letProjectsChooseCallVoice") == Some(&Value::Bool(true)) {
        return Err(DbError::BadData(
            PROJECT_CALL_VOICES_NOT_ON_CLOUD_MESSAGE.to_string(),
        ));
    }

    if is_billing_enabled
        && data.get("allowUnverifiedAdminPhoneNotifications") == Some(&Value::Bool(true))
    {
        return Err(DbError::BadData(
            ADMIN_UNVERIFIED_PHONE_NOT_ON_CLOUD_MESSAGE.to_string(),
        ));
    }

    // What the server sends through: Twilio or its own gateway, as written
    // (`CallAndSmsProviders.getProviderError`); none is Twilio.
    match data.get("callAndSmsProvider") {
        Some(Value::Null) => {
            data.insert(
                "callAndSmsProvider".to_string(),
                Value::String("Twilio".to_string()),
            );
        }
        Some(raw)
            if !raw
                .as_str()
                .is_some_and(|p| CALL_AND_SMS_PROVIDERS.contains(&p)) =>
        {
            let choices = r#"Send SMS and Calls Through must be "Twilio" or "Gateway""#;
            return Err(DbError::BadData(choice_refusal(choices, raw)));
        }
        _ => {}
    }

    // Each channel's own provider (`assertIndependentSmsAndCallProvidersValid`).
    for (column, title, channel) in [
        ("smsProvider", "SMS Provider", ProviderChannel::Sms),
        ("callProvider", "Call Provider", ProviderChannel::Call),
    ] {
        if let Some(error) = data
            .get(column)
            .and_then(|raw| provider_type_error(raw, title, channel))
        {
            return Err(DbError::BadData(error));
        }
    }

    // How Amazon SES is signed in to, as written; empty is none, and the server's IAM role
    // keeps no access key (`applyAmazonSesAuthenticationRules`).
    match data.get("amazonSesAuthenticationType") {
        None | Some(Value::Null) => {}
        Some(Value::String(text)) if text.is_empty() => {
            data.insert("amazonSesAuthenticationType".to_string(), Value::Null);
        }
        Some(Value::String(text)) if text == "Server IAM Role" => {
            data.insert("amazonSesAccessKeyId".to_string(), Value::Null);
            data.insert("amazonSesSecretAccessKey".to_string(), Value::Null);
        }
        Some(Value::String(text)) if text == "Access Key" => {}
        Some(_) => {
            return Err(DbError::BadData(
                "Amazon SES's Authentication Type must be \"Access Key\" or \"Server IAM Role\"."
                    .to_string(),
            ));
        }
    }

    Ok(())
}

/// What a telemetry ingestion budget column holds (`TelemetryIngestionBudgetValueKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BudgetValueKind {
    DailyBudget,
    RateLimit,
}

/// The budgets of each signal, as Node lists them (`TELEMETRY_INGESTION_BUDGET_SIGNALS`): its words,
/// its daily budget's column and its rate limit's.
const BUDGET_SIGNALS: [(&str, &str, &str); 5] = [
    (
        "logs",
        "logsDailyIngestionBudgetInGB",
        "logsIngestionRateLimitInMBPerSecond",
    ),
    (
        "traces",
        "tracesDailyIngestionBudgetInGB",
        "tracesIngestionRateLimitInMBPerSecond",
    ),
    (
        "metrics",
        "metricsDailyIngestionBudgetInGB",
        "metricsIngestionRateLimitInMBPerSecond",
    ),
    (
        "profiles",
        "profilesDailyIngestionBudgetInGB",
        "profilesIngestionRateLimitInMBPerSecond",
    ),
    (
        "security events",
        "securityEventsDailyIngestionBudgetInGB",
        "securityEventsIngestionRateLimitInMBPerSecond",
    ),
];

/// Why a budget value is refused (`getTelemetryIngestionBudgetValueProblem`, never allowing 0 on
/// the server's own): a number of GB a day or MB a second, more than 0, at most 1,000,000, and at
/// least a byte. Empty is no limit.
fn budget_value_problem(value: &Value, kind: BudgetValueKind) -> Option<String> {
    let (what, unit) = match kind {
        BudgetValueKind::DailyBudget => ("A daily budget", "GB per day"),
        BudgetValueKind::RateLimit => ("A rate limit", "MB per second"),
    };
    let number = match value {
        Value::Null => return None,
        Value::String(text) if text.is_empty() => return None,
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) if !js::trim(text).is_empty() => js::string_to_number(text),
        _ => f64::NAN,
    };
    if !number.is_finite() {
        return Some(format!("{what} must be a number of {unit}."));
    }
    if number <= 0.0 {
        return Some(format!(
            "{what} must be more than 0\u{a0}{unit}. Leave it empty for no limit."
        ));
    }
    if number > MAX_TELEMETRY_BUDGET_VALUE {
        return Some(format!("{what} can be at most 1,000,000\u{a0}{unit}."));
    }
    let bytes_per_unit = match kind {
        BudgetValueKind::DailyBudget => 1024.0 * 1024.0 * 1024.0,
        BudgetValueKind::RateLimit => 1024.0 * 1024.0,
    };
    if (number * bytes_per_unit).floor() < 1.0 {
        return Some(format!("{what} must be at least one byte."));
    }
    None
}

/// A budget value that passed, as it is stored (`normalizeTelemetryIngestionBudgetValue`).
fn stored_budget_value(value: &Value) -> Value {
    match value {
        Value::String(text) if text.is_empty() => Value::Null,
        Value::String(text) => js::number_value(js::string_to_number(text)),
        other => other.clone(),
    }
}

/// `"HH:MM"` of a reset time, on the 24-hour clock with or without its leading zero
/// (`/^([01]?\d|2[0-3]):([0-5]\d)$/`), as it is shown: `9:30` is `09:30`.
fn reset_time_of(value: &Value) -> Option<String> {
    let (hour, minute) = js::trim(value.as_str()?).split_once(':')?;
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if !digits(hour) || !digits(minute) || hour.len() > 2 || minute.len() != 2 {
        return None;
    }
    let (hour, minute): (u8, u8) = (hour.parse().ok()?, minute.parse().ok()?);
    (hour <= 23 && minute <= 59).then(|| format!("{hour:02}:{minute:02}"))
}

/// The IANA database's name of a time zone written in any case, as `moment.tz.zone` finds it.
/// The name is stored as the database writes it: every reader of the setting finds the zone by
/// that name exactly (Node stored what was typed, which its own readers found in any case).
fn known_time_zone(name: &str) -> Option<&'static str> {
    ou_tz::TZ_VARIANTS
        .iter()
        .map(|zone| zone.name())
        .find(|zone| zone.eq_ignore_ascii_case(name))
}

/// The server's telemetry ingestion budgets (`applyTelemetryIngestionBudgetRules`): each total and
/// each signal's budget and rate limit refused in Node's words when it is no limit OneUptime can
/// hold, and stored as a number; then the warning threshold, the reset time and its zone
/// (`applyInstanceSettingRules`).
fn validate_global_telemetry_budgets(data: &mut PgRow) -> Result<(), DbError> {
    let mut columns = vec![
        (
            "totalDailyIngestionBudgetInGB",
            BudgetValueKind::DailyBudget,
            "Total daily budget".to_string(),
        ),
        (
            "totalIngestionRateLimitInMBPerSecond",
            BudgetValueKind::RateLimit,
            "Total rate limit".to_string(),
        ),
    ];
    for (words, daily, rate) in BUDGET_SIGNALS {
        let mut capitalized = words.to_string();
        capitalized[..1].make_ascii_uppercase();
        columns.push((
            daily,
            BudgetValueKind::DailyBudget,
            format!("{capitalized} daily budget"),
        ));
        columns.push((
            rate,
            BudgetValueKind::RateLimit,
            format!("{capitalized} rate limit"),
        ));
    }
    for (column, kind, label) in columns {
        let Some(value) = data.get(column).cloned() else {
            continue;
        };
        if let Some(problem) = budget_value_problem(&value, kind) {
            return Err(DbError::BadData(format!("{label} is invalid. {problem}")));
        }
        data.insert(column.to_string(), stored_budget_value(&value));
    }

    let is_empty = |value: &Value| value.is_null() || value.as_str() == Some("");
    if let Some(value) = data.get("telemetryIngestionBudgetWarningPercent").cloned() {
        let percent = match &value {
            Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
            Value::String(text) if !js::trim(text).is_empty() => js::string_to_number(text),
            _ => f64::NAN,
        };
        if !is_empty(&value) && !(percent.fract() == 0.0 && (1.0..=99.0).contains(&percent)) {
            return Err(DbError::BadData(
                "The warning threshold must be a whole percent from 1 to 99.".to_string(),
            ));
        }
        let stored = if is_empty(&value) {
            Value::Null
        } else {
            js::number_value(percent)
        };
        data.insert("telemetryIngestionBudgetWarningPercent".to_string(), stored);
    }
    if let Some(value) = data.get("telemetryIngestionBudgetResetTime").cloned() {
        let stored = match reset_time_of(&value) {
            _ if is_empty(&value) => Value::Null,
            Some(time) => Value::String(time),
            None => {
                return Err(DbError::BadData(
                    "The reset time must be a time of day on the 24-hour clock, written HH:MM, for example 00:00 or 18:30.".to_string(),
                ));
            }
        };
        data.insert("telemetryIngestionBudgetResetTime".to_string(), stored);
    }
    if let Some(value) = data.get("telemetryIngestionBudgetResetTimezone").cloned() {
        let zone = value.as_str().map(js::trim).and_then(known_time_zone);
        let stored = match zone {
            _ if is_empty(&value) => Value::Null,
            Some(zone) => Value::String(zone.to_string()),
            _ => {
                return Err(DbError::BadData(
                    "The reset time zone must be an IANA time zone, for example UTC, Europe/Berlin or America/New_York.".to_string(),
                ));
            }
        };
        data.insert("telemetryIngestionBudgetResetTimezone".to_string(), stored);
    }
    Ok(())
}

fn generate_gateway_secret() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill(&mut bytes);
    hex::encode(bytes)
}

fn non_empty_str_field(row: &PgRow, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .map(js::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn validate_telegram_secret(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("telegramWebhookSecretToken").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(text) = raw.as_str() else {
        return Err(DbError::BadData(
            "telegramWebhookSecretToken must be a string.".to_string(),
        ));
    };
    let trimmed = js::trim(text);
    if trimmed.is_empty() {
        data.insert(
            "telegramWebhookSecretToken".to_string(),
            Value::String(String::new()),
        );
        return Ok(());
    }
    let len = trimmed.len();
    let valid_chars = trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !(MIN_TELEGRAM_SECRET_LEN..=MAX_TELEGRAM_SECRET_LEN).contains(&len) || !valid_chars {
        return Err(DbError::BadData(format!(
            "Telegram webhook secret token must be between {MIN_TELEGRAM_SECRET_LEN} and {MAX_TELEGRAM_SECRET_LEN} characters and contain only letters, numbers, underscores, and hyphens."
        )));
    }
    data.insert(
        "telegramWebhookSecretToken".to_string(),
        Value::String(trimmed.to_string()),
    );
    Ok(())
}

fn validate_percentage(column: &str, value: &Value) -> Result<i64, DbError> {
    let pct = parse_integer_value(column, value)?;
    if !(1..=100).contains(&pct) {
        return Err(DbError::BadData(format!(
            "{column} must be a whole number between 1 and 100."
        )));
    }
    Ok(pct)
}

fn session_length_setting_problem(column: &str, value: Option<&Value>) -> Option<&'static str> {
    let val = value?;
    if val.is_null() {
        return None;
    }
    if column == "useSeparateSsoSessionLengths" {
        return (!val.is_boolean()).then_some(SEPARATE_SSO_SESSION_LENGTHS_PROBLEM);
    }
    let (min, max, problem) = match column {
        "sessionLengthInMinutes" | "ssoSessionLengthInMinutes" => (
            MIN_SESSION_MINUTES,
            MAX_SESSION_MINUTES,
            SESSION_LENGTH_PROBLEM,
        ),
        "sessionIdleTimeoutInMinutes" | "ssoSessionIdleTimeoutInMinutes" => (
            MIN_SESSION_MINUTES,
            MAX_SESSION_IDLE_MINUTES,
            SESSION_IDLE_TIMEOUT_PROBLEM,
        ),
        _ => return None,
    };
    // Match `ou_auth::session_length::session_length_setting_problem` / JS
    // `typeof value === "number" && Number.isInteger(value)`: reject strings,
    // booleans, fractional floats, and out-of-range integers.
    let n = val.as_i64().or_else(|| {
        val.as_f64()
            .filter(|f| {
                f.is_finite() && f.fract() == 0.0 && *f >= i64::MIN as f64 && *f <= i64::MAX as f64
            })
            .map(|f| f as i64)
    });
    match n {
        Some(v) if (min..=max).contains(&v) => None,
        _ => Some(problem),
    }
}

fn validate_session_lengths(data: &PgRow) -> Result<(), DbError> {
    for col in SESSION_LENGTH_COLUMNS {
        if let Some(problem) = session_length_setting_problem(col, data.get(*col)) {
            return Err(DbError::BadData(problem.to_string()));
        }
    }
    Ok(())
}

fn validate_gateway_url(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("callAndSmsGatewayUrl").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(text) = raw.as_str() else {
        return Err(DbError::BadData(
            "callAndSmsGatewayUrl must be a valid http or https URL.".to_string(),
        ));
    };
    let trimmed = js::trim(text);
    if trimmed.is_empty() {
        data.insert("callAndSmsGatewayUrl".to_string(), Value::Null);
        return Ok(());
    }
    let parsed = Url::parse(trimmed).map_err(|_| {
        DbError::BadData("callAndSmsGatewayUrl must be a valid http or https URL.".to_string())
    })?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(DbError::BadData(
            "callAndSmsGatewayUrl must use http or https.".to_string(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(DbError::BadData(
            "callAndSmsGatewayUrl must not include credentials.".to_string(),
        ));
    }
    let Some(host) = parsed.host_str().filter(|h| !h.is_empty()) else {
        return Err(DbError::BadData(
            "callAndSmsGatewayUrl must include a host.".to_string(),
        ));
    };
    let bare_host = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    if is_forbidden_hostname(bare_host) {
        return Err(DbError::BadData(format!(
            "callAndSmsGatewayUrl points to a forbidden host '{bare_host}'."
        )));
    }
    if let Ok(ip) = bare_host.parse::<IpAddr>() {
        if classify_ip(ip) == AddressTier::Forbidden {
            return Err(DbError::BadData(format!(
                "callAndSmsGatewayUrl points to a forbidden IP address '{bare_host}'."
            )));
        }
    }
    data.insert(
        "callAndSmsGatewayUrl".to_string(),
        Value::String(trimmed.to_string()),
    );
    Ok(())
}

fn validate_retention_pair(
    data: &mut PgRow,
    existing: Option<&PgRow>,
    default_col: &str,
    max_col: &str,
    max_upper: Option<i64>,
    allowed_choices: Option<&[i64]>,
) -> Result<(), DbError> {
    let default_supplied = data.contains_key(default_col);
    let max_supplied = data.contains_key(max_col);

    let parse_side = |data: &mut PgRow, col: &str| -> Result<Option<i64>, DbError> {
        let Some(v) = data.get(col).cloned() else {
            return Ok(existing
                .and_then(|row| row.get(col))
                .and_then(Value::as_i64));
        };
        if allowed_choices.is_some() && is_empty_retention_value(&v) {
            data.insert(col.to_string(), Value::Null);
            return Ok(None);
        }
        if v.is_null() {
            return Ok(None);
        }
        let n = parse_integer_value(col, &v)?;
        if let Some(choices) = allowed_choices {
            if !choices.contains(&n) {
                return Err(DbError::BadData(format!(
                    "{col} must be one of {} days, or empty (0) for no limit.",
                    format_choices_list(choices)
                )));
            }
            data.insert(col.to_string(), Value::from(n));
            return Ok(Some(n));
        }
        if n < 1 || max_upper.is_some_and(|u| n > u) {
            return Err(DbError::BadData(match max_upper {
                Some(u) => format!("{col} must be a whole number between 1 and {u}."),
                None => format!("{col} must be a positive whole number."),
            }));
        }
        Ok(Some(n))
    };

    let parsed_default = parse_side(data, default_col)?;
    let parsed_max = parse_side(data, max_col)?;

    if let (Some(def), Some(max)) = (parsed_default, parsed_max) {
        if def > max {
            if max_supplied && !default_supplied {
                // Lowering max clamps the stored default down to max, matching Node.
                data.insert(default_col.to_string(), Value::from(max));
            } else {
                return Err(DbError::BadData(format!(
                    "{default_col} ({def}) cannot exceed {max_col} ({max})."
                )));
            }
        }
    }
    Ok(())
}

async fn validate_config_write(
    ctx: HookContext<'_>,
    data: &mut PgRow,
    props: &InteractionProps,
    existing_query: Option<&Map<String, Value>>,
) -> Result<(), DbError> {
    assert_not_set_by_environment(data, props, ctx.service.rbac().is_billing_enabled)?;
    validate_telegram_secret(data)?;
    validate_session_lengths(data)?;
    validate_gateway_url(data)?;
    validate_choice_log_retentions(data)?;
    validate_twilio_and_provider_settings(data, ctx.service.rbac().is_billing_enabled)?;
    validate_global_telemetry_budgets(data)?;

    if let Some(raw_secret) = data.get("callAndSmsGatewaySecret").cloned() {
        if !raw_secret.is_null() {
            let Some(text) = raw_secret.as_str() else {
                return Err(DbError::BadData(
                    "Gateway Signing Secret must be text.".to_string(),
                ));
            };
            let trimmed = js::trim(text);
            if trimmed.is_empty() {
                data.insert("callAndSmsGatewaySecret".to_string(), Value::Null);
            } else {
                data.insert(
                    "callAndSmsGatewaySecret".to_string(),
                    Value::String(trimmed.to_string()),
                );
            }
        }
    }

    for col in POSITIVE_RETENTION_COLUMNS {
        if let Some(val) = data.get(*col).filter(|v| !v.is_null()) {
            let days = parse_integer_value(col, val)?;
            if days < 1 {
                return Err(DbError::BadData(format!(
                    "{col} must be a positive whole number."
                )));
            }
        }
    }

    if let Some(val) = data
        .get("clickhouseCapacityNotificationThresholdPercent")
        .filter(|v| !v.is_null())
    {
        let _ = validate_percentage("clickhouseCapacityNotificationThresholdPercent", val)?;
    }

    let touches_pruning = data.contains_key("clickhouseDataPruningThresholdPercent")
        || data.contains_key("clickhouseDataPruningTargetPercent");
    let touches_retention_pairs = data.contains_key("defaultTelemetryRetentionInDays")
        || data.contains_key("maxTelemetryRetentionInDays")
        || data.contains_key("defaultIncidentRetentionInDays")
        || data.contains_key("maxIncidentRetentionInDays")
        || data.contains_key("defaultAlertRetentionInDays")
        || data.contains_key("maxAlertRetentionInDays");
    let touches_gateway = data.contains_key("callAndSmsProvider")
        || data.contains_key("callAndSmsGatewayUrl")
        || data.contains_key("callAndSmsGatewaySecret");
    // A write of the account's use or its numbers (`TwilioConfigWrite.getWrittenKeys`).
    let touches_twilio_numbers = touches_any(data, &TWILIO_USE_AND_NUMBER_COLUMNS);

    let needs_existing =
        touches_pruning || touches_retention_pairs || touches_gateway || touches_twilio_numbers;

    let existing = if let (true, Some(query)) = (needs_existing, existing_query) {
        let select = Map::from_iter([
            (
                "clickhouseDataPruningThresholdPercent".to_string(),
                Value::Bool(true),
            ),
            (
                "clickhouseDataPruningTargetPercent".to_string(),
                Value::Bool(true),
            ),
            (
                "defaultTelemetryRetentionInDays".to_string(),
                Value::Bool(true),
            ),
            ("maxTelemetryRetentionInDays".to_string(), Value::Bool(true)),
            (
                "defaultIncidentRetentionInDays".to_string(),
                Value::Bool(true),
            ),
            ("maxIncidentRetentionInDays".to_string(), Value::Bool(true)),
            ("defaultAlertRetentionInDays".to_string(), Value::Bool(true)),
            ("maxAlertRetentionInDays".to_string(), Value::Bool(true)),
            ("callAndSmsProvider".to_string(), Value::Bool(true)),
            ("callAndSmsGatewayUrl".to_string(), Value::Bool(true)),
            ("callAndSmsGatewaySecret".to_string(), Value::Bool(true)),
            ("twilioAccountSID".to_string(), Value::Bool(true)),
            ("twilioUsedFor".to_string(), Value::Bool(true)),
            ("twilioPrimaryPhoneNumber".to_string(), Value::Bool(true)),
            ("twilioSmsPhoneNumbers".to_string(), Value::Bool(true)),
        ]);
        let found = ctx
            .service
            .find_by(
                ctx.table,
                query.clone(),
                Some(&select),
                None,
                0,
                1,
                &InteractionProps::root_no_hooks(),
                false,
            )
            .await?;
        found.rows.into_iter().next()
    } else {
        None
    };

    if touches_gateway {
        let eff_provider = if data.contains_key("callAndSmsProvider") {
            non_empty_str_field(data, "callAndSmsProvider")
        } else {
            existing
                .as_ref()
                .and_then(|r| non_empty_str_field(r, "callAndSmsProvider"))
        };
        let eff_url = if data.contains_key("callAndSmsGatewayUrl") {
            non_empty_str_field(data, "callAndSmsGatewayUrl")
        } else {
            existing
                .as_ref()
                .and_then(|r| non_empty_str_field(r, "callAndSmsGatewayUrl"))
        };
        let eff_secret = if data.contains_key("callAndSmsGatewaySecret") {
            non_empty_str_field(data, "callAndSmsGatewaySecret")
        } else {
            existing
                .as_ref()
                .and_then(|r| non_empty_str_field(r, "callAndSmsGatewaySecret"))
        };
        if eff_provider.as_deref() == Some("Gateway") && eff_url.is_none() {
            return Err(DbError::BadData(
                "To send SMS and calls through your own gateway, add its Gateway URL.".to_string(),
            ));
        }
        if eff_url.is_some() && eff_secret.is_none() {
            data.insert(
                "callAndSmsGatewaySecret".to_string(),
                Value::String(generate_gateway_secret()),
            );
        }
    }

    if touches_twilio_numbers && existing_query.is_some() {
        let stored = existing.clone().unwrap_or_default();
        // No account: nothing goes through it, whatever its numbers.
        let account_sid = match data.get("twilioAccountSID") {
            Some(written) => written.clone(),
            None => stored
                .get("twilioAccountSID")
                .cloned()
                .unwrap_or(Value::Null),
        };
        if !js::trim(&js_text_of(&account_sid)).is_empty() {
            if let Some(error) = twilio_update_error(&stored, data) {
                return Err(DbError::BadData(error));
            }
        }
    }

    if touches_pruning {
        let threshold = match data.get("clickhouseDataPruningThresholdPercent") {
            Some(v) if !v.is_null() => {
                validate_percentage("clickhouseDataPruningThresholdPercent", v)?
            }
            _ => existing
                .as_ref()
                .and_then(|r| r.get("clickhouseDataPruningThresholdPercent"))
                .and_then(Value::as_i64)
                .unwrap_or(DEFAULT_CLICKHOUSE_PRUNING_THRESHOLD),
        };
        let target = match data.get("clickhouseDataPruningTargetPercent") {
            Some(v) if !v.is_null() => {
                validate_percentage("clickhouseDataPruningTargetPercent", v)?
            }
            _ => existing
                .as_ref()
                .and_then(|r| r.get("clickhouseDataPruningTargetPercent"))
                .and_then(Value::as_i64)
                .unwrap_or(DEFAULT_CLICKHOUSE_PRUNING_TARGET),
        };
        if target >= threshold {
            return Err(DbError::BadData(
                "clickhouseDataPruningTargetPercent must be less than clickhouseDataPruningThresholdPercent."
                    .to_string(),
            ));
        }
    }

    if touches_retention_pairs {
        validate_retention_pair(
            data,
            existing.as_ref(),
            "defaultTelemetryRetentionInDays",
            "maxTelemetryRetentionInDays",
            Some(MAX_TELEMETRY_RETENTION_DAYS),
            None,
        )?;
        validate_retention_pair(
            data,
            existing.as_ref(),
            "defaultIncidentRetentionInDays",
            "maxIncidentRetentionInDays",
            None,
            Some(RESOLVED_RECORD_RETENTION_CHOICES),
        )?;
        validate_retention_pair(
            data,
            existing.as_ref(),
            "defaultAlertRetentionInDays",
            "maxAlertRetentionInDays",
            None,
            Some(RESOLVED_RECORD_RETENTION_CHOICES),
        )?;
    }

    Ok(())
}

/// Whether a write turns the master API key on (`turnsMasterApiKeyOn`): anything but off or
/// unset counts, so a value the database would read as true is never let through unasked.
fn turns_master_api_key_on(data: &PgRow) -> bool {
    data.get("isMasterApiKeyEnabled")
        .is_some_and(|value| !matches!(value, Value::Null | Value::Bool(false)))
}

/// Whether a write stops requiring two-factor authentication of master admins
/// (`turnsMasterAdminTwoFactorRequirementOff`): anything but true counts as off.
fn turns_master_admin_two_factor_off(data: &PgRow) -> bool {
    data.get("requireTwoFactorAuthForMasterAdmins")
        .is_some_and(|value| value != &Value::Bool(true))
}

fn saved_sending_health_channels(data: &PgRow) -> Vec<&'static str> {
    [
        ("email", EMAIL_SETTINGS_COLUMNS),
        ("sms", SMS_SETTINGS_COLUMNS),
        ("call", CALL_SETTINGS_COLUMNS),
        ("push", PUSH_SETTINGS_COLUMNS),
        ("whatsapp", WHATSAPP_SETTINGS_COLUMNS),
        ("telegram", TELEGRAM_SETTINGS_COLUMNS),
    ]
    .into_iter()
    .filter(|(_, columns)| touches_any(data, columns))
    .map(|(channel, _)| channel)
    .collect()
}

fn touches_any(data: &PgRow, columns: &[&str]) -> bool {
    columns.iter().any(|col| data.contains_key(*col))
}

#[async_trait]
impl ModelHooks for GlobalConfigHooks {
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        if !find_by.props.is_root {
            if let Some(select) = find_by.select.as_mut() {
                for col in ROOT_ONLY_READ_COLUMNS {
                    select.remove(*col);
                }
            }
            for col in ROOT_ONLY_READ_COLUMNS {
                find_by.query.remove(*col);
            }
        }
        Ok(OnFind::new(find_by))
    }

    async fn on_find_success(
        &self,
        _ctx: HookContext<'_>,
        on_find: &mut OnFind,
        mut rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        if !on_find.find_by.props.is_root {
            for row in &mut rows {
                for col in ROOT_ONLY_READ_COLUMNS {
                    row.remove(*col);
                }
            }
        }
        Ok(rows)
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        check_no_root_only_writes(&create_by.data, &create_by.props)?;
        let props = create_by.props.clone();
        validate_config_write(ctx, &mut create_by.data, &props, None).await?;
        self.confirmed_when(turns_master_api_key_on(&create_by.data), &props)
            .await?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_no_root_only_writes(&update_by.data, &update_by.props)?;
        let query = update_by.query.clone();
        let props = update_by.props.clone();
        validate_config_write(ctx, &mut update_by.data, &props, Some(&query)).await?;
        // After what refuses the write whoever asks, so nobody confirms for a change that
        // cannot happen.
        self.confirmed_when(
            touches_any(&update_by.data, EMAIL_SETTINGS_COLUMNS)
                || turns_master_api_key_on(&update_by.data)
                || turns_master_admin_two_factor_off(&update_by.data),
            &props,
        )
        .await?;
        // The settings a master admin saves, as they are before the save, so
        // OneUptime Health records the names of those it changes and who
        // changed them, never their values.
        match remember_settings_before(ctx, &update_by).await {
            Some(before) => Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(before),
            )),
            None => Ok(OnUpdate::new(update_by)),
        }
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let data = &on_update.update_by.data;

        if touches_any(data, MASTER_API_KEY_CHANGE_COLUMNS) {
            self.access_changes
                .announce(AccessChange::MasterApiKeyChanged)
                .await;
        }
        if touches_any(data, SIGN_IN_RULE_CHANGE_COLUMNS) {
            self.access_changes
                .announce(AccessChange::SignInRulesChanged { project_id: None })
                .await;
        }
        if touches_any(data, SESSION_LENGTH_COLUMNS) {
            self.access_changes
                .announce(AccessChange::SessionLengthsChanged)
                .await;
        }
        if data.contains_key("requireTwoFactorAuthForMasterAdmins") {
            apply_master_admin_two_factor_requirement(ctx, &on_update.update_by.props).await;
        }
        if let Some(allowed) = data.get("allowUnverifiedAdminPhoneNotifications") {
            let by = on_update
                .update_by
                .props
                .user_id
                .as_deref()
                .unwrap_or("system");
            let is_allowed = !js::is_falsy(Some(allowed));
            tracing::info!(
                "GlobalConfig.allowUnverifiedAdminPhoneNotifications set to {is_allowed} by {by}."
            );
        }

        if let Some(cache) = self.cache.as_deref() {
            if data.contains_key("telegramWebhookSecretToken") {
                bump_cache_generation(
                    cache,
                    TELEGRAM_WEBHOOK_SECRET_GENERATION_NAMESPACE,
                    TELEGRAM_WEBHOOK_SECRET_GENERATION_KEY,
                    DEFAULT_GENERATION_TTL,
                )
                .await;
            }
            if touches_any(data, NOTIFICATION_CONFIG_COLUMNS) {
                bump_cache_generation(
                    cache,
                    NOTIFICATION_GLOBAL_CONFIG_GENERATION_NAMESPACE,
                    NOTIFICATION_GLOBAL_CONFIG_GENERATION_KEY,
                    DEFAULT_GENERATION_TTL,
                )
                .await;
            }
        }

        // Reset saved channel entries in `serverSendingHealth` back to untested
        // (`GlobalConfigService.forgetServerSendingHealthOf`). Best-effort.
        let reset_channels = saved_sending_health_channels(data);
        if !reset_channels.is_empty() && !data.contains_key("serverSendingHealth") {
            let select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("serverSendingHealth".to_string(), Value::Bool(true)),
            ]);
            for &id in updated_ids {
                if let Ok(Some(row)) = ctx
                    .service
                    .find_one_by_id(
                        ctx.table,
                        id,
                        Some(&select),
                        &InteractionProps::root_no_hooks(),
                    )
                    .await
                {
                    if let Some(mut health_obj) = row
                        .get("serverSendingHealth")
                        .and_then(Value::as_object)
                        .cloned()
                    {
                        let mut changed = false;
                        for ch in &reset_channels {
                            if health_obj.remove(*ch).is_some() {
                                changed = true;
                            }
                        }
                        if changed {
                            let mut patch = Map::new();
                            patch.insert(
                                "serverSendingHealth".to_string(),
                                Value::Object(health_obj),
                            );
                            let mut upd =
                                UpdateBy::by_id(id, patch, InteractionProps::root_no_hooks());
                            upd.limit = 1;
                            if let Err(err) = ctx.service.update_by(ctx.table, upd).await {
                                warn!(
                                    error = %err,
                                    "failed to reset serverSendingHealth after channel settings update"
                                );
                            }
                        }
                    }
                }
            }
        }

        // The settings a master admin changed, by name, for OneUptime Health.
        let remembered = on_update.carry_forward.take::<SettingsBefore>();
        record_settings_saved(
            ctx,
            self.change_log.as_ref(),
            &on_update.update_by.props,
            remembered,
            updated_ids,
            self.app_version
                .as_deref()
                .unwrap_or(ou_config::BUILD_VERSION),
        )
        .await;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map_of(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap_or_default()
    }

    /// A setting the environment sets stays refused in the Admin Dashboard when a secret file
    /// the environment names cannot be read: the variables are read as Node read `process.env`.
    #[test]
    fn a_setting_the_environment_sets_is_refused_when_a_secret_file_cannot_be_read() {
        std::env::set_var(
            "GLOBAL_EMAIL_SMTP_PASSWORD_FILE",
            "/nonexistent/oneuptime/smtp-password",
        );
        std::env::set_var("GLOBAL_EMAIL_SERVER_TYPE", "SMTP");
        assert!(EnvSource::from_process_env().is_err());
        let data = map_of(json!({ "smtpHost": "mail.example.com" }));
        let refused =
            match assert_not_set_by_environment(&data, &InteractionProps::default(), false) {
                Err(DbError::BadData(why)) => why,
                other => format!("not refused: {other:?}"),
            };
        assert!(
            refused.starts_with("This server's email settings are set by environment variables"),
            "{refused}"
        );
        assert!(assert_not_set_by_environment(&data, &InteractionProps::root(), false).is_ok());
    }

    #[test]
    fn five_retention_columns_accept_zero_as_forever_null_and_reject_bad_choices() {
        let mut data = map_of(json!({
            "notificationLogRetentionInDays": 0,
            "runLogRetentionInDays": "0",
            "aiHistoryRetentionInDays": "",
            "fullCheckRetentionInDays": 0,
            "monitorStatusHistoryRetentionInDays": 0,
        }));
        assert!(validate_choice_log_retentions(&mut data).is_ok());
        for col in [
            "notificationLogRetentionInDays",
            "runLogRetentionInDays",
            "aiHistoryRetentionInDays",
            "fullCheckRetentionInDays",
            "monitorStatusHistoryRetentionInDays",
        ] {
            assert_eq!(data.get(col), Some(&Value::Null), "{col} must become NULL");
        }

        // Valid explicit choices pass and coerce cleanly.
        let mut valid = map_of(json!({
            "notificationLogRetentionInDays": 90,
            "runLogRetentionInDays": 180,
            "aiHistoryRetentionInDays": 365,
            "fullCheckRetentionInDays": 90,
            "monitorStatusHistoryRetentionInDays": 730,
        }));
        assert!(validate_choice_log_retentions(&mut valid).is_ok());
        assert_eq!(valid.get("fullCheckRetentionInDays"), Some(&json!(90)));

        // Invalid choice off the allowlist is rejected.
        let mut bad_notif = map_of(json!({ "notificationLogRetentionInDays": 45 }));
        assert!(validate_choice_log_retentions(&mut bad_notif).is_err());

        let mut bad_full = map_of(json!({ "fullCheckRetentionInDays": 10 }));
        assert!(validate_choice_log_retentions(&mut bad_full).is_err());

        let mut bad_hist = map_of(json!({ "monitorStatusHistoryRetentionInDays": 15 }));
        assert!(validate_choice_log_retentions(&mut bad_hist).is_err());
    }

    #[test]
    fn incident_and_alert_server_retentions_accept_zero_as_null_and_enforce_choices() {
        let mut data = map_of(json!({
            "defaultIncidentRetentionInDays": 0,
            "maxIncidentRetentionInDays": 0,
            "defaultAlertRetentionInDays": 90,
            "maxAlertRetentionInDays": 365,
        }));
        assert!(validate_retention_pair(
            &mut data,
            None,
            "defaultIncidentRetentionInDays",
            "maxIncidentRetentionInDays",
            None,
            Some(RESOLVED_RECORD_RETENTION_CHOICES),
        )
        .is_ok());
        assert_eq!(
            data.get("defaultIncidentRetentionInDays"),
            Some(&Value::Null)
        );
        assert_eq!(data.get("maxIncidentRetentionInDays"), Some(&Value::Null));
        assert!(validate_retention_pair(
            &mut data,
            None,
            "defaultAlertRetentionInDays",
            "maxAlertRetentionInDays",
            None,
            Some(RESOLVED_RECORD_RETENTION_CHOICES),
        )
        .is_ok());

        let mut invalid = map_of(json!({ "defaultIncidentRetentionInDays": 45 }));
        assert!(validate_retention_pair(
            &mut invalid,
            None,
            "defaultIncidentRetentionInDays",
            "maxIncidentRetentionInDays",
            None,
            Some(RESOLVED_RECORD_RETENTION_CHOICES),
        )
        .is_err());
    }

    /// What a write of the server's SMS and call settings is refused with, and what it stores,
    /// as Node's `GlobalConfigService` takes them (`TwilioPhoneNumbers`, `TwilioConfigUses`,
    /// `getCallVoiceError`, `CallAndSmsProviders`, `CallAndSmsProviderTypes`,
    /// `applyAmazonSesAuthenticationRules`).
    #[test]
    fn the_servers_sms_and_call_settings_are_checked_as_node_checks_them() {
        let refused = |data: Value, billing: bool| {
            let mut data = map_of(data);
            match validate_twilio_and_provider_settings(&mut data, billing) {
                Err(DbError::BadData(why)) => why,
                other => format!("not refused: {other:?} {data:?}"),
            }
        };
        let stored = |data: Value| {
            let mut data = map_of(data);
            let saved = validate_twilio_and_provider_settings(&mut data, false);
            assert!(saved.is_ok(), "{saved:?}");
            Value::Object(data)
        };

        // SMS numbers: commas, semicolons or lines between them, each a phone number as
        // `Phone` takes one; the other list is not this check's.
        stored(json!({
            "twilioSmsPhoneNumbers": "+1 415 555 1234; 07911 123456\n4155550123, (415) 555-0123,",
            "twilioSecondaryPhoneNumbers": "not checked",
        }));
        let example = "Write each number with its country code and separate them with commas, like +14155550123, +447700900123.";
        assert_eq!(
            refused(
                json!({ "twilioSmsPhoneNumbers": "+14155550123, call me" }),
                false
            ),
            format!("Twilio SMS Phone Numbers: \"call me\" is not a phone number. {example}")
        );
        assert_eq!(
            refused(json!({ "twilioSmsPhoneNumbers": "+1234567" }), false),
            format!("Twilio SMS Phone Numbers: \"+1234567\" is not a phone number. {example}")
        );
        let long = "1".repeat(100);
        assert_eq!(
            refused(json!({ "twilioSmsPhoneNumbers": long }), false),
            format!(
                "Twilio SMS Phone Numbers: \"{}…\" is not a phone number. {example}",
                "1".repeat(80)
            )
        );
        assert_eq!(
            refused(json!({ "twilioSmsPhoneNumbers": ["+14155550123"] }), false),
            "Twilio SMS Phone Numbers must be phone numbers separated by commas."
        );
        assert!(is_phone_number("+1 (415) 555-12345678"));
        assert!(!is_phone_number("+1 (415) 555-123456789"));
        assert!(!is_phone_number("415a5550123"));
        assert!(!is_phone_number(&format!("+1 {}", "2 ".repeat(15))));

        // What the account is used for, as written.
        stored(json!({ "twilioUsedFor": "SMS only" }));
        stored(json!({ "twilioUsedFor": null }));
        let uses = r#"Used For must be "Calls and SMS", "SMS only" or "Calls only""#;
        assert_eq!(
            refused(json!({ "twilioUsedFor": " SMS only" }), false),
            format!("{uses}, not \" SMS only\".")
        );
        assert_eq!(
            refused(json!({ "twilioUsedFor": "" }), false),
            format!("{uses}, not \"\".")
        );
        assert_eq!(
            refused(json!({ "twilioUsedFor": 5 }), false),
            format!("{uses}.")
        );

        // The voice: one from the list around which spaces are let go; empty is none.
        assert_eq!(
            stored(json!({ "twilioCallVoice": "  Polly.Joanna-Neural " }))["twilioCallVoice"],
            "Polly.Joanna-Neural"
        );
        assert_eq!(
            stored(json!({ "twilioCallVoice": "  " }))["twilioCallVoice"],
            Value::Null
        );
        assert_eq!(
            stored(json!({ "twilioCallVoice": null }))["twilioCallVoice"],
            Value::Null
        );
        let voices = CALL_VOICE_VALUES.join(", ");
        assert_eq!(
            refused(json!({ "twilioCallVoice": " Nope " }), false),
            format!("The call voice \" Nope \" is not one OneUptime offers. Choose one of {voices}, or leave it empty for your Twilio account's default voice.")
        );
        assert!(refused(json!({ "twilioCallVoice": { "a": 1 } }), false)
            .starts_with("The call voice \"[object Object]\" is not one"));

        // What OneUptime Cloud does not offer.
        assert_eq!(
            refused(json!({ "letProjectsChooseCallVoice": true }), true),
            PROJECT_CALL_VOICES_NOT_ON_CLOUD_MESSAGE
        );
        stored(json!({ "letProjectsChooseCallVoice": true }));
        assert_eq!(
            refused(
                json!({ "allowUnverifiedAdminPhoneNotifications": true }),
                true
            ),
            ADMIN_UNVERIFIED_PHONE_NOT_ON_CLOUD_MESSAGE
        );

        // What the server sends through, as written; none is Twilio.
        assert_eq!(
            stored(json!({ "callAndSmsProvider": null }))["callAndSmsProvider"],
            "Twilio"
        );
        stored(json!({ "callAndSmsProvider": "Gateway" }));
        let through = r#"Send SMS and Calls Through must be "Twilio" or "Gateway""#;
        assert_eq!(
            refused(json!({ "callAndSmsProvider": " Gateway " }), false),
            format!("{through}, not \" Gateway \".")
        );
        assert_eq!(
            refused(json!({ "callAndSmsProvider": 3 }), false),
            format!("{through}.")
        );

        // Each channel's provider: one that sends on it, in the catalog's words and order.
        stored(json!({ "smsProvider": "SMPP", "callProvider": "SIP Voice Gateway" }));
        stored(json!({ "smsProvider": null, "callProvider": null }));
        let sms = r#""Twilio", "AWS End User Messaging", "Amazon SNS", "Telnyx", "Vonage", "Plivo", "Azure Communication Services", "Sinch", "Gateway", "HTTP Template", "SMPP", "SNPP""#;
        let calls = r#""Twilio", "AWS End User Messaging", "Telnyx", "Vonage", "Plivo", "Azure Communication Services", "Sinch", "Gateway", "HTTP Template", "SIP Voice Gateway""#;
        assert_eq!(
            refused(json!({ "smsProvider": "SIP Voice Gateway" }), false),
            format!(
                "SMS Provider: \"SIP Voice Gateway\" does not support SMS. Choose one of: {sms}."
            )
        );
        assert_eq!(
            refused(json!({ "callProvider": "Amazon SNS" }), false),
            format!("Call Provider: \"Amazon SNS\" does not support voice calls. Choose one of: {calls}.")
        );
        assert_eq!(
            refused(json!({ "smsProvider": "" }), false),
            format!("SMS Provider must be one of {sms}, not \"\".")
        );
        assert_eq!(
            refused(json!({ "callProvider": " Twilio" }), false),
            format!("Call Provider must be one of {calls}, not \" Twilio\".")
        );
        assert_eq!(
            refused(json!({ "callProvider": false }), false),
            format!("Call Provider must be one of {calls}.")
        );

        // How Amazon SES is signed in to, as written.
        assert_eq!(
            stored(json!({ "amazonSesAuthenticationType": "" }))["amazonSesAuthenticationType"],
            Value::Null
        );
        let access = stored(
            json!({ "amazonSesAuthenticationType": "Access Key", "amazonSesAccessKeyId": "AKIA" }),
        );
        assert_eq!(access["amazonSesAccessKeyId"], "AKIA");
        let ses = r#"Amazon SES's Authentication Type must be "Access Key" or "Server IAM Role"."#;
        assert_eq!(
            refused(
                json!({ "amazonSesAuthenticationType": " Access Key" }),
                false
            ),
            ses
        );
        assert_eq!(
            refused(json!({ "amazonSesAuthenticationType": "  " }), false),
            ses
        );
        assert_eq!(
            refused(json!({ "amazonSesAuthenticationType": 1 }), false),
            ses
        );
    }

    /// An update of the account's use or numbers is refused only when it changes one of them and
    /// leaves the account without the numbers its use takes (`TwilioConfigWrite.getUpdateError`).
    #[test]
    fn the_accounts_numbers_are_asked_for_only_when_a_write_changes_them() {
        let sms_only = "A Twilio config used for SMS only needs at least one number in Twilio SMS Phone Numbers: every SMS goes out from one of them.";
        let calls = |words: &str| {
            format!("A Twilio config used for {words} needs a Twilio Primary Phone Number: calls go out from it.")
        };
        let error =
            |stored: Value, written: Value| twilio_update_error(&map_of(stored), &map_of(written));

        // Saved again as it is - an older row without its numbers included.
        let bare = json!({ "twilioUsedFor": "SMS only", "twilioSmsPhoneNumbers": null });
        assert_eq!(
            error(bare.clone(), json!({ "twilioUsedFor": "SMS only" })),
            None
        );
        let listed = json!({ "twilioSmsPhoneNumbers": "+14155550123, +447700900123" });
        assert_eq!(
            error(
                listed.clone(),
                json!({ "twilioSmsPhoneNumbers": "+14155550123,+447700900123;" })
            ),
            None
        );
        // A change that leaves no SMS numbers to an account used for SMS only.
        assert_eq!(
            error(
                json!({ "twilioSmsPhoneNumbers": " ; " }),
                json!({ "twilioUsedFor": "SMS only" })
            ),
            Some(sms_only.to_string())
        );
        assert_eq!(error(listed, json!({ "twilioUsedFor": "SMS only" })), None);
        // A change that leaves no number to call from.
        let primary =
            json!({ "twilioUsedFor": "Calls only", "twilioPrimaryPhoneNumber": "+14155550123" });
        assert_eq!(
            error(primary.clone(), json!({ "twilioPrimaryPhoneNumber": "  " })),
            Some(calls("calls only"))
        );
        assert_eq!(
            error(
                primary,
                json!({ "twilioPrimaryPhoneNumber": "+14155550124" })
            ),
            None
        );
        // A use that is none of the uses is every use.
        assert_eq!(error(json!({}), json!({ "twilioUsedFor": "Fax" })), None);
        assert_eq!(
            error(
                json!({}),
                json!({ "twilioUsedFor": "Calls and SMS", "twilioPrimaryPhoneNumber": null })
            ),
            None
        );
        assert_eq!(
            error(
                json!({ "twilioPrimaryPhoneNumber": "+14155550123" }),
                json!({ "twilioPrimaryPhoneNumber": null })
            ),
            Some(calls("calls and SMS"))
        );
        assert_eq!(
            twilio_comparable("twilioSmsPhoneNumbers", Some(&json!(5))),
            ""
        );
        assert_eq!(js_text_of(&json!(0)), "");
    }

    /// The channels whose test a save starts again: those whose set-up it writes, as Node's
    /// `ServerChannelSetup` lists them.
    #[test]
    fn a_save_starts_again_the_tests_of_the_channels_it_sets_up() {
        let channels = |data: Value| saved_sending_health_channels(&map_of(data));
        assert_eq!(
            channels(json!({ "twilioCallVoice": "Polly.Amy-Neural" })),
            Vec::<&str>::new()
        );
        assert_eq!(channels(json!({ "smsProvider": "SMPP" })), ["sms"]);
        assert_eq!(channels(json!({ "callProviderSecrets": null })), ["call"]);
        assert_eq!(channels(json!({ "twilioAuthToken": "t" })), ["sms", "call"]);
        assert_eq!(
            channels(json!({ "disablePushNotifications": true })),
            ["push"]
        );
        assert_eq!(
            channels(json!({ "telegramWebhookSecretToken": "s", "telegramPollForUpdates": true })),
            Vec::<&str>::new()
        );
        assert_eq!(
            channels(json!({ "telegramBotUsername": "bot" })),
            ["telegram"]
        );
        assert_eq!(
            channels(json!({ "metaWhatsAppAppId": "1", "smtpHost": "mail" })),
            ["email", "whatsapp"]
        );
    }

    /// The server's telemetry ingestion budgets as Node takes them (`TelemetryIngestionBudget`,
    /// `applyTelemetryIngestionBudgetRules`): refused in its words, stored as numbers.
    #[test]
    fn the_servers_ingestion_budgets_are_held_to_nodes_rules() {
        let refused = |data: Value| match validate_global_telemetry_budgets(&mut map_of(data)) {
            Err(DbError::BadData(why)) => why,
            other => format!("not refused: {other:?}"),
        };
        let stored = |data: Value| {
            let mut data = map_of(data);
            let saved = validate_global_telemetry_budgets(&mut data);
            assert!(saved.is_ok(), "{saved:?}");
            Value::Object(data)
        };
        assert_eq!(
            refused(json!({ "logsDailyIngestionBudgetInGB": 0 })),
            "Logs daily budget is invalid. A daily budget must be more than 0\u{a0}GB per day. Leave it empty for no limit."
        );
        assert_eq!(
            refused(json!({ "securityEventsIngestionRateLimitInMBPerSecond": "abc" })),
            "Security events rate limit is invalid. A rate limit must be a number of MB per second."
        );
        assert_eq!(
            refused(json!({ "totalIngestionRateLimitInMBPerSecond": 2_000_000 })),
            "Total rate limit is invalid. A rate limit can be at most 1,000,000\u{a0}MB per second."
        );
        assert_eq!(
            refused(json!({ "totalDailyIngestionBudgetInGB": 1e-12 })),
            "Total daily budget is invalid. A daily budget must be at least one byte."
        );
        assert_eq!(
            refused(json!({ "tracesDailyIngestionBudgetInGB": "  " })),
            "Traces daily budget is invalid. A daily budget must be a number of GB per day."
        );
        assert_eq!(
            refused(json!({ "metricsIngestionRateLimitInMBPerSecond": true })),
            "Metrics rate limit is invalid. A rate limit must be a number of MB per second."
        );
        let budgets = stored(json!({
            "totalDailyIngestionBudgetInGB": "0x10",
            "profilesDailyIngestionBudgetInGB": " 2.5 ",
            "logsIngestionRateLimitInMBPerSecond": "",
            "tracesIngestionRateLimitInMBPerSecond": null,
        }));
        assert_eq!(budgets["totalDailyIngestionBudgetInGB"], 16);
        assert_eq!(budgets["profilesDailyIngestionBudgetInGB"], 2.5);
        assert_eq!(budgets["logsIngestionRateLimitInMBPerSecond"], Value::Null);
        assert_eq!(
            budgets["tracesIngestionRateLimitInMBPerSecond"],
            Value::Null
        );

        let percent = "The warning threshold must be a whole percent from 1 to 99.";
        for taken in ["50.0", "5e1", "+50", " 50 "] {
            let saved = stored(json!({ "telemetryIngestionBudgetWarningPercent": taken }));
            assert_eq!(
                saved["telemetryIngestionBudgetWarningPercent"], 50,
                "{taken}"
            );
        }
        for wrong in [json!(100), json!(0), json!(50.5), json!("abc"), json!(" ")] {
            let data = json!({ "telemetryIngestionBudgetWarningPercent": wrong });
            assert_eq!(refused(data), percent, "{wrong}");
        }
        let empty = stored(json!({ "telemetryIngestionBudgetWarningPercent": "" }));
        assert_eq!(empty["telemetryIngestionBudgetWarningPercent"], Value::Null);

        let time = "The reset time must be a time of day on the 24-hour clock, written HH:MM, for example 00:00 or 18:30.";
        for (written, kept) in [("9:30", "09:30"), (" 18:30 ", "18:30"), ("00:00", "00:00")] {
            let saved = stored(json!({ "telemetryIngestionBudgetResetTime": written }));
            assert_eq!(
                saved["telemetryIngestionBudgetResetTime"], kept,
                "{written}"
            );
        }
        for wrong in ["+9:30", "12:+5", "24:00", "9:5", "123:00", " "] {
            let data = json!({ "telemetryIngestionBudgetResetTime": wrong });
            assert_eq!(refused(data), time, "{wrong}");
        }
        let zone = "The reset time zone must be an IANA time zone, for example UTC, Europe/Berlin or America/New_York.";
        let saved = stored(json!({ "telemetryIngestionBudgetResetTimezone": " europe/berlin " }));
        assert_eq!(
            saved["telemetryIngestionBudgetResetTimezone"],
            "Europe/Berlin"
        );
        assert_eq!(
            refused(json!({ "telemetryIngestionBudgetResetTimezone": "Mars/Olympus" })),
            zone
        );
        assert_eq!(
            refused(json!({ "telemetryIngestionBudgetResetTimezone": 5 })),
            zone
        );
        let none = stored(
            json!({ "telemetryIngestionBudgetResetTimezone": "", "telemetryIngestionBudgetResetTime": null }),
        );
        assert_eq!(none["telemetryIngestionBudgetResetTimezone"], Value::Null);
        assert_eq!(none["telemetryIngestionBudgetResetTime"], Value::Null);
    }

    #[test]
    fn provider_ses_and_telemetry_budget_validations_work() {
        let mut ses = map_of(json!({
            "amazonSesAuthenticationType": "Server IAM Role",
            "amazonSesAccessKeyId": "AKIAOLD",
            "amazonSesSecretAccessKey": "secret",
        }));
        assert!(validate_twilio_and_provider_settings(&mut ses, false).is_ok());
        assert_eq!(ses.get("amazonSesAccessKeyId"), Some(&Value::Null));
        assert_eq!(ses.get("amazonSesSecretAccessKey"), Some(&Value::Null));

        let mut bad_voice = map_of(json!({ "twilioCallVoice": "UnknownVoice" }));
        assert!(validate_twilio_and_provider_settings(&mut bad_voice, false).is_err());

        let mut cloud_only = map_of(json!({ "letProjectsChooseCallVoice": true }));
        assert!(validate_twilio_and_provider_settings(&mut cloud_only, true).is_err());
        assert!(validate_twilio_and_provider_settings(&mut cloud_only, false).is_ok());

        let mut bad_budget = map_of(json!({
            "telemetryIngestionBudgetWarningPercent": 100,
        }));
        assert!(validate_global_telemetry_budgets(&mut bad_budget).is_err());

        let mut bad_tz = map_of(json!({
            "telemetryIngestionBudgetResetTimezone": "Mars/Olympus",
        }));
        assert!(validate_global_telemetry_budgets(&mut bad_tz).is_err());

        let mut good_budget = map_of(json!({
            "telemetryIngestionBudgetMonthlyGb": 250,
            "telemetryIngestionBudgetWarningPercent": 80,
            "telemetryIngestionBudgetResetTime": "06:30",
            "telemetryIngestionBudgetResetTimezone": "America/New_York",
        }));
        assert!(validate_global_telemetry_budgets(&mut good_budget).is_ok());
    }

    #[test]
    fn session_length_validation_matches_ou_auth_and_node_refusals() {
        let valid = map_of(json!({
            "sessionLengthInMinutes": 15,
            "sessionIdleTimeoutInMinutes": 43200,
            "useSeparateSsoSessionLengths": true,
            "ssoSessionLengthInMinutes": 525600,
            "ssoSessionIdleTimeoutInMinutes": null,
        }));
        assert!(validate_session_lengths(&valid).is_ok());

        let exact_float_int = map_of(json!({
            "sessionLengthInMinutes": 60.0,
            "sessionIdleTimeoutInMinutes": 30.0,
        }));
        assert!(validate_session_lengths(&exact_float_int).is_ok());

        // Session length refusals (below min, above max, string, fractional, boolean).
        for bad in [
            json!(14),
            json!(525601),
            json!("60"),
            json!(60.5),
            json!(true),
        ] {
            for col in ["sessionLengthInMinutes", "ssoSessionLengthInMinutes"] {
                let row = map_of(json!({ col: bad }));
                let result = validate_session_lengths(&row);
                assert!(
                    matches!(&result, Err(DbError::BadData(msg)) if msg == SESSION_LENGTH_PROBLEM),
                    "expected BadData({SESSION_LENGTH_PROBLEM}) for {col}={bad}, got {result:?}"
                );
            }
        }

        // Idle timeout refusals (below min, above max, string, fractional, boolean).
        for bad in [
            json!(14),
            json!(43201),
            json!("30"),
            json!(30.25),
            json!(false),
        ] {
            for col in [
                "sessionIdleTimeoutInMinutes",
                "ssoSessionIdleTimeoutInMinutes",
            ] {
                let row = map_of(json!({ col: bad }));
                let result = validate_session_lengths(&row);
                assert!(
                    matches!(&result, Err(DbError::BadData(msg)) if msg == SESSION_IDLE_TIMEOUT_PROBLEM),
                    "expected BadData({SESSION_IDLE_TIMEOUT_PROBLEM}) for {col}={bad}, got {result:?}"
                );
            }
        }

        // `useSeparateSsoSessionLengths` must be boolean or null.
        let null_flag = map_of(json!({ "useSeparateSsoSessionLengths": null }));
        assert!(validate_session_lengths(&null_flag).is_ok());
        for bad in [json!("true"), json!(1), json!(0), json!([])] {
            let row = map_of(json!({ "useSeparateSsoSessionLengths": bad }));
            let result = validate_session_lengths(&row);
            assert!(
                matches!(&result, Err(DbError::BadData(msg)) if msg == SEPARATE_SSO_SESSION_LENGTHS_PROBLEM),
                "expected BadData({SEPARATE_SSO_SESSION_LENGTHS_PROBLEM}) for flag={bad}, got {result:?}"
            );
        }
    }

    #[test]
    fn integer_parsing_choices_formatting_and_retention_validation_cover_edges() {
        assert_eq!(parse_integer_value("x", &json!(10)).ok(), Some(10));
        assert_eq!(parse_integer_value("x", &json!(10.0)).ok(), Some(10));
        assert!(parse_integer_value("x", &json!(10.5)).is_err());
        assert_eq!(parse_integer_value("x", &json!("-42")).ok(), Some(-42));
        assert!(parse_integer_value("x", &json!("abc")).is_err());
        assert!(parse_integer_value("x", &json!(true)).is_err());

        assert_eq!(format_choices_list(&[]), "");
        assert_eq!(format_choices_list(&[30]), "30");
        assert_eq!(format_choices_list(&[30, 90, 365]), "30, 90 or 365");

        assert!(is_empty_retention_value(&Value::Null));
        assert!(is_empty_retention_value(&json!("  ")));
        assert!(is_empty_retention_value(&json!("0")));
        assert!(is_empty_retention_value(&json!(0)));
        assert!(is_empty_retention_value(&json!(0.0)));
        assert!(!is_empty_retention_value(&json!(30)));
        assert!(!is_empty_retention_value(&json!(false)));

        let mut row = map_of(json!({ "notificationLogRetentionInDays": "0" }));
        assert!(validate_choice_log_retentions(&mut row).is_ok());
        assert_eq!(
            row.get("notificationLogRetentionInDays"),
            Some(&Value::Null)
        );

        let mut row_bad = map_of(json!({ "notificationLogRetentionInDays": 17 }));
        assert!(validate_choice_log_retentions(&mut row_bad).is_err());
    }

    #[test]
    fn global_config_gateway_telegram_budget_and_retention_validators_cover_edges() {
        assert!(format!(
            "{:?}",
            GlobalConfigHooks::new(None, AccessChangeRelay::new())
        )
        .contains("GlobalConfigHooks"));

        // BudgetValueKind::RateLimit & integer/percentage edge errors
        assert!(budget_value_problem(&json!(10), BudgetValueKind::RateLimit).is_none());
        assert!(budget_value_problem(&json!(-1), BudgetValueKind::RateLimit).is_some());
        assert!(parse_integer_value("col", &json!("99999999999999999999999999")).is_err());
        assert!(parse_integer_value("col", &json!(1e300)).is_err());

        // Telegram webhook secret validation
        assert!(validate_telegram_secret(&mut map_of(
            json!({ "telegramWebhookSecretToken": null })
        ))
        .is_ok());
        assert!(validate_telegram_secret(&mut map_of(
            json!({ "telegramWebhookSecretToken": 123 })
        ))
        .is_err());
        let mut blank_tg = map_of(json!({ "telegramWebhookSecretToken": "   " }));
        assert!(validate_telegram_secret(&mut blank_tg).is_ok());
        assert_eq!(blank_tg.get("telegramWebhookSecretToken"), Some(&json!("")));

        // Call & SMS gateway URL validation
        assert!(validate_gateway_url(&mut map_of(json!({ "callAndSmsGatewayUrl": null }))).is_ok());
        assert!(validate_gateway_url(&mut map_of(json!({ "callAndSmsGatewayUrl": 123 }))).is_err());
        let mut blank_gw = map_of(json!({ "callAndSmsGatewayUrl": "   " }));
        assert!(validate_gateway_url(&mut blank_gw).is_ok());
        assert_eq!(blank_gw.get("callAndSmsGatewayUrl"), Some(&Value::Null));
        assert!(
            validate_gateway_url(&mut map_of(json!({ "callAndSmsGatewayUrl": "not a url" })))
                .is_err()
        );
        assert!(validate_gateway_url(&mut map_of(
            json!({ "callAndSmsGatewayUrl": "http://[::1]:8080/send" })
        ))
        .is_err());
        assert!(validate_gateway_url(&mut map_of(
            json!({ "callAndSmsGatewayUrl": "https://[2001:db8::1]/send" })
        ))
        .is_ok());

        // Retention pair validation (upper bound & unbounded)
        assert!(validate_retention_pair(
            &mut map_of(json!({ "minCol": null, "maxCol": null })),
            None,
            "minCol",
            "maxCol",
            Some(365),
            None,
        )
        .is_ok());
        assert!(validate_retention_pair(
            &mut map_of(json!({ "maxCol": 500 })),
            None,
            "minCol",
            "maxCol",
            Some(365),
            None,
        )
        .is_err());
        assert!(validate_retention_pair(
            &mut map_of(json!({ "maxCol": 0 })),
            None,
            "minCol",
            "maxCol",
            None,
            None,
        )
        .is_err());

        // Session length non-number/non-string fallback
        assert!(session_length_setting_problem("unknownColumn", Some(&json!(10))).is_none());
    }
}
