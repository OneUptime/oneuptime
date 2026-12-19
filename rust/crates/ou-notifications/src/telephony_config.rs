//! Unified server telephony/messaging configuration loader (environment first,
//! else `GlobalConfig` per send/request), high-risk country pricing, GSM-7 owner
//! SMS shortening (`NotificationSms`), owner email burst bundling (`EmailRollupWriter`),
//! user-local timestamp formatting, and channel verification message builders
//! (`#14451`, `#14454`, `#14455`, `#14422`).

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::{find_table, InteractionProps, PgRow, PgService};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::email_log::clip_text;
use crate::email_templates::EmailEnvelope;
use crate::router::alt_callbacks::{
    parse_telephony_provider_kind, project_call_sms_config_to_alternative_config,
};
use crate::router::stores::ProjectCallSmsConfigRecord;
use crate::tzif::to_local_wall_clock;
use crate::voice_sms::{
    write_code_for_call, AlternativeProviderConfig, CallAndSmsGatewayClient, TelephonyProviderKind,
    TwilioClient, TwimlStep,
};

const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

// ============================================================================
// 1. Unified Server Telephony & Messaging Loader (#14454 Finding 3, #14455 Finding 5)
// ============================================================================

/// Server-wide Twilio account configuration resolved from environment or `GlobalConfig`.
#[derive(Debug, Clone)]
pub struct ServerTwilioConfig {
    pub account_sid: String,
    pub auth_token: String,
    pub primary_phone_number: String,
    pub secondary_phone_numbers: Vec<String>,
    pub sms_phone_numbers: Vec<String>,
    pub used_for: String,
    pub call_voice: Option<String>,
}

impl ServerTwilioConfig {
    /// Whether this server Twilio account is permitted to send SMS (`usedFor` parity).
    pub fn can_send_sms(&self) -> bool {
        let u = self.used_for.trim();
        u.is_empty()
            || u.eq_ignore_ascii_case("Calls and SMS")
            || u.eq_ignore_ascii_case("SMS only")
            || u.eq_ignore_ascii_case("SmsOnly")
            || u.eq_ignore_ascii_case("Both")
    }

    /// Whether this server Twilio account is permitted to place voice calls (`usedFor` parity).
    pub fn can_send_calls(&self) -> bool {
        let u = self.used_for.trim();
        u.is_empty()
            || u.eq_ignore_ascii_case("Calls and SMS")
            || u.eq_ignore_ascii_case("Calls only")
            || u.eq_ignore_ascii_case("CallsOnly")
            || u.eq_ignore_ascii_case("Both")
    }

    /// Preferred "From" phone number for SMS sends (first SMS-specific number, else primary).
    pub fn sms_from_number(&self) -> &str {
        self.sms_phone_numbers
            .first()
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.primary_phone_number)
    }

    /// Builds a [`TwilioClient`] for SMS (`is_call == false`) or voice calls (`is_call == true`).
    pub fn to_client(&self, is_call: bool, base_url_override: Option<String>) -> TwilioClient {
        let from = if is_call {
            self.primary_phone_number.clone()
        } else {
            self.sms_from_number().to_owned()
        };
        TwilioClient::new(
            self.account_sid.clone(),
            self.auth_token.clone(),
            from,
            base_url_override,
        )
    }
}

/// Server-wide WhatsApp Cloud API configuration resolved from `GlobalConfig` / environment.
#[derive(Debug, Clone, Default)]
pub struct ServerWhatsAppConfig {
    pub access_token: Option<String>,
    pub phone_number_id: Option<String>,
    pub app_secret: Option<String>,
    pub webhook_verify_token: Option<String>,
}

/// Server-wide Telegram Bot configuration resolved from `GlobalConfig`.
#[derive(Debug, Clone, Default)]
pub struct ServerTelegramConfig {
    pub bot_token: Option<String>,
    pub bot_username: Option<String>,
    pub webhook_secret_token: Option<String>,
    pub poll_for_updates: bool,
}

/// Server-wide Call & SMS Gateway configuration resolved from `GlobalConfig` / environment.
#[derive(Debug, Clone)]
pub struct ServerGatewayConfig {
    pub url: String,
    pub secret: String,
}

impl ServerGatewayConfig {
    pub fn to_client(&self) -> CallAndSmsGatewayClient {
        CallAndSmsGatewayClient::new(self.url.clone(), self.secret.clone())
    }
}

/// Complete server-level telephony, WhatsApp, and Telegram configuration read fresh
/// per send/request (environment overrides `GlobalConfig`, matching Node's `Config.ts`).
#[derive(Debug, Clone, Default)]
pub struct ServerTelephonyConfig {
    pub twilio: Option<ServerTwilioConfig>,
    pub gateway: Option<ServerGatewayConfig>,
    pub sms_alt_provider: Option<AlternativeProviderConfig>,
    pub call_alt_provider: Option<AlternativeProviderConfig>,
    pub whatsapp: ServerWhatsAppConfig,
    pub telegram: ServerTelegramConfig,
}

impl ServerTelephonyConfig {
    /// Returns `(account_sid, auth_token, from_number)` when server Twilio is configured
    /// and allowed for SMS (`is_call == false`) or calls (`is_call == true`).
    pub fn twilio_credentials(&self, is_call: bool) -> Option<(String, String, String)> {
        let tw = self.twilio.as_ref()?;
        if is_call {
            if !tw.can_send_calls() || tw.primary_phone_number.is_empty() {
                return None;
            }
            Some((
                tw.account_sid.clone(),
                tw.auth_token.clone(),
                tw.primary_phone_number.clone(),
            ))
        } else {
            if !tw.can_send_sms() {
                return None;
            }
            let from = tw.sms_from_number();
            if from.is_empty() {
                return None;
            }
            Some((
                tw.account_sid.clone(),
                tw.auth_token.clone(),
                from.to_owned(),
            ))
        }
    }

    /// Returns server Twilio auth token if configured (for webhook verification).
    pub fn twilio_auth_token(&self) -> Option<&str> {
        self.twilio
            .as_ref()
            .map(|t| t.auth_token.as_str())
            .filter(|s| !s.is_empty())
    }

    /// Returns `(url, secret)` when Call & SMS Gateway is configured on this server.
    pub fn gateway_config(&self) -> Option<(String, String)> {
        let gw = self.gateway.as_ref()?;
        Some((gw.url.clone(), gw.secret.clone()))
    }

    /// Collects candidate webhook/signing secrets from server-level alternative provider configs
    /// matching `kind`.
    pub fn collect_alt_provider_secrets(&self, kind: TelephonyProviderKind) -> Vec<String> {
        let mut out = Vec::new();
        for cfg in [
            self.sms_alt_provider.as_ref(),
            self.call_alt_provider.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            if cfg.kind != kind {
                continue;
            }
            if !cfg.api_key.is_empty() && !out.contains(&cfg.api_key) {
                out.push(cfg.api_key.clone());
            }
            if let Some(sec) = cfg.api_secret.as_deref().filter(|s| !s.is_empty()) {
                if !out.iter().any(|x| x == sec) {
                    out.push(sec.to_owned());
                }
            }
        }
        out
    }
}

fn split_csv_numbers(raw: Option<&str>) -> Vec<String> {
    raw.unwrap_or("")
        .split([',', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn non_empty_env(get_env: &dyn Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    get_env(name)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

fn parse_env_alt_provider(
    get_env: &dyn Fn(&str) -> Option<String>,
    provider_key: &str,
    config_json_key: &str,
    secrets_json_key: &str,
    is_call: bool,
) -> Option<AlternativeProviderConfig> {
    let raw_kind = non_empty_env(get_env, provider_key)?;
    let kind = parse_telephony_provider_kind(&raw_kind)?;
    if kind == TelephonyProviderKind::Twilio {
        return None;
    }
    let cfg_val: Option<Value> = non_empty_env(get_env, config_json_key)
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let secrets_str = non_empty_env(get_env, secrets_json_key);
    let rec = ProjectCallSmsConfigRecord {
        id: GLOBAL_CONFIG_ID.to_string(),
        project_id: GLOBAL_CONFIG_ID.to_string(),
        provider_type: Some(raw_kind),
        twilio_account_sid: None,
        twilio_auth_token: None,
        twilio_primary_phone_number: None,
        twilio_call_voice: non_empty_env(get_env, "GLOBAL_TWILIO_CALL_VOICE"),
        provider_config: cfg_val,
        provider_secrets: secrets_str,
    };
    project_call_sms_config_to_alternative_config(&rec, is_call)
}

fn pg_row_str(row: &PgRow, col: &str) -> Option<String> {
    let val = row.get(col)?;
    if val.is_null() {
        return None;
    }
    if let Some(s) = val.as_str() {
        let t = s.trim();
        return (!t.is_empty()).then(|| t.to_owned());
    }
    if let Some(obj) = val.as_object() {
        if let Some(s) = obj.get("value").and_then(Value::as_str) {
            let t = s.trim();
            return (!t.is_empty()).then(|| t.to_owned());
        }
    }
    None
}

/// Loads [`ServerTelephonyConfig`] from environment first, falling back to `GlobalConfig`
/// via [`PgService`] (which automatically decrypts every encrypted `GlobalConfig` column).
pub async fn load_server_telephony_config_via_service(
    service: &PgService,
    get_env: &(dyn Fn(&str) -> Option<String> + Sync),
) -> ServerTelephonyConfig {
    let mut cfg = load_env_telephony_portion(get_env);

    let Some(table) = find_table("GlobalConfig") else {
        return cfg;
    };
    let row = match service
        .find_one_by_id(table, GLOBAL_CONFIG_ID, None, &InteractionProps::root())
        .await
    {
        Ok(Some(row)) => row,
        _ => return cfg,
    };

    if cfg.twilio.is_none() {
        if let (Some(sid), Some(tok), Some(primary)) = (
            pg_row_str(&row, "twilioAccountSID"),
            pg_row_str(&row, "twilioAuthToken"),
            pg_row_str(&row, "twilioPrimaryPhoneNumber"),
        ) {
            cfg.twilio = Some(ServerTwilioConfig {
                account_sid: sid,
                auth_token: tok,
                primary_phone_number: primary,
                secondary_phone_numbers: split_csv_numbers(
                    pg_row_str(&row, "twilioSecondaryPhoneNumbers").as_deref(),
                ),
                sms_phone_numbers: split_csv_numbers(
                    pg_row_str(&row, "twilioSmsPhoneNumbers").as_deref(),
                ),
                used_for: pg_row_str(&row, "twilioUsedFor")
                    .unwrap_or_else(|| "Calls and SMS".to_owned()),
                call_voice: pg_row_str(&row, "twilioCallVoice"),
            });
        }
    }

    let gw_provider = pg_row_str(&row, "callAndSmsProvider");
    let gw_url = pg_row_str(&row, "callAndSmsGatewayUrl");
    let gw_secret = pg_row_str(&row, "callAndSmsGatewaySecret");
    if cfg.gateway.is_none() {
        let is_gateway_mode = gw_provider.as_deref().is_some_and(|p| {
            p.eq_ignore_ascii_case("Gateway") || p.eq_ignore_ascii_case("CallAndSmsGateway")
        });
        if is_gateway_mode || (gw_url.is_some() && gw_secret.is_some()) {
            if let (Some(url), Some(secret)) = (gw_url.clone(), gw_secret.clone()) {
                cfg.gateway = Some(ServerGatewayConfig { url, secret });
            }
        }
    }

    if cfg.sms_alt_provider.is_none() {
        if let Some(sms_prov) = pg_row_str(&row, "smsProvider") {
            let rec = ProjectCallSmsConfigRecord {
                id: GLOBAL_CONFIG_ID.to_string(),
                project_id: GLOBAL_CONFIG_ID.to_string(),
                provider_type: Some(sms_prov),
                twilio_account_sid: None,
                twilio_auth_token: None,
                twilio_primary_phone_number: None,
                twilio_call_voice: pg_row_str(&row, "twilioCallVoice"),
                provider_config: row
                    .get("smsProviderConfig")
                    .cloned()
                    .filter(|v| !v.is_null()),
                provider_secrets: pg_row_str(&row, "smsProviderSecrets"),
            };
            cfg.sms_alt_provider = project_call_sms_config_to_alternative_config(&rec, false);
        } else if let Some(ref gw) = cfg.gateway {
            cfg.sms_alt_provider = Some(gateway_to_alt_config(gw));
        }
    }

    if cfg.call_alt_provider.is_none() {
        if let Some(call_prov) = pg_row_str(&row, "callProvider") {
            let rec = ProjectCallSmsConfigRecord {
                id: GLOBAL_CONFIG_ID.to_string(),
                project_id: GLOBAL_CONFIG_ID.to_string(),
                provider_type: Some(call_prov),
                twilio_account_sid: None,
                twilio_auth_token: None,
                twilio_primary_phone_number: None,
                twilio_call_voice: pg_row_str(&row, "twilioCallVoice"),
                provider_config: row
                    .get("callProviderConfig")
                    .cloned()
                    .filter(|v| !v.is_null()),
                provider_secrets: pg_row_str(&row, "callProviderSecrets"),
            };
            cfg.call_alt_provider = project_call_sms_config_to_alternative_config(&rec, true);
        } else if let Some(ref gw) = cfg.gateway {
            cfg.call_alt_provider = Some(gateway_to_alt_config(gw));
        }
    }

    cfg.whatsapp = ServerWhatsAppConfig {
        access_token: pg_row_str(&row, "metaWhatsAppAccessToken"),
        phone_number_id: pg_row_str(&row, "metaWhatsAppPhoneNumberId"),
        app_secret: pg_row_str(&row, "metaWhatsAppAppSecret"),
        webhook_verify_token: pg_row_str(&row, "metaWhatsAppWebhookVerifyToken"),
    };
    cfg.telegram = ServerTelegramConfig {
        bot_token: pg_row_str(&row, "telegramBotToken"),
        bot_username: pg_row_str(&row, "telegramBotUsername"),
        webhook_secret_token: pg_row_str(&row, "telegramWebhookSecretToken"),
        poll_for_updates: row
            .get("telegramPollForUpdates")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    };

    cfg
}

/// Loads [`ServerTelephonyConfig`] from environment first, else `GlobalConfig` via raw `PgPool`
/// and a caller-provided decryption closure (for `ou-workers` / `ou-domain-incidents`).
pub async fn load_server_telephony_config_with_pool<F>(
    pool: &PgPool,
    get_env: &(dyn Fn(&str) -> Option<String> + Sync),
    decrypt: F,
) -> ServerTelephonyConfig
where
    F: Fn(Option<String>) -> Option<String> + Send + Sync,
{
    let mut cfg = load_env_telephony_portion(get_env);

    let row = match sqlx::query(
        r#"SELECT "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber",
                  "twilioSecondaryPhoneNumbers", "twilioSmsPhoneNumbers", "twilioUsedFor",
                  "twilioCallVoice", "callAndSmsProvider", "callAndSmsGatewayUrl",
                  "callAndSmsGatewaySecret", "smsProvider", "smsProviderConfig",
                  "smsProviderSecrets", "callProvider", "callProviderConfig",
                  "callProviderSecrets", "metaWhatsAppAccessToken", "metaWhatsAppPhoneNumberId",
                  "metaWhatsAppAppSecret", "metaWhatsAppWebhookVerifyToken",
                  "telegramBotToken", "telegramBotUsername", "telegramWebhookSecretToken",
                  COALESCE("telegramPollForUpdates", FALSE) AS "telegramPollForUpdates"
           FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(row)) => row,
        _ => return cfg,
    };

    let str_col = |col: &str| -> Option<String> {
        row.try_get::<Option<String>, _>(col)
            .ok()
            .flatten()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    let dec_col = |col: &str| -> Option<String> { decrypt(str_col(col)) };

    if cfg.twilio.is_none() {
        if let (Some(sid), Some(tok), Some(primary)) = (
            str_col("twilioAccountSID"),
            dec_col("twilioAuthToken"),
            str_col("twilioPrimaryPhoneNumber"),
        ) {
            cfg.twilio = Some(ServerTwilioConfig {
                account_sid: sid,
                auth_token: tok,
                primary_phone_number: primary,
                secondary_phone_numbers: split_csv_numbers(
                    str_col("twilioSecondaryPhoneNumbers").as_deref(),
                ),
                sms_phone_numbers: split_csv_numbers(str_col("twilioSmsPhoneNumbers").as_deref()),
                used_for: str_col("twilioUsedFor").unwrap_or_else(|| "Calls and SMS".to_owned()),
                call_voice: str_col("twilioCallVoice"),
            });
        }
    }

    let gw_provider = str_col("callAndSmsProvider");
    let gw_url = str_col("callAndSmsGatewayUrl");
    let gw_secret = dec_col("callAndSmsGatewaySecret");
    if cfg.gateway.is_none() {
        let is_gateway_mode = gw_provider.as_deref().is_some_and(|p| {
            p.eq_ignore_ascii_case("Gateway") || p.eq_ignore_ascii_case("CallAndSmsGateway")
        });
        if is_gateway_mode || (gw_url.is_some() && gw_secret.is_some()) {
            if let (Some(url), Some(secret)) = (gw_url, gw_secret) {
                cfg.gateway = Some(ServerGatewayConfig { url, secret });
            }
        }
    }

    if cfg.sms_alt_provider.is_none() {
        if let Some(sms_prov) = str_col("smsProvider") {
            let rec = ProjectCallSmsConfigRecord {
                id: GLOBAL_CONFIG_ID.to_string(),
                project_id: GLOBAL_CONFIG_ID.to_string(),
                provider_type: Some(sms_prov),
                twilio_account_sid: None,
                twilio_auth_token: None,
                twilio_primary_phone_number: None,
                twilio_call_voice: str_col("twilioCallVoice"),
                provider_config: row
                    .try_get::<Option<Value>, _>("smsProviderConfig")
                    .ok()
                    .flatten(),
                provider_secrets: dec_col("smsProviderSecrets"),
            };
            cfg.sms_alt_provider = project_call_sms_config_to_alternative_config(&rec, false);
        } else if let Some(ref gw) = cfg.gateway {
            cfg.sms_alt_provider = Some(gateway_to_alt_config(gw));
        }
    }

    if cfg.call_alt_provider.is_none() {
        if let Some(call_prov) = str_col("callProvider") {
            let rec = ProjectCallSmsConfigRecord {
                id: GLOBAL_CONFIG_ID.to_string(),
                project_id: GLOBAL_CONFIG_ID.to_string(),
                provider_type: Some(call_prov),
                twilio_account_sid: None,
                twilio_auth_token: None,
                twilio_primary_phone_number: None,
                twilio_call_voice: str_col("twilioCallVoice"),
                provider_config: row
                    .try_get::<Option<Value>, _>("callProviderConfig")
                    .ok()
                    .flatten(),
                provider_secrets: dec_col("callProviderSecrets"),
            };
            cfg.call_alt_provider = project_call_sms_config_to_alternative_config(&rec, true);
        } else if let Some(ref gw) = cfg.gateway {
            cfg.call_alt_provider = Some(gateway_to_alt_config(gw));
        }
    }

    cfg.whatsapp = ServerWhatsAppConfig {
        access_token: dec_col("metaWhatsAppAccessToken"),
        phone_number_id: str_col("metaWhatsAppPhoneNumberId"),
        app_secret: dec_col("metaWhatsAppAppSecret"),
        webhook_verify_token: dec_col("metaWhatsAppWebhookVerifyToken"),
    };
    cfg.telegram = ServerTelegramConfig {
        bot_token: dec_col("telegramBotToken"),
        bot_username: str_col("telegramBotUsername"),
        webhook_secret_token: dec_col("telegramWebhookSecretToken"),
        poll_for_updates: row
            .try_get::<bool, _>("telegramPollForUpdates")
            .unwrap_or(false),
    };

    cfg
}

fn load_env_telephony_portion(get_env: &dyn Fn(&str) -> Option<String>) -> ServerTelephonyConfig {
    let mut cfg = ServerTelephonyConfig::default();

    if let (Some(sid), Some(tok), Some(primary)) = (
        non_empty_env(get_env, "GLOBAL_TWILIO_ACCOUNT_SID"),
        non_empty_env(get_env, "GLOBAL_TWILIO_AUTH_TOKEN"),
        non_empty_env(get_env, "GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER"),
    ) {
        cfg.twilio = Some(ServerTwilioConfig {
            account_sid: sid,
            auth_token: tok,
            primary_phone_number: primary,
            secondary_phone_numbers: split_csv_numbers(
                non_empty_env(get_env, "GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS").as_deref(),
            ),
            sms_phone_numbers: split_csv_numbers(
                non_empty_env(get_env, "GLOBAL_TWILIO_SMS_PHONE_NUMBERS").as_deref(),
            ),
            used_for: non_empty_env(get_env, "GLOBAL_TWILIO_USED_FOR")
                .unwrap_or_else(|| "Calls and SMS".to_owned()),
            call_voice: non_empty_env(get_env, "GLOBAL_TWILIO_CALL_VOICE"),
        });
    }

    cfg.sms_alt_provider = parse_env_alt_provider(
        get_env,
        "GLOBAL_SMS_PROVIDER",
        "GLOBAL_SMS_PROVIDER_CONFIG_JSON",
        "GLOBAL_SMS_PROVIDER_SECRETS_JSON",
        false,
    );
    cfg.call_alt_provider = parse_env_alt_provider(
        get_env,
        "GLOBAL_CALL_PROVIDER",
        "GLOBAL_CALL_PROVIDER_CONFIG_JSON",
        "GLOBAL_CALL_PROVIDER_SECRETS_JSON",
        true,
    );

    if let Some(ref sms) = cfg.sms_alt_provider {
        if sms.kind == TelephonyProviderKind::Gateway
            && !sms.base_url.is_empty()
            && !sms.api_key.is_empty()
        {
            cfg.gateway = Some(ServerGatewayConfig {
                url: sms.base_url.clone(),
                secret: sms.api_key.clone(),
            });
        }
    }
    if cfg.gateway.is_none() {
        if let Some(ref call) = cfg.call_alt_provider {
            if call.kind == TelephonyProviderKind::Gateway
                && !call.base_url.is_empty()
                && !call.api_key.is_empty()
            {
                cfg.gateway = Some(ServerGatewayConfig {
                    url: call.base_url.clone(),
                    secret: call.api_key.clone(),
                });
            }
        }
    }

    cfg
}

fn gateway_to_alt_config(gw: &ServerGatewayConfig) -> AlternativeProviderConfig {
    AlternativeProviderConfig {
        kind: TelephonyProviderKind::Gateway,
        base_url: gw.url.clone(),
        api_key: gw.secret.clone(),
        api_secret: None,
        from: String::new(),
        region_or_plan: None,
        body_template: None,
        status_callback_url: None,
        answer_url: None,
        voice: None,
        locale: None,
        use_tls: gw.url.starts_with("https://"),
        ..AlternativeProviderConfig::default()
    }
}

// ============================================================================
// 2. High-Risk Country Dialing Codes (#14454 Finding 5)
// ============================================================================

/// Country dialing codes flagged as high-risk for IRSF / SMS pumping fraud
/// (exact parity with `packages/Common/Types/Call/CallRequest.ts:94-126`).
pub const HIGH_RISK_COUNTRY_DIALING_CODES: [&str; 16] = [
    "+92",  // Pakistan
    "+27",  // South Africa
    "+213", // Algeria
    "+371", // Latvia
    "+370", // Lithuania
    "+372", // Estonia
    "+252", // Somalia
    "+232", // Sierra Leone
    "+231", // Liberia
    "+53",  // Cuba
    "+960", // Maldives
    "+992", // Tajikistan
    "+880", // Bangladesh
    "+62",  // Indonesia
    "+84",  // Vietnam
    "+95",  // Myanmar
];

/// Returns `true` when `phone_number` begins with one of OneUptime's 16 high-risk
/// country dialing prefixes (`isHighRiskPhoneNumber`).
pub fn is_high_risk_phone_number(phone_number: &str) -> bool {
    let trimmed = phone_number.trim();
    HIGH_RISK_COUNTRY_DIALING_CODES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}

// ============================================================================
// 3. GSM-7 Owner SMS Shortening (`NotificationSms.ts` + `Gsm7Text.ts`, #14422 Finding 4)
// ============================================================================

/// Standard footer appended to team-member notification SMS (`NOTIFICATION_SMS_TURN_OFF`).
pub const NOTIFICATION_SMS_TURN_OFF: &str = "Turn off in User Settings > Notification Settings.";

/// Formats a team-member notification SMS:
/// `"OneUptime: <sentence> Turn off in User Settings > Notification Settings."`
pub fn build_notification_sms(sentence: &str) -> String {
    format!("OneUptime: {} {NOTIFICATION_SMS_TURN_OFF}", sentence.trim())
}

fn is_gsm7_basic_char(ch: char) -> bool {
    matches!(
        ch,
        '@' | '£'
            | '$'
            | '¥'
            | 'è'
            | 'é'
            | 'ù'
            | 'ì'
            | 'ò'
            | 'Ç'
            | '\n'
            | 'Ø'
            | 'ø'
            | '\r'
            | 'Å'
            | 'å'
            | 'Δ'
            | '_'
            | 'Φ'
            | 'Γ'
            | 'Λ'
            | 'Ω'
            | 'Π'
            | 'Ψ'
            | 'Σ'
            | 'Θ'
            | 'Ξ'
            | 'Æ'
            | 'æ'
            | 'ß'
            | 'É'
            | ' '
            | '!'
            | '"'
            | '#'
            | '¤'
            | '%'
            | '&'
            | '\''
            | '('
            | ')'
            | '*'
            | '+'
            | ','
            | '-'
            | '.'
            | '/'
            | '0'..='9'
            | ':'
            | ';'
            | '<'
            | '='
            | '>'
            | '?'
            | '¡'
            | 'A'..='Z'
            | 'Ä'
            | 'Ö'
            | 'Ñ'
            | 'Ü'
            | '§'
            | '¿'
            | 'a'..='z'
            | 'ä'
            | 'ö'
            | 'ñ'
            | 'ü'
            | 'à'
    )
}

fn is_gsm7_extended_char(ch: char) -> bool {
    matches!(ch, '^' | '{' | '}' | '\\' | '[' | '~' | ']' | '|' | '€')
}

/// Counts SMS segments using GSM-7 (`160/153`) vs UCS-2 (`70/67`).
pub fn count_sms_segments(text: &str) -> u32 {
    if text.is_empty() {
        return 1;
    }
    let mut is_gsm7 = true;
    let mut gsm_units: usize = 0;
    let mut utf16_units: usize = 0;
    for ch in text.chars() {
        utf16_units = utf16_units.saturating_add(ch.len_utf16());
        if is_gsm7_basic_char(ch) {
            gsm_units = gsm_units.saturating_add(1);
        } else if is_gsm7_extended_char(ch) {
            gsm_units = gsm_units.saturating_add(2);
        } else {
            is_gsm7 = false;
        }
    }
    let (units, single, multi) = if is_gsm7 {
        (gsm_units, 160usize, 153usize)
    } else {
        (utf16_units, 70usize, 67usize)
    };
    if units <= single {
        1
    } else {
        u32::try_from(units.div_ceil(multi).max(1)).unwrap_or(u32::MAX)
    }
}

/// Replaces common typographic punctuation, dashes, bullets, arrows, math signs,
/// and non-GSM7 Latin diacritics with GSM-7 look-alikes while preserving URLs and
/// non-Latin scripts (`Gsm7Text.ts` `toGsm7Message`).
pub fn to_gsm7_message(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for token in split_preserving_urls(text) {
        if token.starts_with("http://") || token.starts_with("https://") {
            out.push_str(token);
            continue;
        }
        for ch in token.chars() {
            if is_gsm7_basic_char(ch) || is_gsm7_extended_char(ch) {
                out.push(ch);
                continue;
            }
            if let Some(repl) = gsm7_look_alike(ch) {
                out.push_str(repl);
                continue;
            }
            // Strip invisible formatters and common pictographic emoji; keep non-Latin scripts.
            let cp = ch as u32;
            if is_stripped_symbol_or_emoji(cp) {
                continue;
            }
            out.push(ch);
        }
    }
    // Collapse repeated spaces introduced by stripping emojis/bullets.
    let mut cleaned = String::with_capacity(out.len());
    let mut prev_space = false;
    for ch in out.chars() {
        if ch == ' ' {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
        } else {
            prev_space = false;
            cleaned.push(ch);
        }
    }
    cleaned.trim().to_owned()
}

fn split_preserving_urls(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let next_http = rest.find("http://");
        let next_https = rest.find("https://");
        let url_start = match (next_http, next_https) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let Some(start) = url_start else {
            parts.push(rest);
            break;
        };
        if start > 0 {
            parts.push(&rest[..start]);
        }
        let after_start = &rest[start..];
        let url_end = after_start
            .find(char::is_whitespace)
            .unwrap_or(after_start.len());
        parts.push(&after_start[..url_end]);
        rest = &after_start[url_end..];
    }
    parts
}

fn gsm7_look_alike(ch: char) -> Option<&'static str> {
    Some(match ch {
        '\t' | '\u{00A0}' | '\u{2002}' | '\u{2003}' | '\u{2009}' | '\u{202F}' => " ",
        '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' | '\u{2032}' | '\u{2035}' | '`' | '´'
        | '‹' | '›' => "'",
        '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' | '\u{2033}' | '\u{2036}' | '«' | '»' => {
            "\""
        }
        '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2015}'
        | '\u{2043}' | '\u{2212}' | '\u{2022}' | '\u{2023}' | '\u{2027}' | '\u{00B7}'
        | '\u{2219}' => "-",
        '\u{2026}' => "...",
        '\u{2044}' | '\u{2215}' | '÷' => "/",
        '×' => "x",
        '±' => "+/-",
        '≤' => "<=",
        '≥' => ">=",
        '≠' => "!=",
        '≈' => "~",
        '→' | '⟶' | '➔' | '➜' | '➡' => "->",
        '←' | '⟵' | '⬅' => "<-",
        '↔' => "<->",
        '⇒' => "=>",
        '⇐' => "<=",
        '⇔' => "<=>",
        '©' => "(c)",
        '®' => "(R)",
        '™' => "TM",
        '‼' => "!!",
        '⁉' => "!?",
        '¢' => "c",
        '‰' => " per mille",
        'µ' => "u",
        'á' | 'â' | 'ã' | 'ā' | 'ă' | 'ą' => "a",
        'Á' | 'Â' | 'Ã' | 'À' | 'Ā' | 'Ă' | 'Ą' => "A",
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
        'Ć' | 'Ĉ' | 'Ċ' | 'Č' => "C",
        'đ' | 'ď' => "d",
        'Đ' | 'Ď' => "D",
        'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'È' | 'Ê' | 'Ë' | 'Ē' | 'Ĕ' | 'Ė' | 'Ę' | 'Ě' => "E",
        'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
        'Ì' | 'Í' | 'Î' | 'Ï' | 'Ĩ' | 'Ī' | 'Ĭ' | 'Į' | 'İ' => "I",
        'ł' | 'ĺ' | 'ļ' | 'ľ' => "l",
        'Ł' | 'Ĺ' | 'Ļ' | 'Ľ' => "L",
        'ń' | 'ņ' | 'ň' | 'ŋ' => "n",
        'Ń' | 'Ņ' | 'Ň' | 'Ŋ' => "N",
        'ó' | 'ô' | 'õ' | 'ō' | 'ŏ' | 'ő' => "o",
        'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ō' | 'Ŏ' | 'Ő' => "O",
        'œ' => "oe",
        'Œ' => "OE",
        'ŕ' | 'ŗ' | 'ř' => "r",
        'Ŕ' | 'Ŗ' | 'Ř' => "R",
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => "s",
        'Ś' | 'Ŝ' | 'Ş' | 'Š' | 'Ș' => "S",
        'ţ' | 'ť' | 'ŧ' | 'ț' => "t",
        'Ţ' | 'Ť' | 'Ŧ' | 'Ț' => "T",
        'ú' | 'û' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'Ù' | 'Ú' | 'Û' | 'Ũ' | 'Ū' | 'Ŭ' | 'Ů' | 'Ű' | 'Ų' => "U",
        'ý' | 'ÿ' | 'ŷ' => "y",
        'Ý' | 'Ÿ' | 'Ŷ' => "Y",
        'ź' | 'ż' | 'ž' => "z",
        'Ź' | 'Ż' | 'Ž' => "Z",
        'þ' => "th",
        'Þ' => "TH",
        _ => return None,
    })
}

fn is_stripped_symbol_or_emoji(cp: u32) -> bool {
    matches!(
        cp,
        0x200B..=0x200F
            | 0x202A..=0x202E
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xE000..=0xF8FF
            | 0x1F300..=0x1FAFF
            | 0x2600..=0x27BF
    )
}

/// Prepares an owner notification SMS for sending (`fitNotificationSmsForSending`,
/// `#14422` Finding 4): converts to GSM-7 look-alikes, drops the turn-off footer
/// when doing so fits the message into 1 SMS segment, and caps extremely long owner
/// SMS texts to at most 3 GSM-7 segments (~459 chars) while preserving any trailing URL.
pub fn fit_notification_sms_for_sending(message: &str) -> String {
    let written = to_gsm7_message(message);
    if count_sms_segments(&written) <= 1 {
        return written;
    }
    let ending = format!(" {NOTIFICATION_SMS_TURN_OFF}");
    let trimmed_footer = if let Some(without_turn_off) = written.strip_suffix(&ending) {
        if count_sms_segments(without_turn_off) <= 1 {
            return without_turn_off.to_owned();
        }
        without_turn_off.to_owned()
    } else {
        written.clone()
    };

    // Cap overly long owner SMS messages at 3 segments (~459 GSM-7 chars), keeping any trailing URL.
    const MAX_OWNER_SMS_CHARS: usize = 459;
    if trimmed_footer.chars().count() <= MAX_OWNER_SMS_CHARS {
        return trimmed_footer;
    }
    if let Some(url_idx) = trimmed_footer
        .rfind("https://")
        .or_else(|| trimmed_footer.rfind("http://"))
    {
        let prefix = trimmed_footer[..url_idx].trim_end();
        let url_part = trimmed_footer[url_idx..].trim();
        let url_chars = url_part.chars().count();
        if url_chars + 16 < MAX_OWNER_SMS_CHARS {
            let budget = MAX_OWNER_SMS_CHARS - url_chars - 5;
            let short_prefix: String = prefix.chars().take(budget).collect();
            return format!("{}... {}", short_prefix.trim_end(), url_part);
        }
    }
    let mut clipped: String = trimmed_footer
        .chars()
        .take(MAX_OWNER_SMS_CHARS - 3)
        .collect();
    clipped.push_str("...");
    clipped
}

// ============================================================================
// 4. Owner Email Burst Bundling (`EmailRollupWriter.ts`, #14422 Finding 4)
// ============================================================================

/// First N owner emails per `(project, user, address, category)` in 30 minutes go immediately.
pub const EMAIL_ROLLUP_BURST_THRESHOLD: i64 = 4;

/// Sliding window in minutes for owner email burst counting.
pub const EMAIL_ROLLUP_BURST_WINDOW_MINUTES: i64 = 30;

/// Maximum stored subject length in `UserNotificationEmailRollupItem`.
pub const EMAIL_ROLLUP_SUBJECT_MAX_LENGTH: usize = 500;

const KNOWN_ROLLUP_LINK_VARS: [&str; 15] = [
    "incidentViewLink",
    "alertViewLink",
    "episodeViewLink",
    "incidentEpisodeViewLink",
    "alertEpisodeViewLink",
    "monitorViewLink",
    "scheduledMaintenanceViewLink",
    "statusPageViewLink",
    "sloViewLink",
    "viewProbesLink",
    "viewProbeLink",
    "viewAIAgentsLink",
    "viewAIAgentLink",
    "deviceViewLink",
    "onCallPolicyViewLink",
];

/// Maps a `UserNotificationSetting.eventType` string to its canonical `RollupCategory`
/// storage slug (`NotificationEmailRollupCategory.ts`).
pub fn rollup_category_for_event(event_type: &str) -> &'static str {
    let lower = event_type.to_ascii_lowercase();
    if lower.contains("incident episode") {
        "incident-episodes"
    } else if lower.contains("alert episode") {
        "alert-episodes"
    } else if lower.contains("incident") {
        "incidents"
    } else if lower.contains("alert") {
        "alerts"
    } else if lower.contains("monitor") {
        "monitors"
    } else if lower.contains("hunt") {
        // Before "event": a hunt finds security events.
        "security-hunts"
    } else if lower.contains("scheduled maintenance") || lower.contains("event") {
        "scheduled-maintenance"
    } else if lower.contains("status page") {
        "status-pages"
    } else if lower.contains("probe") {
        "probes"
    } else if lower.contains("ai agent") {
        "ai-agents"
    } else if lower.contains("slo") {
        "slos"
    } else if lower.contains("exception") {
        "exceptions"
    } else if lower.contains("table") || lower.contains("pipeline") || lower.contains("data store")
    {
        "data-observability"
    } else if lower.contains("incoming call") {
        "incoming-calls"
    } else if lower.contains("security case") {
        "security-cases"
    } else if lower.contains("on-call") || lower.contains("roster") || lower.contains("shift") {
        "on-call"
    } else if lower.contains("dashboard")
        || lower.contains("workflow")
        || lower.contains("runbook")
        || lower.contains("runner")
    {
        "dashboards-and-automation"
    } else if lower.contains("service or infrastructure") {
        "services-and-infrastructure"
    } else {
        "other"
    }
}

/// Extracts the primary absolute HTTP(S) deep link from an email template's vars map.
pub fn extract_rollup_view_link(vars: &Map<String, Value>) -> Option<String> {
    for key in KNOWN_ROLLUP_LINK_VARS {
        if let Some(val) = vars.get(key).and_then(Value::as_str) {
            let trimmed = val.trim();
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                return Some(trimmed.to_owned());
            }
        }
    }
    for (key, val) in vars {
        if key.ends_with("Link") {
            if let Some(s) = val.as_str() {
                let trimmed = s.trim();
                if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                    return Some(trimmed.to_owned());
                }
            }
        }
    }
    None
}

fn strip_handlebars_braces(text: &str) -> String {
    text.replace("{{", "").replace("}}", "")
}

fn sanitize_hex_color(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    let hex = trimmed.strip_prefix('#')?;
    if (hex.len() == 6 || hex.len() == 3) && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

/// Decision made by [`record_or_defer_owner_email`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmailRollupDecision {
    /// Send the individual email immediately (below burst threshold, user disabled rollup,
    /// or fail-open on bookkeeping error).
    SendNow,
    /// Deferred into `UserNotificationEmailRollupItem` (`sentAt IS NULL`); the flush job
    /// (`EmailRollup:FlushDueRollups`) will send it in a single bundled digest email.
    DeferredToRollup,
}

/// Records an owner email in `UserNotificationEmailRollupItem` and decides whether to
/// send it immediately or defer it into the user's burst rollup (`EmailRollupWriter.ts`,
/// `#14422` Finding 4).
///
/// Fails open (`EmailRollupDecision::SendNow`) on any database error so broken rollup
/// bookkeeping can NEVER drop a notification.
pub async fn record_or_defer_owner_email(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    to_email: &str,
    event_type: &str,
    envelope: &EmailEnvelope,
    now: DateTime<Utc>,
) -> EmailRollupDecision {
    // 1. Respect user opt-out in `UserNotificationEmailRollupSetting`.
    let setting_enabled: Option<bool> = match sqlx::query_scalar(
        r#"SELECT "isEnabled"
           FROM "UserNotificationEmailRollupSetting"
           WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
           ORDER BY "updatedAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    {
        Ok(val) => val,
        Err(err) => {
            tracing::warn!(error = %err, "EmailRollup setting lookup failed; failing open");
            return EmailRollupDecision::SendNow;
        }
    };

    if setting_enabled == Some(false) {
        return EmailRollupDecision::SendNow;
    }

    let category = rollup_category_for_event(event_type);
    let normalized_email = to_email.trim().to_ascii_lowercase();
    let window_start = now - ChronoDuration::minutes(EMAIL_ROLLUP_BURST_WINDOW_MINUTES);

    // 2. Count recent rollup-tracked items for (projectId, userId, toEmail, rollupCategory).
    let recent_count: i64 = match sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "UserNotificationEmailRollupItem"
           WHERE "projectId" = $1
             AND "userId" = $2
             AND LOWER("toEmail") = $3
             AND "rollupCategory" = $4
             AND "createdAt" >= $5
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(&normalized_email)
    .bind(category)
    .bind(window_start)
    .fetch_one(pool)
    .await
    {
        Ok(cnt) => cnt,
        Err(err) => {
            tracing::warn!(error = %err, "EmailRollup count failed; failing open");
            return EmailRollupDecision::SendNow;
        }
    };

    let deferred = recent_count >= EMAIL_ROLLUP_BURST_THRESHOLD;
    let safe_subject = clip_text(
        &strip_handlebars_braces(envelope.subject.trim()),
        EMAIL_ROLLUP_SUBJECT_MAX_LENGTH,
    );
    let view_link = extract_rollup_view_link(&envelope.vars);
    let severity_var = match category {
        "alerts" => Some("alertSeverity"),
        "incidents" => Some("incidentSeverity"),
        "alert-episodes" | "incident-episodes" => Some("episodeSeverity"),
        _ => None,
    };
    let severity = severity_var
        .and_then(|k| envelope.vars.get(k))
        .and_then(Value::as_str)
        .map(|s| clip_text(s.trim(), 100))
        .filter(|s| !s.is_empty());
    let severity_color = severity_var
        .and_then(|k| envelope.vars.get(&format!("{k}Color")))
        .and_then(Value::as_str);
    let severity_color = sanitize_hex_color(severity_color);
    let current_state = envelope
        .vars
        .get("currentState")
        .or_else(|| envelope.vars.get("currentStatus"))
        .and_then(Value::as_str)
        .map(|s| clip_text(s.trim(), 100))
        .filter(|s| !s.is_empty());
    let current_state_color = sanitize_hex_color(
        envelope
            .vars
            .get("currentStateColor")
            .or_else(|| envelope.vars.get("currentStatusColor"))
            .and_then(Value::as_str),
    );
    let sent_at: Option<DateTime<Utc>> = if deferred { None } else { Some(now) };

    let insert_res = sqlx::query(
        r#"INSERT INTO "UserNotificationEmailRollupItem" (
               "_id", "createdAt", "updatedAt", "version",
               "projectId", "userId", "toEmail", "eventType", "rollupCategory",
               "subject", "viewLink", "severity", "severityColor",
               "currentState", "currentStateColor", "sentAt"
           ) VALUES (
               $1, $2, $2, 1,
               $3, $4, $5, $6, $7,
               $8, $9, $10, $11,
               $12, $13, $14
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(now)
    .bind(project_id)
    .bind(user_id)
    .bind(&normalized_email)
    .bind(event_type)
    .bind(category)
    .bind(&safe_subject)
    .bind(view_link.as_deref())
    .bind(severity.as_deref())
    .bind(severity_color.as_deref())
    .bind(current_state.as_deref())
    .bind(current_state_color.as_deref())
    .bind(sent_at)
    .execute(pool)
    .await;

    if let Err(err) = insert_res {
        tracing::warn!(error = %err, "EmailRollup insert failed; failing open to SendNow");
        return EmailRollupDecision::SendNow;
    }

    if deferred {
        EmailRollupDecision::DeferredToRollup
    } else {
        EmailRollupDecision::SendNow
    }
}

// ============================================================================
// 5. User-Local Timestamp Formatting (#14422 Finding 2)
// ============================================================================

/// Formats an instant in the user's preferred IANA timezone and 12h/24h clock format
/// (`User.timezone`, `User.clockFormat`), falling back to UTC 24h when unset.
pub fn format_time_in_user_preference(
    instant: DateTime<Utc>,
    timezone: Option<&str>,
    clock_format: Option<&str>,
) -> String {
    let tz_label = timezone
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("UTC");
    let local_dt = if tz_label.eq_ignore_ascii_case("UTC") {
        instant.naive_utc()
    } else {
        to_local_wall_clock(tz_label, instant).unwrap_or_else(|| instant.naive_utc())
    };
    let use_12h = clock_format.map(str::trim).is_some_and(|f| {
        f.eq_ignore_ascii_case("12h") || f.eq_ignore_ascii_case("12-hour") || f == "12"
    });
    let formatted = if use_12h {
        local_dt.format("%b %d, %Y, %I:%M %p").to_string()
    } else {
        local_dt.format("%b %d, %Y, %H:%M").to_string()
    };
    format!("{formatted} ({tz_label})")
}

// ============================================================================
// 6. Channel Verification Message & Telegram Linking Helpers (#14451 Findings 1 & 2)
// ============================================================================

/// Dashboard-compatible response payload for Telegram linking dialog
/// (`packages/Common/Server/API/UserTelegramAPI.ts:132-140`, `#14451` Finding 2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramVerificationInfo {
    pub item_id: String,
    pub verification_code: String,
    pub telegram_bot_username: String,
    pub deep_link_url: String,
    pub start_command: String,
    pub is_verified: bool,
    pub chat_id: Option<String>,
}

/// Builds the exact fields the Dashboard Telegram linking dialog reads (`#14451` Finding 2).
pub fn build_telegram_verification_info(
    item_id: &str,
    verification_code: &str,
    bot_username: Option<&str>,
    is_verified: bool,
    chat_id: Option<String>,
) -> TelegramVerificationInfo {
    let clean_bot = bot_username
        .unwrap_or("")
        .trim()
        .trim_start_matches('@')
        .to_owned();
    let code = verification_code.trim().to_owned();
    let deep_link_url = if !clean_bot.is_empty() && !code.is_empty() {
        format!("https://t.me/{clean_bot}?start={code}")
    } else {
        String::new()
    };
    let start_command = if !code.is_empty() {
        format!("/start {code}")
    } else {
        String::new()
    };
    TelegramVerificationInfo {
        item_id: item_id.to_owned(),
        verification_code: code,
        telegram_bot_username: clean_bot,
        deep_link_url,
        start_command,
        is_verified,
        chat_id,
    }
}

/// Builds the `VerificationCode.hbs` email envelope sent when adding or resending a
/// `UserEmail` verification code (`UserEmailService.ts`, `#14451` Finding 1).
pub fn build_channel_verification_email(code: &str) -> EmailEnvelope {
    let mut vars = Map::new();
    vars.insert("code".to_owned(), Value::String(code.trim().to_owned()));
    EmailEnvelope {
        subject: "Verify your email address".to_owned(),
        is_subject_literal: true,
        template_type: Some("VerificationCode.hbs".to_owned()),
        vars,
        body: None,
        language: None,
    }
}

/// Builds the SMS verification text sent when adding or resending `UserSMS` or
/// `UserIncomingCallNumber` (`UserSmsService.ts`, `#14451` Finding 1).
pub fn build_channel_verification_sms(code: &str) -> String {
    format!(
        "This message is from OneUptime. Your verification code is {}",
        code.trim()
    )
}

/// Builds the spoken TwiML steps and plain message for `UserCall` verification
/// (`UserCallService.ts`, `#14451` Finding 1).
pub fn build_channel_verification_call(code: &str) -> (String, Vec<TwimlStep>) {
    let spoken_code = write_code_for_call(code.trim());
    let plain = format!(
        "This is a verification call from OneUptime. Your verification code is {spoken_code}. Your verification code is {spoken_code}. Good bye."
    );
    let steps = vec![
        TwimlStep::Say {
            message: plain.clone(),
        },
        TwimlStep::Hangup,
    ];
    (plain, steps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn a_hunt_s_email_rolls_up_with_hunts_and_never_with_scheduled_maintenance() {
        // Node's `ROLLUP_CATEGORY_BY_EVENT_TYPE`: a scheduled hunt's find is a Security Hunts
        // email, though its event names security events.
        assert_eq!(
            rollup_category_for_event(
                "Send notification when a scheduled hunt that names me or my team finds security events"
            ),
            "security-hunts"
        );
        // Scheduled maintenance's events and security cases' are still filed as Node filed them.
        for event in [
            "Send event created notification when I am the owner of the event",
            "Send event state changed notification when I am the owner of the event",
            "Send reminder notification when a scheduled maintenance event I own is still not complete",
        ] {
            assert_eq!(rollup_category_for_event(event), "scheduled-maintenance", "{event}");
        }
        assert_eq!(
            rollup_category_for_event(
                "Send notification when a security case is assigned to me or to a team I am on"
            ),
            "security-cases"
        );
    }

    #[test]
    fn high_risk_phone_numbers_match_node_list() {
        assert!(is_high_risk_phone_number("+923001234567"));
        assert!(is_high_risk_phone_number("+628123456789"));
        assert!(is_high_risk_phone_number("+27111234567"));
        assert!(!is_high_risk_phone_number("+14155551234"));
        assert!(!is_high_risk_phone_number("+442071234567"));
    }

    #[test]
    fn notification_sms_folds_curly_quotes_and_drops_footer_for_single_segment() {
        let raw = build_notification_sms(
            "Incident #42 (“Checkout API — down”) is now Acknowledged. View: https://app.example.com/i/42",
        );
        let fitted = fit_notification_sms_for_sending(&raw);
        assert!(!fitted.contains('“'));
        assert!(!fitted.contains('—'));
        assert!(fitted.contains("https://app.example.com/i/42"));
        assert_eq!(count_sms_segments(&fitted), 1);
    }

    #[test]
    fn long_owner_sms_is_shortened_preserving_url() {
        let long_title = "A".repeat(600);
        let raw =
            format!("OneUptime: Incident #9 ({long_title}). View: https://app.example.com/i/9");
        let fitted = fit_notification_sms_for_sending(&raw);
        assert!(fitted.len() <= 459);
        assert!(fitted.ends_with("https://app.example.com/i/9"));
        assert!(count_sms_segments(&fitted) <= 3);
    }

    #[test]
    fn telegram_verification_info_matches_dashboard_fields() {
        let info = build_telegram_verification_info(
            "item-1",
            "abc123",
            Some("@oneuptime_bot"),
            false,
            None,
        );
        let json = serde_json::to_value(&info).unwrap_or_default();
        assert_eq!(json["verificationCode"], "abc123");
        assert_eq!(json["telegramBotUsername"], "oneuptime_bot");
        assert_eq!(
            json["deepLinkUrl"],
            "https://t.me/oneuptime_bot?start=abc123"
        );
        assert_eq!(json["startCommand"], "/start abc123");
    }

    #[test]
    fn user_timezone_and_clock_format_render_local_time() -> Result<(), Box<dyn std::error::Error>>
    {
        let dt = Utc
            .with_ymd_and_hms(2026, 6, 15, 14, 30, 0)
            .single()
            .ok_or("invalid date")?;
        let utc_24 = format_time_in_user_preference(dt, Some("UTC"), Some("24h"));
        assert_eq!(utc_24, "Jun 15, 2026, 14:30 (UTC)");
        let utc_12 = format_time_in_user_preference(dt, Some("UTC"), Some("12h"));
        assert_eq!(utc_12, "Jun 15, 2026, 02:30 PM (UTC)");
        Ok(())
    }
}
