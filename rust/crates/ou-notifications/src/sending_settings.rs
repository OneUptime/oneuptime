//! The settings the server's own channels send with, each as a keyed hash (Node's
//! `ServerSendingSettings`). What a channel learned is marked with it, because it says nothing of
//! other settings. The email, SMS and call settings and the way of the pushes can come from the
//! environment, and those change without a word when the server is started again. The hashes are
//! Node's, so that an upgrade forgets nothing.
//!
//! WhatsApp and Telegram have no mark: their settings are only ever saved in the Admin Dashboard,
//! and a save forgets what was learned with the ones before it.

use std::sync::Arc;

use ou_auth::server_sending::{can_send_email_publicly, ServerEmailConfig};
use ou_config::EnvSource;
use ou_crypto::{hmac_sha256_hex, read_stored_value};
use parking_lot::RwLock;
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::email_settings::{server_email_environment, EmailServerType, ServerEmailSettings};
use crate::email_store::SETTINGS_COLUMNS;
use crate::push_support::DEFAULT_PUSH_NOTIFICATION_RELAY_URL;
use crate::router::alt_callbacks::provider_kind_db_name;
use crate::sending_health::ServerSendingChannel;
use crate::telephony_config::{is_kept_encrypted, SentThrough, ServerTelephonyConfig};

const ENCRYPTION_SECRET: &str = "ENCRYPTION_SECRET";
const ENCRYPTION_SECRET_PREVIOUS: &str = "ENCRYPTION_SECRET_PREVIOUS";

/// Where `GlobalConfig` keeps what the server remembers of its sends.
const SENDING_HEALTH_COLUMN: &str = "serverSendingHealth";

/// How much of its hash stands for a recipient.
const RECIPIENT_KEY_LENGTH: usize = 16;

/// The environment this process sends with, once the server has started with it. It can hold more
/// than the process was given: the values of its `--env-file` too.
static ENVIRONMENT: RwLock<Option<Arc<EnvSource>>> = RwLock::new(None);

/// Says that this process sends with `env`.
pub fn send_with_environment(env: &EnvSource) {
    *ENVIRONMENT.write() = Some(Arc::new(env.clone()));
}

/// The environment this process sends with: its own until the server has started.
pub(crate) fn environment() -> Result<Arc<EnvSource>, sqlx::Error> {
    if let Some(env) = ENVIRONMENT.read().clone() {
        return Ok(env);
    }
    let own = EnvSource::from_process_env();
    own.map(Arc::new)
        .map_err(|error| sqlx::Error::Configuration(error.into()))
}

/// The mark of the settings that `channel` sends with now. None for WhatsApp and Telegram.
pub async fn mark_of_settings(
    pool: &PgPool,
    env: &EnvSource,
    channel: ServerSendingChannel,
) -> Result<Option<String>, sqlx::Error> {
    let settings = match channel {
        ServerSendingChannel::Email => email_settings(pool, env).await?,
        ServerSendingChannel::Sms | ServerSendingChannel::Call => {
            let config = ServerTelephonyConfig::read(pool, env).await?;
            describe_telephony(&config, channel == ServerSendingChannel::Call)
        }
        ServerSendingChannel::Push => push_settings(pool, env).await?,
        ServerSendingChannel::WhatsApp | ServerSendingChannel::Telegram => return Ok(None),
    };
    Ok(Some(fingerprint(&settings, env)))
}

/// The mark of the settings that something without a mark was learned with: the saved ones, from
/// before a server marked what it learned. Node did not remember anything of pushes until then.
pub(crate) async fn mark_of_saved_settings(
    pool: &PgPool,
    env: &EnvSource,
    channel: ServerSendingChannel,
) -> Result<Option<String>, sqlx::Error> {
    if channel == ServerSendingChannel::Push {
        return mark_of_settings(pool, env, channel).await;
    }
    let mut nothing_else = EnvSource::new();
    for name in [ENCRYPTION_SECRET, ENCRYPTION_SECRET_PREVIOUS] {
        if let Some(secret) = env.get(name) {
            nothing_else.set(name, secret);
        }
    }
    mark_of_settings(pool, &nothing_else, channel).await
}

/// What stands for a recipient among the failures of a channel, so that they can be counted
/// without being named.
pub(crate) fn recipient_key(recipient: &str, env: &EnvSource) -> String {
    let recipient = recipient.trim().to_lowercase();
    let parts = ["delivery-recipient".to_owned(), recipient];
    let mut key = fingerprint(&parts, env);
    key.truncate(RECIPIENT_KEY_LENGTH);
    key
}

/// A keyed hash of `parts`, each with its length before it, so that no two lists read alike.
fn fingerprint(parts: &[String], env: &EnvSource) -> String {
    let message: String = std::iter::once("server-sending-settings:v1")
        .chain(parts.iter().map(String::as_str))
        .map(|part| format!("{}:{part}", part.encode_utf16().count()))
        .collect();
    let secret = env.encryption_secret_or_default();
    hmac_sha256_hex(secret.as_bytes(), message.as_bytes())
}

// ============================================================================
// Email
// ============================================================================

/// The settings the server sends email with: the `GLOBAL_EMAIL_` variables' once
/// `GLOBAL_EMAIL_SERVER_TYPE` is set, else the saved ones.
async fn email_settings(pool: &PgPool, env: &EnvSource) -> Result<Vec<String>, sqlx::Error> {
    let environment = server_email_environment(env);
    if environment.is_set {
        // Nothing is sent while something is wrong with them.
        let usable = environment.settings.as_ref();
        return Ok(describe_email(usable.filter(|_| environment.is_usable())));
    }
    let saved = saved_email_settings(pool, env).await?;
    Ok(describe_email(Some(&saved)))
}

/// Whether the server can send email, by what it sends email with and by what it remembers of its
/// sends (`ServerSendingStatus.canSendEmailPublicly`).
pub async fn can_send_email(pool: &PgPool) -> Result<bool, sqlx::Error> {
    let env = environment()?;
    let row = saved_email_columns(pool).await?;
    let saved = row.map(|row| ServerEmailConfig {
        server_sending_health: row.get(SENDING_HEALTH_COLUMN).cloned(),
        ..ServerEmailConfig::from(&ServerEmailSettings::from_saved_row(&row))
    });
    Ok(can_send_email_publicly(saved.as_ref(), &env))
}

/// The email settings as they are saved, with what the server remembers of its sends. None where
/// nothing was ever saved.
async fn saved_email_columns(pool: &PgPool) -> Result<Option<Map<String, Value>>, sqlx::Error> {
    let columns = SETTINGS_COLUMNS.iter().chain([&SENDING_HEALTH_COLUMN]);
    let columns: Vec<String> = columns.map(|column| format!(r#""{column}""#)).collect();
    let sql = format!(
        r#"SELECT to_jsonb(saved) FROM (
               SELECT {} FROM "GlobalConfig" WHERE "_id" = $1 AND "deletedAt" IS NULL
           ) saved"#,
        columns.join(", ")
    );
    let row: Option<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(Uuid::nil())
        .fetch_optional(pool)
        .await?;
    Ok(match row {
        Some(Value::Object(row)) => Some(row),
        _ => None,
    })
}

/// The email settings as they are saved, opened. No row is one that holds nothing.
async fn saved_email_settings(
    pool: &PgPool,
    env: &EnvSource,
) -> Result<ServerEmailSettings, sqlx::Error> {
    let Some(mut row) = saved_email_columns(pool).await? else {
        return Ok(ServerEmailSettings::default());
    };
    let secret = env.encryption_secret_or_default();
    let previous = env.previous_encryption_secret();
    for (_, value) in row
        .iter_mut()
        .filter(|(column, _)| is_kept_encrypted(column))
    {
        if let Value::String(stored) = value {
            let opened = read_stored_value(stored, &secret, previous.as_deref());
            *value = opened.map_or(Value::Null, Value::String);
        }
    }
    Ok(ServerEmailSettings::from_saved_row(&row))
}

/// Email settings as a list of texts, in Node's order: the type, and what that type is sent with,
/// a choice left open as the one it stands for. None is what sends nothing.
fn describe_email(settings: Option<&ServerEmailSettings>) -> Vec<String> {
    let Some(settings) = settings else {
        return vec!["email".to_owned(), "sends-nothing".to_owned()];
    };
    let or = |value: &Option<String>, otherwise: &str| {
        let value = value.as_deref().filter(|text| !text.is_empty());
        value.unwrap_or(otherwise).to_owned()
    };
    let text = |value: &Option<String>| or(value, "");
    let custom_smtp = EmailServerType::CustomSmtp;
    let server_type = or(&settings.email_server_type, custom_smtp.as_str());
    let sent_with = match EmailServerType::from_saved(&server_type).unwrap_or(custom_smtp) {
        EmailServerType::CustomSmtp => vec![
            or(&settings.smtp_transport_type, "SMTP"),
            text(&settings.smtp_host),
            text(&settings.smtp_port.map(|port| port.to_string())),
            settings.is_smtp_secure.unwrap_or(false).to_string(),
            or(&settings.smtp_auth_type, "Username and Password"),
            text(&settings.smtp_username),
            text(&settings.smtp_password),
            or(&settings.smtp_oauth_provider_type, "Client Credentials"),
            text(&settings.smtp_client_id),
            text(&settings.smtp_client_secret),
            text(&settings.smtp_token_url),
            text(&settings.smtp_scope),
            text(&settings.smtp_from_email),
            text(&settings.smtp_from_name),
        ],
        EmailServerType::Sendgrid => vec![
            text(&settings.sendgrid_api_key),
            text(&settings.sendgrid_from_email),
            text(&settings.sendgrid_from_name),
        ],
        EmailServerType::AmazonSes => vec![
            or(&settings.amazon_ses_authentication_type, "Access Key"),
            text(&settings.amazon_ses_access_key_id),
            text(&settings.amazon_ses_secret_access_key),
            text(&settings.amazon_ses_region),
            text(&settings.amazon_ses_from_email),
            text(&settings.amazon_ses_from_name),
        ],
        EmailServerType::Mailgun => vec![
            text(&settings.mailgun_api_key),
            text(&settings.mailgun_domain),
            or(&settings.mailgun_region, "US"),
            text(&settings.mailgun_from_email),
            text(&settings.mailgun_from_name),
        ],
        EmailServerType::Postmark => vec![
            text(&settings.postmark_server_token),
            text(&settings.postmark_from_email),
            text(&settings.postmark_from_name),
        ],
        EmailServerType::Resend => vec![
            text(&settings.resend_api_key),
            text(&settings.resend_from_email),
            text(&settings.resend_from_name),
        ],
    };
    let mut parts = vec!["email".to_owned(), server_type];
    parts.extend(sent_with);
    parts
}

// ============================================================================
// SMS and calls
// ============================================================================

/// What SMS go out through, or calls: a gateway, another provider with all that is set for it, or
/// the Twilio account with its numbers.
fn describe_telephony(config: &ServerTelephonyConfig, is_call: bool) -> Vec<String> {
    if let Some((url, secret)) = config.gateway_config(is_call) {
        return vec!["gateway".to_owned(), url, secret];
    }
    match config.channel(is_call) {
        SentThrough::Other(provider) => {
            let [settings, secrets] = provider.saved.as_texts();
            let name = provider_kind_db_name(provider.kind).to_owned();
            vec!["provider".to_owned(), name, settings, secrets]
        }
        SentThrough::Nothing(_) => vec!["sends-nothing".to_owned()],
        SentThrough::Twilio => {
            let account = config.twilio.clone();
            let (account_sid, auth_token, numbers) = account
                .map(|account| (account.account_sid, account.auth_token, account.numbers))
                .unwrap_or_default();
            vec![
                "twilio".to_owned(),
                account_sid.trim().to_owned(),
                auth_token.trim().to_owned(),
                numbers.used_for.stored().to_owned(),
                numbers.primary.unwrap_or_default().trim().to_owned(),
                numbers.secondary.join(","),
                numbers.sms.join(","),
            ]
        }
    }
}

// ============================================================================
// Push
// ============================================================================

/// The way the pushes go: to Expo with this server's access token, or through the push relay, and
/// the key pair that browsers know them by.
async fn push_settings(pool: &PgPool, env: &EnvSource) -> Result<Vec<String>, sqlx::Error> {
    let (via, with) = match env.get_non_empty("EXPO_ACCESS_TOKEN") {
        Some(token) => ("expo", token),
        None => {
            let relay = env.get_non_empty("PUSH_NOTIFICATION_RELAY_URL");
            let by_default = || DEFAULT_PUSH_NOTIFICATION_RELAY_URL.to_owned();
            ("relay", relay.unwrap_or_else(by_default))
        }
    };
    let (public_key, private_key) = browser_push_keys(pool, env).await?;
    Ok(vec![
        "push".to_owned(),
        via.to_owned(),
        with,
        public_key,
        private_key,
    ])
}

/// The key pair of the environment, else the one this server made for itself, if it has yet.
/// Browsers get no pushes while the environment has only half of one.
async fn browser_push_keys(
    pool: &PgPool,
    env: &EnvSource,
) -> Result<(String, String), sqlx::Error> {
    let public_key = env.get_non_empty("VAPID_PUBLIC_KEY");
    let private_key = env.get_non_empty("VAPID_PRIVATE_KEY");
    if public_key.is_some() || private_key.is_some() {
        return Ok(public_key.zip(private_key).unwrap_or_default());
    }
    let made: Option<(String, String)> = sqlx::query_as(
        r#"SELECT "publicKey", "privateKey" FROM "InstanceVapidKey"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(Uuid::nil())
    .fetch_optional(pool)
    .await?;
    let secret = env.encryption_secret_or_default();
    let previous = env.previous_encryption_secret();
    let opened = made.and_then(|(public_key, private_key)| {
        let private_key = read_stored_value(&private_key, &secret, previous.as_deref())?;
        Some((public_key.trim().to_owned(), private_key.trim().to_owned()))
    });
    Ok(opened.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    const SECRET: (&str, &str) = (ENCRYPTION_SECRET, "a-secret-of-this-server");

    fn parts(of: &[&str]) -> Vec<String> {
        of.iter().map(|&part| part.to_owned()).collect()
    }

    /// The hash Node makes of `message`: each part behind its length and a colon.
    fn node_hash(message: &str) -> String {
        hmac_sha256_hex(SECRET.1.as_bytes(), message.as_bytes())
    }

    #[test]
    fn a_mark_is_nodes_keyed_hash_of_the_settings() {
        let env = EnvSource::from_pairs([SECRET]);
        let settings = ServerEmailSettings {
            email_server_type: Some("Sendgrid".to_owned()),
            sendgrid_api_key: Some("key".to_owned()),
            sendgrid_from_email: Some("a@b.c".to_owned()),
            ..ServerEmailSettings::default()
        };
        assert_eq!(
            fingerprint(&describe_email(Some(&settings)), &env),
            node_hash("26:server-sending-settings:v15:email8:Sendgrid3:key5:a@b.c0:")
        );
        // Lengths are counted as JavaScript counts them.
        assert_eq!(
            fingerprint(&parts(&["\u{1f600}"]), &env),
            node_hash("26:server-sending-settings:v12:\u{1f600}")
        );
        let key = recipient_key(" Ada@Example.com ", &env);
        let whole =
            node_hash("26:server-sending-settings:v118:delivery-recipient15:ada@example.com");
        assert_eq!(key.len(), 16);
        assert!(whole.starts_with(&key));
    }

    #[test]
    fn email_settings_are_what_their_type_is_sent_with() {
        let nothing_saved = describe_email(Some(&ServerEmailSettings::default()));
        assert_eq!(
            nothing_saved,
            [
                "email",
                "Custom SMTP",
                "SMTP",
                "",
                "",
                "false",
                "Username and Password",
                "",
                "",
                "Client Credentials",
                "",
                "",
                "",
                "",
                "",
                "",
            ]
        );
        assert_eq!(describe_email(None), ["email", "sends-nothing"]);
        for (server_type, count) in [
            ("Sendgrid", 5),
            ("Amazon SES", 8),
            ("Mailgun", 7),
            ("Postmark", 5),
            ("Resend", 5),
            ("Custom SMTP", 16),
            ("Carrier pigeon", 16),
        ] {
            let of_type = ServerEmailSettings {
                email_server_type: Some(server_type.to_owned()),
                ..ServerEmailSettings::default()
            };
            let described = describe_email(Some(&of_type));
            assert_eq!(described.len(), count, "{server_type}");
            assert_eq!(described[1], server_type);
        }
    }

    #[tokio::test]
    async fn the_variables_are_the_email_settings_once_they_are_set() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let key = ou_crypto::encrypt("SG.key", SECRET.1);
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "emailServerType", "sendgridApiKey",
                   "sendgridFromEmail", "smtpPort", "isSMTPSecure")
               VALUES ($1, 1, 'Sendgrid', $2, 'ops@example.com', 587, TRUE)
               ON CONFLICT ("_id") DO UPDATE SET "emailServerType" = 'Sendgrid',
                   "sendgridApiKey" = $2, "sendgridFromEmail" = 'ops@example.com',
                   "smtpPort" = 587, "isSMTPSecure" = TRUE"#,
        )
        .bind(Uuid::nil())
        .bind(key)
        .execute(&pool)
        .await?;
        let saved = EnvSource::from_pairs([SECRET]);
        // A new installation has this name to send from.
        let as_saved = parts(&[
            "email",
            "Sendgrid",
            "SG.key",
            "ops@example.com",
            "OneUptime",
        ]);
        assert_eq!(email_settings(&pool, &saved).await?, as_saved);
        let row = saved_email_settings(&pool, &saved).await?;
        assert_eq!((row.smtp_port, row.is_smtp_secure), (Some(587), Some(true)));

        let set = EnvSource::from_pairs([
            SECRET,
            ("GLOBAL_EMAIL_SERVER_TYPE", "custom-smtp"),
            ("GLOBAL_EMAIL_FROM_EMAIL", " Alerts@Example.com "),
            ("GLOBAL_EMAIL_FROM_NAME", "Alerts"),
            ("GLOBAL_EMAIL_SMTP_HOST", "smtp.example.com"),
            ("GLOBAL_EMAIL_SMTP_PORT", "587"),
            ("GLOBAL_EMAIL_SMTP_REQUIRE_TLS", "TRUE"),
            ("GLOBAL_EMAIL_SMTP_USERNAME", "mailer"),
            ("GLOBAL_EMAIL_SMTP_PASSWORD", "pa ss"),
            ("GLOBAL_EMAIL_SENDGRID_API_KEY", "ignored"),
        ]);
        let of_the_variables = parts(&[
            "email",
            "Custom SMTP",
            "SMTP",
            "smtp.example.com",
            "587",
            "true",
            "Username and Password",
            "mailer",
            "pa ss",
            "Client Credentials",
            "",
            "",
            "",
            "",
            "alerts@example.com",
            "Alerts",
        ]);
        assert_eq!(email_settings(&pool, &set).await?, of_the_variables);
        let email = ServerSendingChannel::Email;
        assert_eq!(
            mark_of_settings(&pool, &set, email).await?,
            Some(fingerprint(&of_the_variables, &set))
        );
        // What has no mark was learned with the saved ones.
        assert_eq!(
            mark_of_saved_settings(&pool, &set, email).await?,
            mark_of_settings(&pool, &saved, email).await?
        );

        // Variables with something wrong send nothing, whatever is saved.
        for wrong in ["resend", "carrier-pigeon"] {
            let env = EnvSource::from_pairs([SECRET, ("GLOBAL_EMAIL_SERVER_TYPE", wrong)]);
            let nothing = parts(&["email", "sends-nothing"]);
            assert_eq!(email_settings(&pool, &env).await?, nothing, "{wrong}");
        }

        // The host is no secret: what was typed is it, and not what it is the ciphertext of.
        let typed = ou_crypto::encrypt("the password of another", SECRET.1);
        sqlx::query(r#"UPDATE "GlobalConfig" SET "smtpHost" = $1"#)
            .bind(&typed)
            .execute(&pool)
            .await?;
        let row = saved_email_settings(&pool, &saved).await?;
        assert_eq!(row.smtp_host, Some(typed));
        assert_eq!(row.sendgrid_api_key.as_deref(), Some("SG.key"));
        Ok(())
    }

    #[tokio::test]
    async fn sms_and_calls_are_marked_with_what_each_goes_out_through() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "twilioAccountSID", "twilioAuthToken",
                   "twilioPrimaryPhoneNumber", "twilioSecondaryPhoneNumbers")
               VALUES ($1, 1, 'AC-saved', 'saved-token', '+14155550100', '+447700900100, +4915112345678')
               ON CONFLICT ("_id") DO UPDATE SET "twilioAccountSID" = 'AC-saved',
                   "twilioAuthToken" = 'saved-token', "twilioPrimaryPhoneNumber" = '+14155550100',
                   "twilioSecondaryPhoneNumbers" = '+447700900100, +4915112345678'"#,
        )
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;
        let describe = |pairs: Vec<(&'static str, &'static str)>, is_call: bool| {
            let pool = pool.clone();
            async move {
                let env = EnvSource::from_pairs(pairs);
                let config = ServerTelephonyConfig::read(&pool, &env).await?;
                Ok::<_, sqlx::Error>(describe_telephony(&config, is_call))
            }
        };
        let saved = parts(&[
            "twilio",
            "AC-saved",
            "saved-token",
            "Calls and SMS",
            "+14155550100",
            "+447700900100,+4915112345678",
            "",
        ]);
        assert_eq!(describe(vec![SECRET], false).await?, saved);
        assert_eq!(describe(vec![SECRET], true).await?, saved);

        let variables = vec![
            SECRET,
            ("GLOBAL_TWILIO_ACCOUNT_SID", "AC-variables"),
            ("GLOBAL_TWILIO_AUTH_TOKEN", "their-token"),
            ("GLOBAL_TWILIO_USED_FOR", "sms-only"),
            (
                "GLOBAL_TWILIO_SMS_PHONE_NUMBERS",
                "+14155550111,+447700900111",
            ),
        ];
        let of_the_variables = parts(&[
            "twilio",
            "AC-variables",
            "their-token",
            "SMS only",
            "",
            "",
            "+14155550111,+447700900111",
        ]);
        assert_eq!(describe(variables.clone(), false).await?, of_the_variables);
        // Without their token they send nothing, and the saved account is not used either.
        let halved: Vec<_> = variables.iter().copied().take(2).collect();
        let nothing = parts(&["twilio", "", "", "Calls and SMS", "", "", ""]);
        assert_eq!(describe(halved, false).await?, nothing);

        // Which provider sends is a setting too, and one of each channel.
        let gateway = vec![
            SECRET,
            ("GLOBAL_SMS_PROVIDER", "Gateway"),
            (
                "GLOBAL_SMS_PROVIDER_CONFIG_JSON",
                r#"{"url":"https://gateway.example.com/hook"}"#,
            ),
            ("GLOBAL_SMS_PROVIDER_SECRETS_JSON", r#"{"secret":"shared"}"#),
        ];
        assert_eq!(
            describe(gateway.clone(), false).await?,
            ["gateway", "https://gateway.example.com/hook", "shared"]
        );
        assert_eq!(describe(gateway, true).await?, saved);
        let telnyx = vec![
            SECRET,
            ("GLOBAL_SMS_PROVIDER", "Telnyx"),
            (
                "GLOBAL_SMS_PROVIDER_CONFIG_JSON",
                r#"{"fromNumber":"+14155550122"}"#,
            ),
            ("GLOBAL_SMS_PROVIDER_SECRETS_JSON", r#"{"apiKey":"KEY"}"#),
        ];
        assert_eq!(
            describe(telnyx, false).await?,
            [
                "provider",
                "Telnyx",
                r#"{"fromNumber":"+14155550122"}"#,
                r#"{"apiKey":"KEY"}"#
            ]
        );

        // The account is no secret: what was typed is it, and not what it is the ciphertext of.
        let typed = ou_crypto::encrypt("the password of another", SECRET.1);
        sqlx::query(r#"UPDATE "GlobalConfig" SET "twilioAccountSID" = $1"#)
            .bind(&typed)
            .execute(&pool)
            .await?;
        assert_eq!(describe(vec![SECRET], false).await?[1], typed);
        Ok(())
    }

    #[tokio::test]
    async fn pushes_are_marked_with_the_way_they_go() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let relay = EnvSource::from_pairs([SECRET]);
        let by_default = parts(&["push", "relay", DEFAULT_PUSH_NOTIFICATION_RELAY_URL, "", ""]);
        assert_eq!(push_settings(&pool, &relay).await?, by_default);

        let private_key = ou_crypto::encrypt("private", SECRET.1);
        sqlx::query(
            r#"INSERT INTO "InstanceVapidKey" ("_id", "publicKey", "privateKey", "version")
               VALUES ($1, 'public', $2, 1)"#,
        )
        .bind(Uuid::nil())
        .bind(private_key)
        .execute(&pool)
        .await?;
        let expo = EnvSource::from_pairs([SECRET, ("EXPO_ACCESS_TOKEN", " token ")]);
        let to_expo = parts(&["push", "expo", "token", "public", "private"]);
        assert_eq!(push_settings(&pool, &expo).await?, to_expo);
        let half = EnvSource::from_pairs([SECRET, ("VAPID_PUBLIC_KEY", "theirs")]);
        assert_eq!(push_settings(&pool, &half).await?, by_default);

        // WhatsApp's and Telegram's settings are only ever saved.
        for channel in [
            ServerSendingChannel::WhatsApp,
            ServerSendingChannel::Telegram,
        ] {
            assert_eq!(mark_of_settings(&pool, &expo, channel).await?, None);
        }
        Ok(())
    }
}
