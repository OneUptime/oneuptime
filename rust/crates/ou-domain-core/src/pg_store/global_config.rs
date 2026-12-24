//! The server's settings, over Node's one `GlobalConfig` row (its ID is the
//! nil UUID, `ObjectID.getZeroObjectID()`), and its server email log
//! (`ServerEmailLog`).
//!
//! Reads and writes Node's canonical columns:
//! - Master API key (`masterApiKey`, `masterApiKeyHint`, `isMasterApiKeyEnabled`,
//!   `masterApiKeyCreatedAt`, `masterApiKeyCreatedByUserId`);
//! - Server switches (`disableUserProjectCreation`, `disablePushNotifications`,
//!   `letProjectsChooseCallVoice`, `requireSsoForLogin`, `disableSignup`,
//!   `allowUnverifiedAdminPhoneNotifications`, `disableMagicLinkLogin`,
//!   `requireTwoFactorAuthForMasterAdmins`, `suggestServerAccountsWhenInviting`);
//! - Server retention ceilings (`maxIncidentRetentionInDays`,
//!   `maxAlertRetentionInDays`, `maxTelemetryRetentionInDays`);
//! - Email and SMS/Call setup & health (SMTP / SendGrid / Amazon SES / Mailgun /
//!   Postmark / Resend columns, `serverSendingHealth`, plus `GLOBAL_EMAIL_*` env
//!   fallbacks; SMS and calls as they are sent, `ServerTelephonyConfig`);
//! - Setup checklist choices (`serverSetupChoices` JSONB);
//! - Encrypted server alert destinations (`serverAlertDestinations` TEXT, SaltedAES);
//! - Server-wide switched-off products (`serverProducts` JSONB);
//! - Server email log (`ServerEmailLog` joined with `Project`).
//!
//! A write that changes the master API key, whether it is on, or Require SSO
//! to Sign In is announced to every server, as Node's
//! `GlobalConfigService.onUpdateSuccess` announces it.

use super::{at, failed, flag, ms_of, uuid_text, PgCoreStore};
use crate::state::{
    GlobalConfigState, GlobalConfigStore, ServerAlertDestination, ServerEmailLogEntry,
};
use crate::DomainError;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_auth::server_sending::{
    can_send_email_publicly, email_config_from_env, email_setup_problem, ServerEmailConfig,
};
use ou_config::EnvSource;
use ou_db_pg::server_products::{parse_server_products_settings, ProductKey};
use ou_db_pg::AccessChange;
use ou_notifications::telephony_config::ServerTelephonyConfig;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::Row;
use std::collections::BTreeMap;
use uuid::Uuid;

/// The settings every server keeps a copy of, and is told of when they
/// change: the master API key, whether it is on, and Require SSO to Sign In.
#[derive(Debug, Default, PartialEq, Eq)]
struct KeptEverywhere {
    master_api_key: Option<String>,
    is_master_api_key_enabled: bool,
    require_sso_for_login: bool,
}

impl KeptEverywhere {
    fn of_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            master_api_key: row.try_get("masterApiKey")?,
            is_master_api_key_enabled: flag(row, "isMasterApiKeyEnabled")?,
            require_sso_for_login: flag(row, "requireSsoForLogin")?,
        })
    }

    fn of_config(config: &GlobalConfigState) -> Self {
        Self {
            master_api_key: config.master_api_key_hash.clone(),
            is_master_api_key_enabled: config.is_master_api_key_enabled,
            require_sso_for_login: config.require_sso_for_login,
        }
    }
}

fn non_empty_str(val: Option<&str>) -> Option<&str> {
    val.map(str::trim).filter(|s| !s.is_empty())
}

/// What takes the server's email (`getEmailSentThrough`): the mail server's
/// host, or the provider's name, with its region for Amazon SES; none while
/// nothing is set up. Never a key, a username or a password. The settings
/// are the ones the `GLOBAL_EMAIL_` variables set, once they are: none while
/// something is wrong with them.
pub(crate) fn email_sent_through(
    row: Option<&ServerEmailConfig>,
    env: &EnvSource,
) -> Option<String> {
    let config = match email_config_from_env(env) {
        Some(Ok(config)) => config,
        Some(Err(_)) => return None,
        None => row?.clone(),
    };
    let server_type = non_empty_str(config.email_server_type.as_deref()).unwrap_or("Custom SMTP");
    match server_type {
        "Sendgrid" => return Some("SendGrid".to_string()),
        "Amazon SES" => {
            return Some(match non_empty_str(config.amazon_ses_region.as_deref()) {
                Some(region) => format!("Amazon SES ({})", region.to_lowercase()),
                None => "Amazon SES".to_string(),
            })
        }
        "Mailgun" | "Postmark" | "Resend" => return Some(server_type.to_string()),
        _ => {}
    }
    if non_empty_str(config.smtp_transport_type.as_deref())
        .is_some_and(|transport| transport.eq_ignore_ascii_case("Microsoft Graph"))
    {
        return Some("Microsoft Graph".to_string());
    }
    non_empty_str(config.smtp_host.as_deref()).map(str::to_string)
}

/// Says in `config` where the server's SMS and calls stand: what takes them, what is missing
/// before they can go out, and whether either can now.
fn say_sms_and_calls(config: &mut GlobalConfigState, telephony: &ServerTelephonyConfig) {
    config.sms_sent_through = Some(telephony.sent_through(false));
    config.call_sent_through = Some(telephony.sent_through(true));
    config.sms_set_up_problem = telephony.set_up_problem(false);
    config.call_set_up_problem = telephony.set_up_problem(true);
    let health = config.server_sending_health.as_ref();
    // Set up, and not refused before it ever sent.
    let can_send = |channel: &str, problem: Option<&str>| {
        let entry = health.and_then(|health| health.get(channel));
        let said = |field: &str| non_empty_str(entry?.get(field)?.as_str());
        let has_worked = said("lastWorkedAt").or_else(|| said("lastSucceededAt"));
        problem.is_none() && (has_worked.is_some() || said("failingSince").is_none())
    };
    config.twilio_configured = can_send("sms", config.sms_set_up_problem.as_deref())
        || can_send("call", config.call_set_up_problem.as_deref());
}

/// Parses Node's `GlobalConfig.serverSetupChoices` JSONB into `(choices_map, any_hidden)`.
pub(crate) fn parse_setup_choices_json(value: Option<&Value>) -> (BTreeMap<String, String>, bool) {
    let mut choices = BTreeMap::new();
    let Some(obj) = value.and_then(Value::as_object) else {
        return (choices, false);
    };
    if let Some(map) = obj.get("choices").and_then(Value::as_object) {
        for (k, v) in map {
            if let Some(kind) = v
                .as_object()
                .and_then(|o| o.get("kind"))
                .and_then(Value::as_str)
            {
                choices.insert(k.clone(), kind.to_string());
            } else if let Some(kind) = v.as_str() {
                choices.insert(k.clone(), kind.to_string());
            }
        }
    }
    let hidden = obj
        .get("hiddenBy")
        .and_then(Value::as_object)
        .is_some_and(|m| !m.is_empty())
        || obj.get("hidden").and_then(Value::as_bool).unwrap_or(false);
    (choices, hidden)
}

/// Serializes `GlobalConfigState`'s setup choices into Node's `serverSetupChoices` JSONB shape.
fn setup_choices_to_json(cfg: &GlobalConfigState) -> Option<Value> {
    if let Some(raw) = &cfg.server_setup_choices_raw {
        return Some(raw.clone());
    }
    if cfg.setup_checklist_choices.is_empty() && !cfg.setup_checklist_hidden {
        return None;
    }
    let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let mut choices = Map::new();
    for (k, kind) in &cfg.setup_checklist_choices {
        choices.insert(
            k.clone(),
            json!({
                "kind": kind,
                "at": now,
                "byUserId": Value::Null,
            }),
        );
    }
    let mut hidden_by = Map::new();
    if cfg.setup_checklist_hidden {
        hidden_by.insert(
            "default".to_string(),
            json!({ "at": now, "openRequired": [] }),
        );
    }
    Some(json!({
        "choices": choices,
        "hiddenBy": hidden_by,
    }))
}

/// Parses Node's `GlobalConfig.serverAlertDestinations` JSON array into `Vec<ServerAlertDestination>`.
pub(crate) fn parse_alert_destinations_json(text: &str) -> Vec<ServerAlertDestination> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(id) = obj
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(kind) = obj
            .get("kind")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let url = obj.get("url").and_then(Value::as_str).map(str::to_string);
        let project_id = obj
            .get("projectId")
            .and_then(Value::as_str)
            .map(str::to_string);
        let key = obj.get("key").and_then(Value::as_str).map(str::to_string);
        let secret = obj
            .get("secret")
            .and_then(Value::as_str)
            .map(str::to_string);
        let region = obj
            .get("region")
            .and_then(Value::as_str)
            .map(str::to_string);
        let on_call_policy_id = obj
            .get("onCallPolicyId")
            .and_then(Value::as_str)
            .map(str::to_string);
        let added_at = obj
            .get("addedAt")
            .and_then(Value::as_str)
            .map(str::to_string);
        let target = obj
            .get("target")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| match kind {
                "projectOnThisServer" => project_id.clone(),
                "pagerDuty" | "opsgenie" => key.clone(),
                _ => url.clone(),
            })
            .unwrap_or_default();
        out.push(ServerAlertDestination {
            id: id.to_string(),
            kind: kind.to_string(),
            target,
            name,
            secret,
            key,
            region,
            on_call_policy_id,
            added_at,
        });
    }
    out
}

/// Serializes `ServerAlertDestination` records into Node's `ServerAlertDestinationsUtil.toStored` JSON.
pub(crate) fn alert_destinations_to_stored_json(
    destinations: &[ServerAlertDestination],
) -> Option<String> {
    if destinations.is_empty() {
        return None;
    }
    let items: Vec<Value> = destinations
        .iter()
        .map(|dest| {
            let mut obj = Map::new();
            obj.insert("id".to_string(), Value::String(dest.id.clone()));
            obj.insert("kind".to_string(), Value::String(dest.kind.clone()));
            obj.insert("name".to_string(), Value::String(dest.name.clone()));
            match dest.kind.as_str() {
                "webhook" => {
                    obj.insert("url".to_string(), Value::String(dest.target.clone()));
                    if let Some(secret) = &dest.secret {
                        obj.insert("secret".to_string(), Value::String(secret.clone()));
                    }
                }
                "slack" | "microsoftTeams" => {
                    obj.insert("url".to_string(), Value::String(dest.target.clone()));
                }
                "pagerDuty" | "opsgenie" => {
                    obj.insert(
                        "key".to_string(),
                        Value::String(dest.key.clone().unwrap_or_else(|| dest.target.clone())),
                    );
                    obj.insert(
                        "region".to_string(),
                        Value::String(dest.region.clone().unwrap_or_else(|| "us".to_string())),
                    );
                }
                "remoteOneUptime" => {
                    obj.insert("url".to_string(), Value::String(dest.target.clone()));
                    if let Some(key) = &dest.key {
                        obj.insert("key".to_string(), Value::String(key.clone()));
                    }
                    if let Some(policy) = &dest.on_call_policy_id {
                        obj.insert("onCallPolicyId".to_string(), Value::String(policy.clone()));
                    }
                }
                "projectOnThisServer" => {
                    obj.insert("projectId".to_string(), Value::String(dest.target.clone()));
                    if let Some(policy) = &dest.on_call_policy_id {
                        obj.insert("onCallPolicyId".to_string(), Value::String(policy.clone()));
                    }
                }
                _ => {
                    obj.insert("url".to_string(), Value::String(dest.target.clone()));
                }
            }
            if let Some(added_at) = &dest.added_at {
                obj.insert("addedAt".to_string(), Value::String(added_at.clone()));
            }
            Value::Object(obj)
        })
        .collect();
    serde_json::to_string(&items).ok()
}

/// Converts `GlobalConfig.serverProducts` JSONB into `BTreeMap<String, bool>` for every switchable product.
pub(crate) fn server_products_map_from_raw(raw: Option<&Value>) -> BTreeMap<String, bool> {
    let off = parse_server_products_settings(raw)
        .map(|s| s.off)
        .unwrap_or_default();
    let mut map = BTreeMap::new();
    for product in ProductKey::ALL
        .iter()
        .copied()
        .filter(|p| p.is_switchable())
    {
        map.insert(product.as_str().to_string(), !off.contains(&product));
    }
    map
}

/// Converts `GlobalConfigState`'s `server_products` into Node's `GlobalConfig.serverProducts` JSONB.
fn server_products_to_json(cfg: &GlobalConfigState) -> Option<Value> {
    if let Some(raw) = &cfg.server_products_raw {
        return Some(raw.clone());
    }
    let off: Vec<String> = ProductKey::ALL
        .iter()
        .copied()
        .filter(|p| p.is_switchable())
        .filter(|p| cfg.server_products.get(p.as_str()) == Some(&false))
        .map(|p| p.as_str().to_string())
        .collect();
    if off.is_empty() {
        None
    } else {
        Some(json!({ "off": off }))
    }
}

impl PgCoreStore {
    /// Announces what a write changed of the settings every server keeps,
    /// in the order Node's `GlobalConfigService.onUpdateSuccess` does: the
    /// master API key (made, or turned on or off), then Require SSO to Sign
    /// In (turned on or off). Nothing when it changed neither.
    async fn announce_settings_changed(&self, before: &KeptEverywhere, after: &KeptEverywhere) {
        let Some(announcer) = self.access_changes.as_ref() else {
            return;
        };
        if before.master_api_key != after.master_api_key
            || before.is_master_api_key_enabled != after.is_master_api_key_enabled
        {
            announcer.announce(AccessChange::MasterApiKeyChanged).await;
        }
        if before.require_sso_for_login != after.require_sso_for_login {
            let change = AccessChange::SignInRulesChanged { project_id: None };
            announcer.announce(change).await;
        }
    }

    fn decrypt_alert_destinations(&self, raw: Option<&str>) -> Vec<ServerAlertDestination> {
        let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Vec::new();
        };
        if raw.starts_with('[') {
            return parse_alert_destinations_json(raw);
        }
        if let Some(secret) = self.encryption_secret.as_deref() {
            let previous = self.previous_encryption_secret.as_deref();
            if let Ok(plain) = ou_crypto::decrypt_with_rotation(raw, secret, previous) {
                return parse_alert_destinations_json(&plain);
            }
        }
        Vec::new()
    }

    fn encrypt_alert_destinations(
        &self,
        destinations: &[ServerAlertDestination],
    ) -> Option<String> {
        let json_str = alert_destinations_to_stored_json(destinations)?;
        match self.encryption_secret.as_deref() {
            Some(secret) if !secret.is_empty() => Some(ou_crypto::encrypt(&json_str, secret)),
            _ => Some(json_str),
        }
    }
}

#[async_trait]
impl GlobalConfigStore for PgCoreStore {
    async fn get_stored_update_check(
        &self,
    ) -> Result<Option<ou_workers::update_check::StoredUpdateCheck>, DomainError> {
        ou_workers::update_check::job::read_stored_update_check(&self.pool)
            .await
            .map_err(failed)
    }

    async fn get_server_telephony(&self) -> Result<ServerTelephonyConfig, DomainError> {
        ServerTelephonyConfig::read(&self.pool, &self.env())
            .await
            .map_err(failed)
    }

    async fn get_global_config(&self) -> Result<GlobalConfigState, DomainError> {
        let env = self.env();
        let telephony = self.get_server_telephony().await?;
        let row = sqlx::query(
            r#"SELECT "masterApiKey", "masterApiKeyHint", "isMasterApiKeyEnabled",
               "masterApiKeyCreatedAt", "masterApiKeyCreatedByUserId",
               "disableUserProjectCreation", "disablePushNotifications",
               "letProjectsChooseCallVoice", "requireSsoForLogin", "disableSignup",
               "allowUnverifiedAdminPhoneNotifications", "disableMagicLinkLogin",
               "requireTwoFactorAuthForMasterAdmins",
               "maxIncidentRetentionInDays", "maxAlertRetentionInDays",
               "maxTelemetryRetentionInDays", "suggestServerAccountsWhenInviting",
               "emailServerType", "smtpTransportType", "smtpAuthType", "smtpHost",
               "smtpPort", "smtpUsername", "smtpPassword", "smtpFromEmail", "smtpFromName",
               "smtpClientId", "smtpClientSecret", "smtpTokenUrl",
               "sendgridApiKey", "sendgridFromEmail", "sendgridFromName",
               "amazonSesAuthenticationType", "amazonSesAccessKeyId",
               "amazonSesSecretAccessKey", "amazonSesRegion", "amazonSesFromEmail",
               "mailgunApiKey", "mailgunDomain", "mailgunFromEmail",
               "postmarkServerToken", "postmarkFromEmail",
               "resendApiKey", "resendFromEmail",
               "serverSendingHealth", "serverSetupChoices",
               "serverAlertDestinations", "serverProducts",
               "metaWhatsAppAccessToken", "metaWhatsAppPhoneNumberId", "telegramBotToken",
               "telegramBotUsername",
               "slackAppHealth", "microsoftTeamsAppHealth", "backupScriptLastRun"
               FROM "GlobalConfig" WHERE "_id" = $1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let mut config = GlobalConfigState::default();
        let Some(row) = row else {
            config.email_set_up_problem = email_setup_problem(None, &env);
            config.email_configured = can_send_email_publicly(None, &env);
            config.email_sent_through = email_sent_through(None, &env);
            say_sms_and_calls(&mut config, &telephony);
            return Ok(config);
        };
        let read = || -> Result<GlobalConfigState, sqlx::Error> {
            config.master_api_key_hash = row.try_get("masterApiKey")?;
            config.master_api_key_hint = row.try_get("masterApiKeyHint")?;
            config.is_master_api_key_enabled = flag(&row, "isMasterApiKeyEnabled")?;
            config.master_api_key_created_at_ms = ms_of(&row, "masterApiKeyCreatedAt")?;
            config.master_api_key_created_by_user_id =
                uuid_text(&row, "masterApiKeyCreatedByUserId")?;
            config.disable_user_project_creation = flag(&row, "disableUserProjectCreation")?;
            config.disable_push_notifications = flag(&row, "disablePushNotifications")?;
            config.let_projects_choose_call_voice = flag(&row, "letProjectsChooseCallVoice")?;
            config.require_sso_for_login = flag(&row, "requireSsoForLogin")?;
            config.disable_signup = flag(&row, "disableSignup")?;
            config.allow_unverified_admin_phone_notifications =
                flag(&row, "allowUnverifiedAdminPhoneNotifications")?;
            config.disable_magic_link_login = flag(&row, "disableMagicLinkLogin")?;
            config.require_two_factor_auth_for_master_admins =
                flag(&row, "requireTwoFactorAuthForMasterAdmins")?;
            config.max_incident_retention_in_days = row.try_get("maxIncidentRetentionInDays")?;
            config.max_alert_retention_in_days = row.try_get("maxAlertRetentionInDays")?;
            config.max_telemetry_retention_in_days = row.try_get("maxTelemetryRetentionInDays")?;
            config.suggest_server_accounts_when_inviting =
                flag(&row, "suggestServerAccountsWhenInviting")?;

            let health: Option<Value> = row.try_get("serverSendingHealth")?;
            config.server_sending_health = health.clone();
            config.slack_app_health = row.try_get("slackAppHealth")?;
            config.microsoft_teams_app_health = row.try_get("microsoftTeamsAppHealth")?;
            config.backup_script_last_run = row.try_get("backupScriptLastRun")?;

            let email_cfg = ServerEmailConfig {
                email_server_type: row.try_get("emailServerType")?,
                smtp_transport_type: row.try_get("smtpTransportType")?,
                smtp_auth_type: row.try_get("smtpAuthType")?,
                smtp_host: row.try_get("smtpHost")?,
                smtp_port: row.try_get("smtpPort")?,
                smtp_username: row.try_get("smtpUsername")?,
                smtp_password: row.try_get("smtpPassword")?,
                smtp_from_email: row.try_get("smtpFromEmail")?,
                smtp_from_name: row.try_get("smtpFromName")?,
                smtp_client_id: row.try_get("smtpClientId")?,
                smtp_client_secret: row.try_get("smtpClientSecret")?,
                smtp_token_url: row.try_get("smtpTokenUrl")?,
                sendgrid_api_key: row.try_get("sendgridApiKey")?,
                sendgrid_from_email: row.try_get("sendgridFromEmail")?,
                sendgrid_from_name: row.try_get("sendgridFromName")?,
                amazon_ses_authentication_type: row.try_get("amazonSesAuthenticationType")?,
                amazon_ses_access_key_id: row.try_get("amazonSesAccessKeyId")?,
                amazon_ses_secret_access_key: row.try_get("amazonSesSecretAccessKey")?,
                amazon_ses_region: row.try_get("amazonSesRegion")?,
                amazon_ses_from_email: row.try_get("amazonSesFromEmail")?,
                mailgun_api_key: row.try_get("mailgunApiKey")?,
                mailgun_domain: row.try_get("mailgunDomain")?,
                mailgun_from_email: row.try_get("mailgunFromEmail")?,
                postmark_server_token: row.try_get("postmarkServerToken")?,
                postmark_from_email: row.try_get("postmarkFromEmail")?,
                resend_api_key: row.try_get("resendApiKey")?,
                resend_from_email: row.try_get("resendFromEmail")?,
                server_sending_health: health.clone(),
            };
            config.email_set_up_problem = email_setup_problem(Some(&email_cfg), &env);
            config.email_configured = can_send_email_publicly(Some(&email_cfg), &env);
            config.email_sent_through = email_sent_through(Some(&email_cfg), &env);
            say_sms_and_calls(&mut config, &telephony);
            // `ServerChannelSetup.getExtendedSetUpProblem`: set, whether or not it decrypts.
            let has_text = |column: &str| -> Result<bool, sqlx::Error> {
                let value: Option<String> = row.try_get(column)?;
                Ok(value.is_some_and(|value| !value.trim().is_empty()))
            };
            config.whatsapp_set_up =
                has_text("metaWhatsAppAccessToken")? && has_text("metaWhatsAppPhoneNumberId")?;
            config.telegram_set_up = has_text("telegramBotToken")?;
            config.telegram_bot_username = row.try_get("telegramBotUsername")?;

            let setup_choices_raw: Option<Value> = row.try_get("serverSetupChoices")?;
            let (choices_map, hidden) = parse_setup_choices_json(setup_choices_raw.as_ref());
            config.server_setup_choices_raw = setup_choices_raw;
            config.setup_checklist_choices = choices_map;
            config.setup_checklist_hidden = hidden;

            let alert_dests_raw: Option<String> = row.try_get("serverAlertDestinations")?;
            config.server_alert_destinations =
                self.decrypt_alert_destinations(alert_dests_raw.as_deref());

            let server_products_raw: Option<Value> = row.try_get("serverProducts")?;
            config.server_products = server_products_map_from_raw(server_products_raw.as_ref());
            config.server_products_raw = server_products_raw;

            Ok(config)
        };
        read().map_err(failed)
    }

    async fn set_global_config(&self, cfg: GlobalConfigState) -> Result<(), DomainError> {
        let creator = cfg
            .master_api_key_created_by_user_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id.trim()).ok());
        let setup_choices_json = setup_choices_to_json(&cfg);
        let encrypted_destinations =
            self.encrypt_alert_destinations(&cfg.server_alert_destinations);
        let server_products_json = server_products_to_json(&cfg);

        let mut tx = self.pool.begin().await.map_err(failed)?;
        // The row as it stands, held until this write is done: what the
        // write changes of it is what is announced.
        let before = sqlx::query(
            r#"SELECT "masterApiKey", "isMasterApiKeyEnabled", "requireSsoForLogin"
               FROM "GlobalConfig" WHERE "_id" = $1 FOR UPDATE"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&mut *tx)
        .await
        .map_err(failed)?;
        let before = before
            .as_ref()
            .map(KeptEverywhere::of_row)
            .transpose()
            .map_err(failed)?
            .unwrap_or_default();
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" AS g ("_id", "masterApiKey", "masterApiKeyHint",
               "isMasterApiKeyEnabled", "masterApiKeyCreatedAt", "masterApiKeyCreatedByUserId",
               "disableUserProjectCreation", "disablePushNotifications",
               "letProjectsChooseCallVoice", "requireSsoForLogin", "disableSignup",
               "allowUnverifiedAdminPhoneNotifications", "disableMagicLinkLogin",
               "requireTwoFactorAuthForMasterAdmins",
               "maxIncidentRetentionInDays", "maxAlertRetentionInDays",
               "maxTelemetryRetentionInDays", "suggestServerAccountsWhenInviting",
               "serverSendingHealth", "serverSetupChoices",
               "serverAlertDestinations", "serverProducts",
               "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16,
                       $17, $18, $19, $20, $21, $22, 1, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "masterApiKey" = EXCLUDED."masterApiKey",
               "masterApiKeyHint" = EXCLUDED."masterApiKeyHint",
               "isMasterApiKeyEnabled" = EXCLUDED."isMasterApiKeyEnabled",
               "masterApiKeyCreatedAt" = EXCLUDED."masterApiKeyCreatedAt",
               "masterApiKeyCreatedByUserId" = EXCLUDED."masterApiKeyCreatedByUserId",
               "disableUserProjectCreation" = EXCLUDED."disableUserProjectCreation",
               "disablePushNotifications" = EXCLUDED."disablePushNotifications",
               "letProjectsChooseCallVoice" = EXCLUDED."letProjectsChooseCallVoice",
               "requireSsoForLogin" = EXCLUDED."requireSsoForLogin",
               "disableSignup" = EXCLUDED."disableSignup",
               "allowUnverifiedAdminPhoneNotifications" =
                 EXCLUDED."allowUnverifiedAdminPhoneNotifications",
               "disableMagicLinkLogin" = EXCLUDED."disableMagicLinkLogin",
               "requireTwoFactorAuthForMasterAdmins" =
                 EXCLUDED."requireTwoFactorAuthForMasterAdmins",
               "maxIncidentRetentionInDays" = EXCLUDED."maxIncidentRetentionInDays",
               "maxAlertRetentionInDays" = EXCLUDED."maxAlertRetentionInDays",
               "maxTelemetryRetentionInDays" = EXCLUDED."maxTelemetryRetentionInDays",
               "suggestServerAccountsWhenInviting" = EXCLUDED."suggestServerAccountsWhenInviting",
               "serverSendingHealth" = COALESCE(EXCLUDED."serverSendingHealth", g."serverSendingHealth"),
               "serverSetupChoices" = EXCLUDED."serverSetupChoices",
               "serverAlertDestinations" = EXCLUDED."serverAlertDestinations",
               "serverProducts" = EXCLUDED."serverProducts",
               "version" = g."version" + 1, "updatedAt" = now()"#,
        )
        .bind(Uuid::nil())
        .bind(&cfg.master_api_key_hash)
        .bind(&cfg.master_api_key_hint)
        .bind(cfg.is_master_api_key_enabled)
        .bind(cfg.master_api_key_created_at_ms.and_then(at))
        .bind(creator)
        .bind(cfg.disable_user_project_creation)
        .bind(cfg.disable_push_notifications)
        .bind(cfg.let_projects_choose_call_voice)
        .bind(cfg.require_sso_for_login)
        .bind(cfg.disable_signup)
        .bind(cfg.allow_unverified_admin_phone_notifications)
        .bind(cfg.disable_magic_link_login)
        .bind(cfg.require_two_factor_auth_for_master_admins)
        .bind(cfg.max_incident_retention_in_days)
        .bind(cfg.max_alert_retention_in_days)
        .bind(cfg.max_telemetry_retention_in_days)
        .bind(cfg.suggest_server_accounts_when_inviting)
        .bind(&cfg.server_sending_health)
        .bind(&setup_choices_json)
        .bind(&encrypted_destinations)
        .bind(&server_products_json)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        tx.commit().await.map_err(failed)?;
        let after = KeptEverywhere::of_config(&cfg);
        self.announce_settings_changed(&before, &after).await;
        Ok(())
    }

    async fn list_server_email_logs(
        &self,
        failed_only: bool,
        skip: u32,
        limit: u32,
    ) -> Result<(Vec<ServerEmailLogEntry>, bool), DomainError> {
        let fetch_limit = i64::from(limit).saturating_add(1);
        let offset = i64::from(skip);
        let rows = if failed_only {
            sqlx::query(
                r#"SELECT l."_id", l."createdAt", l."toEmail", l."subject",
                   l."templateType", l."status", l."statusMessage", l."projectId",
                   p."name" AS "projectName"
                   FROM "ServerEmailLog" l
                   LEFT JOIN "Project" p ON p."_id" = l."projectId" AND p."deletedAt" IS NULL
                   WHERE l."deletedAt" IS NULL AND l."status" = 'Error'
                   ORDER BY l."createdAt" DESC, l."_id" DESC
                   LIMIT $1 OFFSET $2"#,
            )
            .bind(fetch_limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?
        } else {
            sqlx::query(
                r#"SELECT l."_id", l."createdAt", l."toEmail", l."subject",
                   l."templateType", l."status", l."statusMessage", l."projectId",
                   p."name" AS "projectName"
                   FROM "ServerEmailLog" l
                   LEFT JOIN "Project" p ON p."_id" = l."projectId" AND p."deletedAt" IS NULL
                   WHERE l."deletedAt" IS NULL
                   ORDER BY l."createdAt" DESC, l."_id" DESC
                   LIMIT $1 OFFSET $2"#,
            )
            .bind(fetch_limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?
        };
        let page_size = usize::try_from(limit).unwrap_or(25);
        let has_more = rows.len() > page_size;
        let mut entries = Vec::with_capacity(rows.len().min(page_size));
        for row in rows.iter().take(page_size) {
            let id = row.try_get::<Uuid, _>("_id").map_err(failed)?.to_string();
            let created_at = row
                .try_get::<Option<DateTime<Utc>>, _>("createdAt")
                .map_err(failed)?
                .unwrap_or_else(Utc::now)
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let to_email: String = row.try_get("toEmail").map_err(failed)?;
            let subject: Option<String> = row.try_get("subject").map_err(failed)?;
            let template_raw: Option<String> = row.try_get("templateType").map_err(failed)?;
            let template_name = template_raw
                .as_deref()
                .map(|t| {
                    if let Some(stripped) =
                        t.strip_suffix(".hbs").or_else(|| t.strip_suffix(".HBS"))
                    {
                        stripped
                    } else {
                        t
                    }
                })
                .filter(|t| !t.is_empty())
                .map(str::to_string);
            let raw_status: String = row.try_get("status").map_err(failed)?;
            let status = if raw_status.eq_ignore_ascii_case("Success") {
                "sent".to_string()
            } else {
                "failed".to_string()
            };
            let status_message: Option<String> = row
                .try_get::<Option<String>, _>("statusMessage")
                .map_err(failed)?
                .filter(|s| !s.is_empty());
            let project_id = uuid_text(row, "projectId").map_err(failed)?;
            let project_name: Option<String> = row
                .try_get::<Option<String>, _>("projectName")
                .map_err(failed)?
                .filter(|s| !s.is_empty());
            entries.push(ServerEmailLogEntry {
                id,
                at: created_at,
                to_email,
                subject: subject.filter(|s| !s.is_empty()),
                template_name,
                status,
                status_message,
                project_id,
                project_name,
            });
        }
        Ok((entries, has_more))
    }
}

#[cfg(test)]
mod tests {
    use ou_notifications::saved_telephony::save_server_telephony;
    use serde_json::json;

    use super::*;

    #[test]
    fn what_takes_the_servers_email_is_its_host_or_its_providers_name() {
        let env = EnvSource::new();
        let row = |change: fn(&mut ServerEmailConfig)| {
            let mut row = ServerEmailConfig::default();
            change(&mut row);
            row
        };
        assert_eq!(email_sent_through(None, &env), None);
        assert_eq!(email_sent_through(Some(&row(|_| {})), &env), None);
        assert_eq!(
            email_sent_through(
                Some(&row(
                    |row| row.smtp_host = Some(" smtp.example.com ".to_string())
                )),
                &env
            )
            .as_deref(),
            Some("smtp.example.com")
        );
        assert_eq!(
            email_sent_through(
                Some(&row(|row| {
                    row.email_server_type = Some("Amazon SES".to_string());
                    row.amazon_ses_region = Some("EU-WEST-1".to_string());
                })),
                &env
            )
            .as_deref(),
            Some("Amazon SES (eu-west-1)")
        );
        for (server_type, name) in [
            ("Sendgrid", "SendGrid"),
            ("Mailgun", "Mailgun"),
            ("Postmark", "Postmark"),
            ("Resend", "Resend"),
        ] {
            assert_eq!(
                email_sent_through(
                    Some(&ServerEmailConfig {
                        email_server_type: Some(server_type.to_string()),
                        ..ServerEmailConfig::default()
                    }),
                    &env
                )
                .as_deref(),
                Some(name)
            );
        }
        assert_eq!(
            email_sent_through(
                Some(&row(|row| {
                    row.smtp_transport_type = Some("Microsoft Graph".to_string());
                    row.smtp_host = Some("ignored.example.com".to_string());
                })),
                &env
            )
            .as_deref(),
            Some("Microsoft Graph")
        );
        // The GLOBAL_EMAIL_ settings say, once they are set.
        let from_env = EnvSource::from_pairs([
            ("GLOBAL_EMAIL_SERVER_TYPE", "SMTP"),
            ("GLOBAL_EMAIL_SMTP_HOST", "mail.internal"),
        ]);
        assert_eq!(
            email_sent_through(
                Some(&row(
                    |row| row.smtp_host = Some("smtp.example.com".to_string())
                )),
                &from_env
            )
            .as_deref(),
            Some("mail.internal")
        );
    }

    #[tokio::test]
    async fn pg_global_config_coverage_push_all_providers_choices_and_pg_roundtrip(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. setup_choices_to_json & parse_alert_destinations_json
        let mut cfg = GlobalConfigState::default();
        assert!(setup_choices_to_json(&cfg).is_none());
        cfg.setup_checklist_choices
            .insert("smtp".into(), "done".into());
        cfg.setup_checklist_hidden = true;
        let encoded = setup_choices_to_json(&cfg).ok_or("expected encoded choices")?;
        let (decoded_choices, decoded_hidden) = parse_setup_choices_json(Some(&encoded));
        assert_eq!(
            decoded_choices.get("smtp").map(String::as_str),
            Some("done")
        );
        assert!(decoded_hidden);
        cfg.server_setup_choices_raw = Some(json!({"choices": {"x": "skip"}, "hidden": true}));
        assert!(setup_choices_to_json(&cfg).is_some());

        assert!(parse_alert_destinations_json("not-json").is_empty());
        let dests = parse_alert_destinations_json(
            r#"[123, {"id":"","kind":"email"}, {"id":"d1","kind":""}, {"id":"d1","kind":"email","name":"Ops","target":"ops@example.com","isEnabled":true}]"#,
        );
        assert_eq!(dests.len(), 1);

        // 2. PgCoreStore::get_global_config (missing row & real populated row)
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let store = PgCoreStore::new(pool.clone());
        sqlx::query(r#"DELETE FROM "GlobalConfig" WHERE "_id" = $1"#)
            .bind(Uuid::nil())
            .execute(&pool)
            .await?;
        let empty = store.get_global_config().await?;
        assert!(!empty.twilio_configured);

        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "createdAt", "updatedAt",
                   "isMasterApiKeyEnabled", "disableUserProjectCreation", "disablePushNotifications",
                   "letProjectsChooseCallVoice", "requireSsoForLogin", "disableSignup",
                   "allowUnverifiedAdminPhoneNotifications", "disableMagicLinkLogin",
                   "requireTwoFactorAuthForMasterAdmins", "suggestServerAccountsWhenInviting",
                   "emailServerType", "smtpHost", "smtpPort", "smtpFromEmail",
                   "callAndSmsProvider", "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber")
               VALUES ($1, 1, NOW(), NOW(), TRUE, FALSE, FALSE, TRUE, FALSE, FALSE, FALSE, FALSE,
                       FALSE, TRUE, 'Custom SMTP', 'smtp.example.com', 587, 'ops@example.com',
                       'Twilio', 'AC123', 'tok123', '+15551234567')"#,
        )
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;

        let loaded = store.get_global_config().await?;
        assert!(loaded.is_master_api_key_enabled);
        assert!(loaded.let_projects_choose_call_voice);
        assert_eq!(
            loaded.email_sent_through.as_deref(),
            Some("smtp.example.com")
        );

        // parse_setup_choices_json with object {"kind": ...} and hiddenBy map
        let (parsed_c, parsed_h) = parse_setup_choices_json(Some(&json!({
            "choices": {
                "email": {"kind": "done"},
                "sms": "skipped"
            },
            "hiddenBy": {"u1": "2026-12-18T10:00:00Z"}
        })));
        assert_eq!(parsed_c.get("email").map(String::as_str), Some("done"));
        assert_eq!(parsed_c.get("sms").map(String::as_str), Some("skipped"));
        assert!(parsed_h);
        Ok(())
    }

    /// What is saved, what the environment sets, and for SMS and for calls what takes them and
    /// what is missing.
    type SetUp = (
        &'static str,
        Value,
        &'static [(&'static str, &'static str)],
        [&'static str; 2],
        [Option<&'static str>; 2],
    );

    /// The settings of a server with a Twilio account, and `more`.
    fn with_twilio(more: Value) -> Value {
        let mut saved = json!({ "twilioAccountSID": "AC1", "twilioAuthToken": "token-1" });
        if let (Some(saved), Value::Object(more)) = (saved.as_object_mut(), more) {
            saved.extend(more);
        }
        saved
    }

    fn set_ups() -> Vec<SetUp> {
        const NO_TOKEN: &str = "The Twilio account set by environment variables cannot send: GLOBAL_TWILIO_AUTH_TOKEN is not set: Twilio refuses the account without its auth token.";
        const NOTHING: [Option<&str>; 2] = [
            Some("Nothing is set up for SMS."),
            Some("Nothing is set up for phone calls."),
        ];
        let twilio = ["Twilio"; 2];
        vec![
            ("nothing", json!({}), &[], twilio, NOTHING),
            (
                "an account for SMS only",
                with_twilio(json!({
                    "twilioUsedFor": "SMS only", "twilioSmsPhoneNumbers": "+15550002222",
                })),
                &[],
                twilio,
                [
                    None,
                    Some("This Twilio config is used for SMS only, so it makes no calls."),
                ],
            ),
            (
                "an account without a number",
                with_twilio(json!({})),
                &[],
                twilio,
                NOTHING,
            ),
            (
                "an account of the environment that lacks its token, and a saved one",
                with_twilio(json!({ "twilioPrimaryPhoneNumber": "+15550001111" })),
                &[
                    ("GLOBAL_TWILIO_ACCOUNT_SID", "AC2"),
                    ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15550003333"),
                ],
                twilio,
                [Some(NO_TOKEN); 2],
            ),
            (
                "Twilio, and the gateway that was used before",
                with_twilio(json!({
                    "twilioPrimaryPhoneNumber": "+15550001111",
                    "callAndSmsGatewayUrl": "https://gateway.example.com/hook",
                })),
                &[],
                twilio,
                [None; 2],
            ),
            (
                "a gateway of both, from before each had a provider",
                json!({
                    "callAndSmsProvider": "Gateway",
                    "callAndSmsGatewayUrl": "https://gateway.example.com/hook",
                }),
                &[],
                ["gateway.example.com"; 2],
                [None; 2],
            ),
            (
                "a provider of the environment alone",
                json!({}),
                &[
                    ("GLOBAL_SMS_PROVIDER", "aws-sns"),
                    (
                        "GLOBAL_SMS_PROVIDER_CONFIG_JSON",
                        r#"{"region":"us-east-1","accessKeyId":"AKIDEXAMPLE"}"#,
                    ),
                    (
                        "GLOBAL_SMS_PROVIDER_SECRETS_JSON",
                        r#"{"secretAccessKey":"key"}"#,
                    ),
                ],
                ["Amazon SNS", "Twilio"],
                [None, NOTHING[1]],
            ),
            (
                "one nobody knows, and one that makes no calls",
                with_twilio(json!({ "twilioPrimaryPhoneNumber": "+15550001111" })),
                &[
                    ("GLOBAL_SMS_PROVIDER", "telnix"),
                    ("GLOBAL_CALL_PROVIDER", "aws-sns"),
                ],
                twilio,
                [
                    Some(r#"GLOBAL_SMS_PROVIDER is set to an unknown provider "telnix"."#),
                    Some("GLOBAL_CALL_PROVIDER is set to Amazon SNS, which does not support Call."),
                ],
            ),
            (
                "a saved provider that lacks a key",
                with_twilio(json!({
                    "twilioPrimaryPhoneNumber": "+15550001111",
                    "smsProvider": "Telnyx",
                    "smsProviderConfig": { "Telnyx": { "fromNumber": "+15550009999" } },
                })),
                &[],
                twilio,
                [Some("Telnyx: API Key is required."), None],
            ),
        ]
    }

    /// The Admin Dashboard says that SMS, or calls, are set up exactly when their sender sends
    /// them, and else what is missing (#17416, #17458).
    #[tokio::test]
    async fn sms_and_calls_are_set_up_exactly_when_their_sender_sends_them(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        for (name, saved, environment, through, missing) in set_ups() {
            save_server_telephony(&pool, &saved).await?;
            let env = EnvSource::from_pairs(environment.iter().copied());
            let store = PgCoreStore::new(pool.clone()).with_env(&env);
            let shown = store.get_global_config().await?;
            let shown_through = [&shown.sms_sent_through, &shown.call_sent_through];
            assert_eq!(
                shown_through.map(Option::as_deref),
                through.map(Some),
                "{name}"
            );
            let problems = [&shown.sms_set_up_problem, &shown.call_set_up_problem];
            assert_eq!(problems.map(Option::as_deref), missing, "{name}");
            let telephony = store.get_server_telephony().await?;
            let sends = [false, true]
                .map(|is_call| telephony.sender("+15552223333", is_call, None).is_ok());
            assert_eq!(missing.map(|problem| problem.is_none()), sends, "{name}");
            assert_eq!(shown.twilio_configured, sends.contains(&true), "{name}");
        }

        // One that was refused ever since it was set up is offered to nobody.
        let gateway = json!({
            "callAndSmsProvider": "Gateway",
            "callAndSmsGatewayUrl": "https://gateway.example.com/hook",
        });
        save_server_telephony(&pool, &gateway).await?;
        let refused = json!({ "failingSince": "2026-12-18T10:00:00Z" });
        let refused_lately = json!({
            "failingSince": "2026-12-18T10:00:00Z", "lastWorkedAt": "2026-12-18T09:00:00Z",
        });
        let store = PgCoreStore::new(pool.clone()).with_env(&EnvSource::new());
        for (calls, is_offered) in [(&refused, false), (&refused_lately, true)] {
            sqlx::query(r#"UPDATE "GlobalConfig" SET "serverSendingHealth" = $2 WHERE "_id" = $1"#)
                .bind(Uuid::nil())
                .bind(json!({ "sms": refused, "call": calls }))
                .execute(&pool)
                .await?;
            let shown = store.get_global_config().await?;
            assert_eq!(shown.sms_set_up_problem, None);
            assert_eq!(shown.twilio_configured, is_offered);
        }
        Ok(())
    }
}
