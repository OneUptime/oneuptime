//! What the server's own SMS and calls go out through, each of the two on its own: the provider
//! its environment names, else the one chosen in the Admin Dashboard. What was chosen and is not
//! set up right sends nothing, and says what is wrong: a message never goes out through what
//! nobody chose for it.

use ou_auth::set_up_problems::{CALL_NOT_SET_UP, SMS_NOT_SET_UP};
use ou_config::EnvSource;
use ou_crypto::read_stored_value;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::fmt;
use url::Url;
use uuid::Uuid;

use super::call_voice::projects_choose_call_voice;
use super::twilio_variables;
use crate::router::alt_callbacks::{
    parse_telephony_provider_kind, provider_kind_db_name, provider_label,
};
use crate::router::stores::pg_string_field;
use crate::twilio_numbers::{
    listed_numbers, no_twilio_account_message, PassedOver, TwilioNumbers, TwilioUse,
};
use crate::voice_sms::{
    get_call_voice, parse_secrets_object, settings_problem, AlternativeProviderConfig,
    ProviderOwner, ProviderSettings, Sender, TelephonyProviderKind, TwilioAccount,
};

const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

/// Whether the server's settings keep `column` encrypted. Any other holds what somebody typed,
/// whatever it looks like.
pub(crate) fn is_kept_encrypted(column: &str) -> bool {
    let column = find_table("GlobalConfig").and_then(|table| table.find_column(column));
    column.is_some_and(|column| column.encrypted)
}

/// What a gateway is called whose address names no host.
const A_GATEWAY: &str = "your SMS and call gateway";

/// Server-wide WhatsApp Cloud API configuration resolved from `GlobalConfig`.
#[derive(Clone, Default)]
pub struct ServerWhatsAppConfig {
    pub access_token: Option<String>,
    pub phone_number_id: Option<String>,
    pub app_secret: Option<String>,
    pub webhook_verify_token: Option<String>,
}

impl fmt::Debug for ServerWhatsAppConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerWhatsAppConfig")
            .field(
                "access_token",
                &self.access_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("phone_number_id", &self.phone_number_id)
            .field(
                "app_secret",
                &self.app_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "webhook_verify_token",
                &self.webhook_verify_token.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

/// Server-wide Telegram Bot configuration resolved from `GlobalConfig`.
#[derive(Clone, Default)]
pub struct ServerTelegramConfig {
    pub bot_token: Option<String>,
    pub bot_username: Option<String>,
    pub webhook_secret_token: Option<String>,
    pub poll_for_updates: bool,
}

impl fmt::Debug for ServerTelegramConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerTelegramConfig")
            .field("bot_token", &self.bot_token.as_ref().map(|_| "[REDACTED]"))
            .field("bot_username", &self.bot_username)
            .field(
                "webhook_secret_token",
                &self.webhook_secret_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("poll_for_updates", &self.poll_for_updates)
            .finish()
    }
}

/// What the server's own SMS go out through, or its calls.
#[derive(Debug, Clone, Default)]
pub enum SentThrough {
    /// The server's Twilio account ([`ServerTelephonyConfig::twilio`]).
    #[default]
    Twilio,
    /// Another provider, or the server's own SMS and call gateway.
    Other(Box<AlternativeProviderConfig>),
    /// Nothing: what was chosen is not set up right.
    Nothing(NotSetUp),
}

/// What was chosen, and why it cannot send.
#[derive(Debug, Clone)]
pub struct NotSetUp {
    why: String,
    /// What was typed for the provider. Its webhooks are checked with this all the same: it may
    /// still report on what it sent before.
    typed: Option<(TelephonyProviderKind, ProviderSettings)>,
}

impl From<String> for NotSetUp {
    fn from(why: String) -> Self {
        Self { why, typed: None }
    }
}

impl SentThrough {
    fn provider(kind: TelephonyProviderKind, saved: ProviderSettings) -> Self {
        AlternativeProviderConfig::from_saved(kind, ProviderOwner::Server, saved)
            .map_or(Self::Twilio, |config| Self::Other(Box::new(config)))
    }

    /// The provider, when it is not Twilio.
    pub fn other(&self) -> Option<&AlternativeProviderConfig> {
        match self {
            Self::Other(config) => Some(config),
            Self::Twilio | Self::Nothing(_) => None,
        }
    }

    fn gateway(&self) -> Option<&AlternativeProviderConfig> {
        self.other()
            .filter(|config| config.kind == TelephonyProviderKind::Gateway)
    }
}

/// How the server sends messages of its own, and those of the projects without an account of
/// theirs. Read again for every message, so that a change in the Admin Dashboard counts at once.
#[derive(Clone, Default)]
pub struct ServerTelephonyConfig {
    pub sms: SentThrough,
    pub calls: SentThrough,
    /// The server's Twilio account, whether anything goes out through it now or not.
    pub twilio: Option<TwilioAccount>,
    /// What is wrong with the account the environment describes, which then sends nothing.
    pub twilio_problem: Option<String>,
    /// The secrets of the gateways that are set up, in use or not: one that was switched off may
    /// still report on what it sent before.
    pub gateway_secrets: Vec<String>,
    /// Whether projects choose the voice of their calls through the server's Twilio account.
    pub projects_choose_voice: bool,
    pub whatsapp: ServerWhatsAppConfig,
    pub telegram: ServerTelegramConfig,
}

impl std::fmt::Debug for ServerTelephonyConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Without the secrets.
        f.debug_struct("ServerTelephonyConfig")
            .field("sms", &self.sms)
            .field("calls", &self.calls)
            .field("twilio", &self.twilio)
            .field("twilio_problem", &self.twilio_problem)
            .finish_non_exhaustive()
    }
}

impl ServerTelephonyConfig {
    /// The settings as `pool` and `env` have them.
    pub async fn read(pool: &PgPool, env: &EnvSource) -> Result<Self, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber",
                      "twilioSecondaryPhoneNumbers", "twilioSmsPhoneNumbers", "twilioUsedFor",
                      "twilioCallVoice", "letProjectsChooseCallVoice", "callAndSmsProvider",
                      "callAndSmsGatewayUrl",
                      "callAndSmsGatewaySecret", "smsProvider", "smsProviderConfig",
                      "smsProviderSecrets", "callProvider", "callProviderConfig",
                      "callProviderSecrets", "metaWhatsAppAccessToken",
                      "metaWhatsAppPhoneNumberId", "metaWhatsAppAppSecret",
                      "metaWhatsAppWebhookVerifyToken", "telegramBotToken", "telegramBotUsername",
                      "telegramWebhookSecretToken", "telegramPollForUpdates"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(pool)
        .await?;
        let secret = env.encryption_secret_or_default();
        let previous = env.previous_encryption_secret();
        let saved = row.map(|row| {
            let text = |column: &str| {
                let stored: Option<String> = row.try_get(column).ok().flatten();
                if !is_kept_encrypted(column) {
                    return stored;
                }
                read_stored_value(&stored?, &secret, previous.as_deref())
            };
            let json = |column: &str| row.try_get(column).ok().flatten();
            let is_on = |column: &str| row.try_get(column).ok().flatten();
            Saved::read(&text, &json, &is_on)
        });
        Ok(saved.unwrap_or_default().settled(env))
    }

    /// The settings as `service`, which opens the encrypted ones, and `env` have them.
    pub async fn read_through(service: &PgService, env: &EnvSource) -> Result<Self, DbError> {
        let row = match find_table("GlobalConfig") {
            Some(table) => {
                let props = InteractionProps::root();
                service
                    .find_one_by_id(table, GLOBAL_CONFIG_ID, None, &props)
                    .await?
            }
            None => None,
        };
        let saved = row.map(|row| {
            Saved::read(
                &|column| pg_string_field(&row, column),
                &|column| row.get(column).cloned(),
                &|column| row.get(column).and_then(Value::as_bool),
            )
        });
        Ok(saved.unwrap_or_default().settled(env))
    }

    /// What SMS go out through, or calls.
    pub fn channel(&self, is_call: bool) -> &SentThrough {
        if is_call {
            &self.calls
        } else {
            &self.sms
        }
    }

    /// What an SMS to `to`, or a call, goes out through; an error says why nothing can send it.
    /// `passed_over` is the project's own configuration, when it has one that is not used for such
    /// messages.
    pub fn sender(
        &self,
        to: &str,
        is_call: bool,
        passed_over: Option<PassedOver>,
    ) -> Result<Sender, String> {
        match self.channel(is_call) {
            SentThrough::Other(config) => Ok(Sender::Other(config.clone())),
            SentThrough::Nothing(chosen) => Err(chosen.why.clone()),
            SentThrough::Twilio => {
                if let Some(problem) = &self.twilio_problem {
                    return Err(problem.clone());
                }
                let account = self.twilio.as_ref();
                account
                    .and_then(|account| account.sender(to, is_call))
                    .map(|sender| Sender::Twilio(Box::new(sender)))
                    .ok_or_else(|| no_twilio_account_message(is_call, passed_over))
            }
        }
    }

    /// What is missing before the server can send SMS, or make calls, in the Admin Dashboard's
    /// words (`ServerChannelSetup.getTwilioSetUpProblem`). None when [`Self::sender`] has one.
    pub fn set_up_problem(&self, is_call: bool) -> Option<String> {
        match self.channel(is_call) {
            SentThrough::Other(_) => None,
            SentThrough::Nothing(chosen) => Some(chosen.why.clone()),
            SentThrough::Twilio => self.twilio_problem.clone().or_else(|| match &self.twilio {
                Some(account) => account.numbers.cannot_send_reason(is_call),
                None => Some(nothing_set_up(is_call)),
            }),
        }
    }

    /// What SMS go out through, or calls, by the name an administrator knows it by
    /// (`getCallAndSmsSentThrough`): a gateway by its host.
    pub fn sent_through(&self, is_call: bool) -> String {
        match self.channel(is_call).other() {
            Some(gateway) if gateway.kind == TelephonyProviderKind::Gateway => {
                let url = Url::parse(&gateway.base_url).ok();
                let host = url.as_ref().and_then(Url::host_str);
                host.unwrap_or(A_GATEWAY).to_owned()
            }
            Some(provider) => provider_label(provider.kind).to_owned(),
            None => "Twilio".to_owned(),
        }
    }

    /// Whether SMS go out through the server's Twilio account, or calls, and it can send them.
    pub fn twilio_sends(&self, is_call: bool) -> bool {
        matches!(self.channel(is_call), SentThrough::Twilio)
            && self.set_up_problem(is_call).is_none()
    }

    /// The address and the secret of the SMS and call gateway that takes the server's SMS, or its
    /// calls, when one does.
    pub fn gateway_config(&self, is_call: bool) -> Option<(String, String)> {
        let gateway = self.channel(is_call).gateway()?;
        Some((gateway.base_url.clone(), gateway.api_key.clone()))
    }

    /// The gateway that takes the server's SMS, else the one that takes its calls: for what is
    /// asked about the gateway itself.
    pub fn any_gateway(&self) -> Option<(String, String)> {
        self.gateway_config(false)
            .or_else(|| self.gateway_config(true))
    }

    /// What the webhooks of `kind` about the messages this server sends on its own account (its
    /// calls, when `is_call`) are checked with. None when that channel is another provider's, or
    /// has no such secret.
    pub fn webhook_secret(&self, kind: TelephonyProviderKind, is_call: bool) -> Option<String> {
        match self.channel(is_call) {
            SentThrough::Other(provider) if provider.kind == kind => {
                provider.webhook_secret.clone()
            }
            SentThrough::Nothing(NotSetUp {
                typed: Some((typed_for, typed)),
                ..
            }) if *typed_for == kind => typed.webhook_secret(kind),
            _ => None,
        }
    }
}

/// What is missing when nobody set anything up.
fn nothing_set_up(is_call: bool) -> String {
    let missing = if is_call {
        CALL_NOT_SET_UP
    } else {
        SMS_NOT_SET_UP
    };
    missing.to_owned()
}

/// What is saved for the server's SMS, or for its calls.
#[derive(Default)]
struct SavedChannel {
    /// The provider chosen for them.
    provider: Option<String>,
    settings: Map<String, Value>,
    secrets: Map<String, Value>,
}

/// What `GlobalConfig` has of the server's channels.
#[derive(Default)]
struct Saved {
    twilio: Option<TwilioAccount>,
    /// The voice chosen for the calls of the server's Twilio account.
    call_voice: Option<String>,
    projects_choose_voice: Option<bool>,
    /// The provider of both SMS and calls, from before each had its own.
    provider_of_both: Option<String>,
    /// The gateway of both.
    gateway_url: Option<String>,
    gateway_secret: Option<String>,
    sms: SavedChannel,
    calls: SavedChannel,
    whatsapp: ServerWhatsAppConfig,
    telegram: ServerTelegramConfig,
}

impl Saved {
    fn read(
        text: &dyn Fn(&str) -> Option<String>,
        json: &dyn Fn(&str) -> Option<Value>,
        is_on: &dyn Fn(&str) -> Option<bool>,
    ) -> Self {
        // Without the spaces around it.
        let text = |column: &str| {
            let text = text(column)?.trim().to_owned();
            (!text.is_empty()).then_some(text)
        };
        let channel = |provider: &str, settings: &str, secrets: &str| SavedChannel {
            provider: text(provider),
            settings: match json(settings) {
                Some(Value::Object(settings)) => settings,
                _ => Map::new(),
            },
            secrets: parse_secrets_object(text(secrets).as_deref()),
        };
        let numbers = TwilioNumbers {
            used_for: TwilioUse::read(text("twilioUsedFor").as_deref()),
            primary: text("twilioPrimaryPhoneNumber"),
            secondary: listed_numbers(text("twilioSecondaryPhoneNumbers").as_deref()),
            sms: listed_numbers(text("twilioSmsPhoneNumbers").as_deref()),
        };
        let twilio = text("twilioAccountSID")
            .zip(text("twilioAuthToken"))
            .filter(|_| numbers.are_enough())
            .map(|(account_sid, auth_token)| TwilioAccount {
                owner: ProviderOwner::Server,
                account_sid,
                auth_token,
                numbers,
                call_voice: None,
            });
        Self {
            twilio,
            call_voice: text("twilioCallVoice"),
            projects_choose_voice: is_on("letProjectsChooseCallVoice"),
            provider_of_both: text("callAndSmsProvider"),
            gateway_url: text("callAndSmsGatewayUrl"),
            gateway_secret: text("callAndSmsGatewaySecret"),
            sms: channel("smsProvider", "smsProviderConfig", "smsProviderSecrets"),
            calls: channel("callProvider", "callProviderConfig", "callProviderSecrets"),
            whatsapp: ServerWhatsAppConfig {
                access_token: text("metaWhatsAppAccessToken"),
                phone_number_id: text("metaWhatsAppPhoneNumberId"),
                app_secret: text("metaWhatsAppAppSecret"),
                webhook_verify_token: text("metaWhatsAppWebhookVerifyToken"),
            },
            telegram: ServerTelegramConfig {
                bot_token: text("telegramBotToken"),
                bot_username: text("telegramBotUsername"),
                webhook_secret_token: text("telegramWebhookSecretToken"),
                poll_for_updates: is_on("telegramPollForUpdates").unwrap_or(false),
            },
        }
    }

    /// The settings that count: those of `env`, else the saved ones.
    fn settled(self, env: &EnvSource) -> ServerTelephonyConfig {
        let sms = named_by_environment(env, false).unwrap_or_else(|| self.chosen(false));
        let calls = named_by_environment(env, true).unwrap_or_else(|| self.chosen(true));
        let (twilio, twilio_problem) = match twilio_variables::read(env) {
            None => (self.twilio, None),
            Some(Ok(account)) => (Some(account), None),
            Some(Err(problems)) => {
                let cannot = twilio_variables::CANNOT_SEND;
                (None, Some(format!("{cannot} {problems}")))
            }
        };
        // The voice is a setting of its own, whoever says which account it is.
        let voice = env
            .get_non_empty("GLOBAL_TWILIO_CALL_VOICE")
            .or(self.call_voice);
        let voice = get_call_voice(voice.as_deref()).map(|voice| voice.value.to_owned());
        let gateway = TelephonyProviderKind::Gateway;
        let gateways = [&self.sms.secrets, &self.calls.secrets]
            .map(|secrets| ProviderSettings::new(Map::new(), saved_for(gateway, secrets)));
        let gateway_secrets = [sms.gateway(), calls.gateway()]
            .into_iter()
            .flatten()
            .map(|in_use| in_use.api_key.clone())
            .chain(gateways.iter().filter_map(|saved| saved.password("secret")))
            .chain(self.gateway_secret)
            .filter(|secret| !secret.is_empty())
            .collect();
        ServerTelephonyConfig {
            sms,
            calls,
            twilio: twilio.map(|account| TwilioAccount {
                call_voice: voice,
                ..account
            }),
            twilio_problem,
            gateway_secrets,
            // Whether the server bills its projects is asked for each call.
            projects_choose_voice: projects_choose_call_voice(
                env,
                self.projects_choose_voice,
                false,
            ),
            whatsapp: self.whatsapp,
            telegram: self.telegram,
        }
    }

    /// What the Admin Dashboard has chosen for SMS, or for calls. What was typed for the same
    /// provider for the other of the two counts for this one, where nothing was typed for it: who
    /// uses a provider for both types its settings once (`getGlobalProviderSettings`).
    fn chosen(&self, is_call: bool) -> SentThrough {
        let (own, other) = if is_call {
            (&self.calls, &self.sms)
        } else {
            (&self.sms, &self.calls)
        };
        let named = |name: &Option<String>| parse_telephony_provider_kind(name.as_deref()?);
        let kind = named(&own.provider)
            .filter(|kind| kind.can(is_call))
            .or_else(|| {
                let of_both = named(&self.provider_of_both);
                of_both.filter(|kind| *kind == TelephonyProviderKind::Gateway)
            })
            .unwrap_or(TelephonyProviderKind::Twilio);
        if kind == TelephonyProviderKind::Twilio {
            return SentThrough::Twilio;
        }
        let first_filled = |own, others| {
            let own = saved_for(kind, own);
            if own.is_empty() {
                saved_for(kind, others)
            } else {
                own
            }
        };
        let mut settings = first_filled(&own.settings, &other.settings);
        let mut secrets = first_filled(&own.secrets, &other.secrets);
        if kind != TelephonyProviderKind::Gateway {
            let saved = ProviderSettings::new(settings, secrets);
            return match settings_problem(kind, &saved, false, is_call) {
                Some(why) => SentThrough::Nothing(NotSetUp {
                    why,
                    typed: Some((kind, saved)),
                }),
                None => SentThrough::provider(kind, saved),
            };
        }
        let has_url = |settings: &Map<String, Value>| {
            let url = settings.get("url").and_then(Value::as_str);
            url.is_some_and(|url| !url.trim().is_empty())
        };
        if !has_url(&settings) {
            let Some(url) = &self.gateway_url else {
                return SentThrough::Nothing(nothing_set_up(is_call).into());
            };
            settings.insert("url".to_owned(), Value::from(url.as_str()));
            let secret = self.gateway_secret.as_deref().unwrap_or_default();
            secrets.insert("secret".to_owned(), Value::from(secret));
        }
        SentThrough::provider(kind, ProviderSettings::new(settings, secrets))
    }
}

/// What is saved for `kind`. The dashboard saves it under the provider's name, so that what was
/// typed for another one is there when an admin goes back to it.
fn saved_for(kind: TelephonyProviderKind, saved: &Map<String, Value>) -> Map<String, Value> {
    if let Some(Value::Object(own)) = saved.get(provider_kind_db_name(kind)) {
        return own.clone();
    }
    if saved.values().all(Value::is_object) {
        // Others' alone.
        return Map::new();
    }
    saved.clone()
}

/// The variable that names what SMS go out through, or calls.
fn provider_variable(is_call: bool) -> &'static str {
    if is_call {
        "GLOBAL_CALL_PROVIDER"
    } else {
        "GLOBAL_SMS_PROVIDER"
    }
}

/// What the server's log says as it starts of the variables that its SMS and calls go out with,
/// but for the voice of the calls: each beside the variable it is about.
pub fn telephony_environment_warnings(env: &EnvSource) -> Vec<(&'static str, String)> {
    let provider = |is_call: bool| match named_by_environment(env, is_call) {
        Some(SentThrough::Nothing(named)) => Some((provider_variable(is_call), named.why)),
        _ => None,
    };
    let account = twilio_variables::warning(env).map(|said| (twilio_variables::ACCOUNT_SID, said));
    [account, provider(false), provider(true)]
        .into_iter()
        .flatten()
        .collect()
}

/// What `GLOBAL_SMS_PROVIDER`, or `GLOBAL_CALL_PROVIDER`, names, whatever is saved; `None` while
/// it is not set.
fn named_by_environment(env: &EnvSource, is_call: bool) -> Option<SentThrough> {
    let variable = provider_variable(is_call);
    let written = env.get_non_empty(variable)?;
    Some(read_named(env, variable, &written, is_call).unwrap_or_else(SentThrough::Nothing))
}

/// What the Admin Dashboard is told of that variable, in place of the provider chosen there: the
/// provider it names, `null` for one that is none, and what is wrong with it. Its settings and
/// its secrets are not in it. `null` while the variable is not set.
pub fn provider_environment_answer(env: &EnvSource, is_call: bool) -> Value {
    let Some(named) = named_by_environment(env, is_call) else {
        return Value::Null;
    };
    let (kind, problem) = match named {
        SentThrough::Twilio => (Some(TelephonyProviderKind::Twilio), None),
        SentThrough::Other(config) => (Some(config.kind), None),
        SentThrough::Nothing(NotSetUp { why, typed }) => (typed.map(|(kind, _)| kind), Some(why)),
    };
    json!({"provider": kind.map(provider_kind_db_name), "problem": problem})
}

fn read_named(
    env: &EnvSource,
    variable: &str,
    written: &str,
    is_call: bool,
) -> Result<SentThrough, NotSetUp> {
    let kind = parse_telephony_provider_kind(written)
        .ok_or_else(|| format!("{variable} is set to an unknown provider \"{written}\"."))?;
    let provider = provider_kind_db_name(kind);
    if !kind.can(is_call) {
        let channel = if is_call { "Call" } else { "SMS" };
        return Err(NotSetUp::from(format!(
            "{variable} is set to {provider}, which does not support {channel}."
        )));
    }
    if kind == TelephonyProviderKind::Twilio {
        return Ok(SentThrough::Twilio);
    }
    let object = |what: &str, is_no_json: &str| {
        let name = format!("{variable}_{what}_JSON");
        let Some(written) = env.get_non_empty(&name) else {
            return Ok(Map::new());
        };
        match serde_json::from_str(&written) {
            Ok(Value::Object(object)) => Ok(object),
            Ok(_) => Err(format!("{name} must be a JSON object.")),
            Err(_) => Err(format!("{name} {is_no_json}")),
        }
    };
    let settings = object("CONFIG", "must be valid JSON.");
    let secrets = object("SECRETS", "is not valid JSON.");
    let unread: Vec<String> = [&settings, &secrets]
        .into_iter()
        .filter_map(|read| read.as_ref().err().cloned())
        .collect();
    let typed = ProviderSettings::new(settings.unwrap_or_default(), secrets.unwrap_or_default());
    let why = if unread.is_empty() {
        settings_problem(kind, &typed, false, is_call)
            .map(|problem| format!("{variable}: {problem}"))
    } else {
        Some(unread.join(" "))
    };
    match why {
        Some(why) => Err(NotSetUp {
            why,
            typed: Some((kind, typed)),
        }),
        None => Ok(SentThrough::provider(kind, typed)),
    }
}

#[cfg(test)]
mod debug_redaction_tests {
    use super::{ServerTelegramConfig, ServerWhatsAppConfig};

    #[test]
    fn server_whatsapp_and_telegram_configs_redact_secrets_in_debug() {
        let wa = ServerWhatsAppConfig {
            access_token: Some("wa-access-21433".to_owned()),
            phone_number_id: Some("100200".to_owned()),
            app_secret: Some("wa-secret-21433".to_owned()),
            webhook_verify_token: Some("wa-verify-21433".to_owned()),
        };
        let wa_dbg = format!("{wa:?}");
        assert!(wa_dbg.contains("[REDACTED]"));
        assert!(!wa_dbg.contains("wa-access-21433"));
        assert!(!wa_dbg.contains("wa-secret-21433"));
        assert!(!wa_dbg.contains("wa-verify-21433"));

        let tg = ServerTelegramConfig {
            bot_token: Some("tg-bot-21433".to_owned()),
            bot_username: Some("oneuptime_bot".to_owned()),
            webhook_secret_token: Some("tg-webhook-21433".to_owned()),
            poll_for_updates: true,
        };
        let tg_dbg = format!("{tg:?}");
        assert!(tg_dbg.contains("[REDACTED]"));
        assert!(!tg_dbg.contains("tg-bot-21433"));
        assert!(!tg_dbg.contains("tg-webhook-21433"));
    }
}
