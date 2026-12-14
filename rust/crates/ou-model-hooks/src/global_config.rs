//! Hooks for `GlobalConfig` (Node's `GlobalConfigService`).
//!
//! - Strips root-only columns from `select`, `query`, and returned rows for non-root callers.
//! - Rejects non-root writes to root-only column groups on create and update (`NotAuthorized`).
//! - Validates `telegramWebhookSecretToken`, ClickHouse pruning percentages, telemetry/incident/alert
//!   retention bounds, session length bounds, and `callAndSmsGatewayUrl` (SSRF/URL checks).
//! - Announces access changes via `deps.access_changes` (`MasterApiKeyChanged`, `SignInRulesChanged`,
//!   `SessionLengthsChanged`) and bumps Valkey cache generations on update.

use crate::cache_generations::{bump_cache_generation, DEFAULT_GENERATION_TTL};
use crate::deps::HookCache;
use crate::js;
use async_trait::async_trait;
use ou_db_pg::{
    AccessChange, AccessChangeAnnouncer, AccessChangeRelay, CreateBy, DbError, FindBy, HookContext,
    InteractionProps, ModelHooks, OnCreate, OnFind, OnUpdate, PgRow, UpdateBy,
};
use ou_http_kit::ssrf::{classify_ip, is_forbidden_hostname, AddressTier};
use serde_json::{Map, Value};
use std::net::IpAddr;
use std::sync::Arc;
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
    "notificationLogRetentionInDays",
    "runLogRetentionInDays",
    "fullCheckRetentionInDays",
    "aiHistoryRetentionInDays",
    "monitorStatusHistoryRetentionInDays",
];

/// Model hooks for `GlobalConfig`.
#[derive(Clone, Default)]
pub struct GlobalConfigHooks {
    cache: Option<Arc<dyn HookCache>>,
    access_changes: AccessChangeRelay,
}

impl std::fmt::Debug for GlobalConfigHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GlobalConfigHooks")
            .field("cache", &self.cache.is_some())
            .field("access_changes", &self.access_changes)
            .finish()
    }
}

impl GlobalConfigHooks {
    /// Creates `GlobalConfigHooks` with the shared cache and access-change relay.
    pub fn new(cache: Option<Arc<dyn HookCache>>, access_changes: AccessChangeRelay) -> Self {
        Self {
            cache,
            access_changes,
        }
    }
}

fn root_no_hooks() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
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
        _ => Err(DbError::BadData(format!(
            "{column} must be a whole number."
        ))),
    }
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

fn validate_session_lengths(data: &PgRow) -> Result<(), DbError> {
    for col in ["sessionLengthInMinutes", "ssoSessionLengthInMinutes"] {
        if let Some(val) = data.get(col).filter(|v| !v.is_null()) {
            let mins = parse_integer_value(col, val)?;
            if !(MIN_SESSION_MINUTES..=MAX_SESSION_MINUTES).contains(&mins) {
                return Err(DbError::BadData(format!(
                    "{col} must be a positive whole number between {MIN_SESSION_MINUTES} and {MAX_SESSION_MINUTES} minutes."
                )));
            }
        }
    }
    for col in [
        "sessionIdleTimeoutInMinutes",
        "ssoSessionIdleTimeoutInMinutes",
    ] {
        if let Some(val) = data.get(col).filter(|v| !v.is_null()) {
            let mins = parse_integer_value(col, val)?;
            if !(MIN_SESSION_MINUTES..=MAX_SESSION_IDLE_MINUTES).contains(&mins) {
                return Err(DbError::BadData(format!(
                    "{col} must be a positive whole number between {MIN_SESSION_MINUTES} and {MAX_SESSION_IDLE_MINUTES} minutes."
                )));
            }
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
) -> Result<(), DbError> {
    let default_supplied = data.contains_key(default_col);
    let max_supplied = data.contains_key(max_col);

    let parsed_default = match data.get(default_col) {
        Some(v) if !v.is_null() => {
            let n = parse_integer_value(default_col, v)?;
            if n < 1 || max_upper.is_some_and(|u| n > u) {
                return Err(DbError::BadData(match max_upper {
                    Some(u) => format!("{default_col} must be a whole number between 1 and {u}."),
                    None => format!("{default_col} must be a positive whole number."),
                }));
            }
            Some(n)
        }
        Some(_) => None,
        None => existing
            .and_then(|row| row.get(default_col))
            .and_then(Value::as_i64),
    };

    let parsed_max = match data.get(max_col) {
        Some(v) if !v.is_null() => {
            let n = parse_integer_value(max_col, v)?;
            if n < 1 || max_upper.is_some_and(|u| n > u) {
                return Err(DbError::BadData(match max_upper {
                    Some(u) => format!("{max_col} must be a whole number between 1 and {u}."),
                    None => format!("{max_col} must be a positive whole number."),
                }));
            }
            Some(n)
        }
        Some(_) => None,
        None => existing
            .and_then(|row| row.get(max_col))
            .and_then(Value::as_i64),
    };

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
    existing_query: Option<&Map<String, Value>>,
) -> Result<(), DbError> {
    validate_telegram_secret(data)?;
    validate_session_lengths(data)?;
    validate_gateway_url(data)?;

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

    let existing =
        if let (true, Some(query)) = (touches_pruning || touches_retention_pairs, existing_query) {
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
                    &root_no_hooks(),
                    false,
                )
                .await?;
            found.rows.into_iter().next()
        } else {
            None
        };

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
        )?;
        validate_retention_pair(
            data,
            existing.as_ref(),
            "defaultIncidentRetentionInDays",
            "maxIncidentRetentionInDays",
            None,
        )?;
        validate_retention_pair(
            data,
            existing.as_ref(),
            "defaultAlertRetentionInDays",
            "maxAlertRetentionInDays",
            None,
        )?;
    }

    Ok(())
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
        validate_config_write(ctx, &mut create_by.data, None).await?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_no_root_only_writes(&update_by.data, &update_by.props)?;
        let query = update_by.query.clone();
        validate_config_write(ctx, &mut update_by.data, Some(&query)).await?;
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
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

        Ok(())
    }
}
