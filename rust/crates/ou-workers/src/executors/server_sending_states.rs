//! Where the server's own channels stand, as the outage notifications read
//! them (#14399; Node's `ServerSendingStatus.getStatusFrom` and
//! `ServerSendingStatusUtil.getState`): a channel is not set up whatever it
//! remembers; failing while its sends fail, the messages it sent are not
//! delivered, or the provider refused its credentials when they were last
//! checked; working once one went out; untested before.
//!
//! A message to master admins never goes through a channel that cannot send
//! now - one not set up, or failing (`ServerSendingStatusUtil.canSendNow`).
//!
//! What the email channel needs is read as `ou_auth::server_sending` reads
//! it for the Admin Dashboard; SMS and calls as the Admin Dashboard's
//! sending status reads the server's Twilio, gateway and provider settings;
//! push needs nothing set up until a master admin turns it off. Node also
//! set aside what a channel remembers of sends made with other settings
//! (its settings' fingerprints): the Rust server does not mark what it
//! remembers with them, so what it remembers is read as it is.

pub use ou_auth::server_sending::ServerSendingState;
use ou_auth::server_sending::{email_setup_problem, ServerEmailConfig};
use ou_config::EnvSource;
use serde_json::Value;
use sqlx::{PgPool, Row as _};
use uuid::Uuid;

/// What is missing for push (`SERVER_SET_UP_PROBLEMS.pushTurnedOff`).
pub const PUSH_TURNED_OFF: &str = "Push notifications are turned off on this server.";

/// What is missing for SMS (`SERVER_SET_UP_PROBLEMS.smsNothingSetUp`).
const SMS_NOT_SET_UP: &str = "Nothing is set up for SMS.";

/// What is missing for calls (`SERVER_SET_UP_PROBLEMS.callNothingSetUp`).
const CALL_NOT_SET_UP: &str = "Nothing is set up for phone calls.";

/// The server's own channels (`ServerSendingChannel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerSendingChannel {
    /// Its email.
    Email,
    /// Its SMS.
    Sms,
    /// Its phone calls.
    Call,
    /// Its push notifications.
    Push,
}

impl ServerSendingChannel {
    /// Its key in `serverSendingHealth`.
    pub fn key(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Sms => "sms",
            Self::Call => "call",
            Self::Push => "push",
        }
    }
}

/// Where one channel stands (`ServerChannelStatus`, as far as the alerts read it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerChannelState {
    /// Not set up, untested, working or failing.
    pub state: ServerSendingState,
    /// What is missing, while it is not set up.
    pub set_up_problem: Option<String>,
    /// Since when it fails (`ServerChannelFailure.failingSince`): its sends
    /// refused, its credentials refused, or what it sent not delivered.
    pub failing_since: Option<String>,
    /// What its last failure said (`ServerChannelFailure.lastFailure`).
    pub last_failure: Option<String>,
}

impl ServerChannelState {
    /// A channel set up and untested.
    pub fn untested() -> Self {
        Self {
            state: ServerSendingState::Untested,
            set_up_problem: None,
            failing_since: None,
            last_failure: None,
        }
    }

    /// Whether a message can go through it now (`ServerSendingStatusUtil.canSendNow`):
    /// set up, and not failing.
    pub fn can_send_now(&self) -> bool {
        !matches!(
            self.state,
            ServerSendingState::NotSetUp | ServerSendingState::Failing
        )
    }
}

/// Where each of the server's own channels stands (`ServerSendingStatusAnswer.channels`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerSendingStates {
    /// Its email.
    pub email: ServerChannelState,
    /// Its SMS.
    pub sms: ServerChannelState,
    /// Its phone calls.
    pub call: ServerChannelState,
    /// Its push notifications.
    pub push: ServerChannelState,
}

impl Default for ServerSendingStates {
    /// Every channel set up and untested: each can send.
    fn default() -> Self {
        Self {
            email: ServerChannelState::untested(),
            sms: ServerChannelState::untested(),
            call: ServerChannelState::untested(),
            push: ServerChannelState::untested(),
        }
    }
}

impl ServerSendingStates {
    /// Where `channel` stands.
    pub fn of(&self, channel: ServerSendingChannel) -> &ServerChannelState {
        match channel {
            ServerSendingChannel::Email => &self.email,
            ServerSendingChannel::Sms => &self.sms,
            ServerSendingChannel::Call => &self.call,
            ServerSendingChannel::Push => &self.push,
        }
    }

    /// Whether a message can go through `channel` now.
    pub fn can_send_now(&self, channel: ServerSendingChannel) -> bool {
        self.of(channel).can_send_now()
    }
}

/// Text that says something, trimmed.
fn said(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// Where a channel stands from what is missing and what it remembers
/// (`ServerSendingStatusUtil.getState`).
pub fn state_of(set_up_problem: Option<&str>, entry: Option<&Value>) -> ServerChannelState {
    if let Some(problem) = set_up_problem {
        return ServerChannelState {
            state: ServerSendingState::NotSetUp,
            set_up_problem: Some(problem.to_string()),
            failing_since: None,
            last_failure: None,
        };
    }
    let entry = entry.and_then(Value::as_object);
    let field = |name: &str| said(entry.and_then(|entry| entry.get(name)));
    // `ServerSendingStatusUtil.getFailure`: its sends refused first, then
    // its credentials, then what it sent not delivered.
    let (failing_since, last_failure) = if field("failingSince").is_some()
        || (field("deliveryFailingSince").is_none() && field("credentialsProblem").is_none())
    {
        (field("failingSince"), field("lastFailure"))
    } else if field("credentialsProblem").is_some() {
        (
            field("credentialsFailingSince").or_else(|| field("credentialsCheckedAt")),
            field("credentialsProblem"),
        )
    } else {
        (field("deliveryFailingSince"), field("lastDeliveryFailure"))
    };
    let (failing_since, last_failure) = (
        failing_since.map(str::to_string),
        last_failure.map(str::to_string),
    );
    let state = if field("failingSince").is_some()
        || field("deliveryFailingSince").is_some()
        || field("credentialsProblem").is_some()
    {
        ServerSendingState::Failing
    } else if field("lastSucceededAt").is_some() || field("lastWorkedAt").is_some() {
        ServerSendingState::Working
    } else {
        ServerSendingState::Untested
    };
    ServerChannelState {
        state,
        set_up_problem: None,
        failing_since,
        last_failure,
    }
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|text| !text.is_empty())
}

/// The server's Twilio, gateway and provider settings, environment first
/// (`GLOBAL_TWILIO_*`), as the Admin Dashboard's sending status reads them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerTelephonySettings {
    /// `callAndSmsProvider`.
    pub call_and_sms_provider: Option<String>,
    /// `callAndSmsGatewayUrl`.
    pub gateway_url: Option<String>,
    /// `smsProvider`.
    pub sms_provider: Option<String>,
    /// `callProvider`.
    pub call_provider: Option<String>,
    /// `smsProviderConfig` has anything in it.
    pub has_sms_provider_config: bool,
    /// `callProviderConfig` has anything in it.
    pub has_call_provider_config: bool,
    /// `twilioAccountSID`.
    pub twilio_account_sid: Option<String>,
    /// `twilioAuthToken`.
    pub twilio_auth_token: Option<String>,
    /// `twilioPrimaryPhoneNumber`.
    pub twilio_primary_phone_number: Option<String>,
    /// `twilioSecondaryPhoneNumbers`.
    pub twilio_secondary_phone_numbers: Option<String>,
    /// `twilioSmsPhoneNumbers`.
    pub twilio_sms_phone_numbers: Option<String>,
    /// `twilioUsedFor`.
    pub twilio_used_for: Option<String>,
}

impl ServerTelephonySettings {
    /// The Twilio settings the environment gives in place of the saved ones,
    /// when it gives any.
    fn with_environment(mut self, env: &EnvSource) -> Self {
        let sid = env.get_non_empty("GLOBAL_TWILIO_ACCOUNT_SID");
        let token = env.get_non_empty("GLOBAL_TWILIO_AUTH_TOKEN");
        let primary = env.get_non_empty("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER");
        let secondary = env.get_non_empty("GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS");
        let sms = env.get_non_empty("GLOBAL_TWILIO_SMS_PHONE_NUMBERS");
        if sid.is_some()
            || token.is_some()
            || primary.is_some()
            || secondary.is_some()
            || sms.is_some()
        {
            self.twilio_account_sid = sid;
            self.twilio_auth_token = token;
            self.twilio_primary_phone_number = primary;
            self.twilio_secondary_phone_numbers = secondary;
            self.twilio_sms_phone_numbers = sms;
            self.twilio_used_for = env.get_non_empty("GLOBAL_TWILIO_USED_FOR");
        }
        self
    }

    /// The provider SMS (`false`) or calls (`true`) go out through: its own,
    /// else the shared one, else Twilio (`CallAndSmsProviders`).
    fn provider_of(&self, is_call: bool) -> &str {
        let own = if is_call {
            self.call_provider.as_deref()
        } else {
            self.sms_provider.as_deref()
        };
        non_empty(own)
            .or(non_empty(self.call_and_sms_provider.as_deref()))
            .unwrap_or("Twilio")
    }

    /// The gateway's URL, when SMS or calls go out through it
    /// (`CallAndSmsProviders.getGateway`).
    pub fn gateway_in_use(&self) -> Option<&str> {
        let is_gateway = |provider: &str| {
            provider.eq_ignore_ascii_case("Custom Gateway")
                || provider.eq_ignore_ascii_case("Gateway")
        };
        (is_gateway(self.provider_of(false)) || is_gateway(self.provider_of(true)))
            .then(|| non_empty(self.gateway_url.as_deref()))
            .flatten()
    }

    /// Whether SMS or calls go out through the server's Twilio account, set up
    /// (`ServerChannelSetup.getTwilioSetUpProblem` for either is none).
    pub fn is_twilio_set_up(&self) -> bool {
        let (sms, call) = self.set_up_problems();
        (self.provider_of(false).eq_ignore_ascii_case("Twilio") && sms.is_none())
            || (self.provider_of(true).eq_ignore_ascii_case("Twilio") && call.is_none())
    }

    /// The server's settings as `GlobalConfig` and the environment hold them.
    pub async fn read(pool: &PgPool, env: &EnvSource) -> Result<Self, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber",
                      "twilioSecondaryPhoneNumbers", "twilioSmsPhoneNumbers", "twilioUsedFor",
                      "callAndSmsProvider", "callAndSmsGatewayUrl",
                      "smsProvider", "callProvider", "smsProviderConfig", "callProviderConfig"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(pool)
        .await?;
        let Some(row) = row else {
            return Ok(Self::default().with_environment(env));
        };
        let sms_provider_config: Option<Value> = row.try_get("smsProviderConfig")?;
        let call_provider_config: Option<Value> = row.try_get("callProviderConfig")?;
        Ok(Self {
            call_and_sms_provider: row.try_get("callAndSmsProvider")?,
            gateway_url: row.try_get("callAndSmsGatewayUrl")?,
            sms_provider: row.try_get("smsProvider")?,
            call_provider: row.try_get("callProvider")?,
            has_sms_provider_config: has_anything(sms_provider_config.as_ref()),
            has_call_provider_config: has_anything(call_provider_config.as_ref()),
            twilio_account_sid: row.try_get("twilioAccountSID")?,
            twilio_auth_token: row.try_get("twilioAuthToken")?,
            twilio_primary_phone_number: row.try_get("twilioPrimaryPhoneNumber")?,
            twilio_secondary_phone_numbers: row.try_get("twilioSecondaryPhoneNumbers")?,
            twilio_sms_phone_numbers: row.try_get("twilioSmsPhoneNumbers")?,
            twilio_used_for: row.try_get("twilioUsedFor")?,
        }
        .with_environment(env))
    }

    /// What is missing for SMS and for calls (`ServerChannelSetup.readSetUpProblem`).
    pub fn set_up_problems(&self) -> (Option<&'static str>, Option<&'static str>) {
        let has_credentials = non_empty(self.twilio_account_sid.as_deref()).is_some()
            && non_empty(self.twilio_auth_token.as_deref()).is_some();
        let has_call_number = non_empty(self.twilio_primary_phone_number.as_deref()).is_some()
            || non_empty(self.twilio_secondary_phone_numbers.as_deref()).is_some();
        let has_sms_number =
            has_call_number || non_empty(self.twilio_sms_phone_numbers.as_deref()).is_some();
        let used_for = self
            .twilio_used_for
            .as_deref()
            .map(|used_for| used_for.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let is_for_sms = used_for != "callsonly" && used_for != "calls only";
        let is_for_calls = used_for != "smsonly" && used_for != "sms only";
        let shared = non_empty(self.call_and_sms_provider.as_deref());
        let problem = |provider: Option<&str>,
                       is_twilio_set_up: bool,
                       has_provider_config: bool,
                       missing: &'static str| {
            let provider = non_empty(provider).or(shared).unwrap_or("Twilio");
            let is_set_up = if provider.eq_ignore_ascii_case("Custom Gateway")
                || provider.eq_ignore_ascii_case("Gateway")
            {
                non_empty(self.gateway_url.as_deref()).is_some()
            } else if provider.eq_ignore_ascii_case("Twilio") {
                is_twilio_set_up
            } else {
                has_provider_config
            };
            (!is_set_up).then_some(missing)
        };
        (
            problem(
                self.sms_provider.as_deref(),
                has_credentials && has_sms_number && is_for_sms,
                self.has_sms_provider_config,
                SMS_NOT_SET_UP,
            ),
            problem(
                self.call_provider.as_deref(),
                has_credentials && has_call_number && is_for_calls,
                self.has_call_provider_config,
                CALL_NOT_SET_UP,
            ),
        )
    }
}

/// A provider's settings hold anything.
fn has_anything(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_object)
        .is_some_and(|object| !object.is_empty())
}

/// Where each of the server's own channels stands now, from `GlobalConfig`
/// and the environment. With no `GlobalConfig` row, only the environment
/// can set a channel up.
pub async fn read_server_sending_states(
    pool: &PgPool,
    env: &EnvSource,
) -> Result<ServerSendingStates, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "emailServerType", "smtpTransportType", "smtpAuthType",
                  "smtpHost", "smtpPort", "smtpUsername", "smtpPassword",
                  "smtpFromEmail", "smtpFromName", "smtpClientId", "smtpClientSecret",
                  "smtpTokenUrl", "sendgridApiKey", "sendgridFromEmail", "sendgridFromName",
                  "amazonSesAuthenticationType", "amazonSesAccessKeyId",
                  "amazonSesSecretAccessKey", "amazonSesRegion", "amazonSesFromEmail",
                  "mailgunApiKey", "mailgunDomain", "mailgunFromEmail",
                  "postmarkServerToken", "postmarkFromEmail",
                  "resendApiKey", "resendFromEmail",
                  "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber",
                  "twilioSecondaryPhoneNumbers", "twilioSmsPhoneNumbers", "twilioUsedFor",
                  "callAndSmsProvider", "callAndSmsGatewayUrl",
                  "smsProvider", "callProvider", "smsProviderConfig", "callProviderConfig",
                  "disablePushNotifications", "serverSendingHealth"
           FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(Uuid::nil())
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        let (sms, call) = ServerTelephonySettings::default()
            .with_environment(env)
            .set_up_problems();
        return Ok(ServerSendingStates {
            email: state_of(email_setup_problem(None, env).as_deref(), None),
            sms: state_of(sms, None),
            call: state_of(call, None),
            push: ServerChannelState::untested(),
        });
    };
    let health: Option<Value> = row.try_get("serverSendingHealth")?;
    let email = ServerEmailConfig {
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
    let sms_provider_config: Option<Value> = row.try_get("smsProviderConfig")?;
    let call_provider_config: Option<Value> = row.try_get("callProviderConfig")?;
    let telephony = ServerTelephonySettings {
        call_and_sms_provider: row.try_get("callAndSmsProvider")?,
        gateway_url: row.try_get("callAndSmsGatewayUrl")?,
        sms_provider: row.try_get("smsProvider")?,
        call_provider: row.try_get("callProvider")?,
        has_sms_provider_config: has_anything(sms_provider_config.as_ref()),
        has_call_provider_config: has_anything(call_provider_config.as_ref()),
        twilio_account_sid: row.try_get("twilioAccountSID")?,
        twilio_auth_token: row.try_get("twilioAuthToken")?,
        twilio_primary_phone_number: row.try_get("twilioPrimaryPhoneNumber")?,
        twilio_secondary_phone_numbers: row.try_get("twilioSecondaryPhoneNumbers")?,
        twilio_sms_phone_numbers: row.try_get("twilioSmsPhoneNumbers")?,
        twilio_used_for: row.try_get("twilioUsedFor")?,
    }
    .with_environment(env);
    let is_push_off: Option<bool> = row.try_get("disablePushNotifications")?;
    let entry = |channel: ServerSendingChannel| health.as_ref().and_then(|h| h.get(channel.key()));
    let (sms, call) = telephony.set_up_problems();
    Ok(ServerSendingStates {
        email: state_of(
            email_setup_problem(Some(&email), env).as_deref(),
            entry(ServerSendingChannel::Email),
        ),
        sms: state_of(sms, entry(ServerSendingChannel::Sms)),
        call: state_of(call, entry(ServerSendingChannel::Call)),
        push: state_of(
            (is_push_off == Some(true)).then_some(PUSH_TURNED_OFF),
            entry(ServerSendingChannel::Push),
        ),
    })
}

/// The server's WhatsApp and Telegram (`ServerExtendedSendingChannel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerExtendedChannel {
    /// Its WhatsApp, through Meta.
    WhatsApp,
    /// Its Telegram bot.
    Telegram,
}

impl ServerExtendedChannel {
    /// Both, in Node's order (`SERVER_EXTENDED_SENDING_CHANNELS`).
    pub const ALL: [Self; 2] = [Self::WhatsApp, Self::Telegram];

    /// Its key in `serverSendingHealth`.
    pub fn key(self) -> &'static str {
        match self {
            Self::WhatsApp => "whatsapp",
            Self::Telegram => "telegram",
        }
    }
}

/// The settings WhatsApp and Telegram need (`ServerChannelSetup.getExtendedSetUpProblem`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerExtendedSettings {
    /// `metaWhatsAppAccessToken`.
    pub whatsapp_access_token: Option<String>,
    /// `metaWhatsAppPhoneNumberId`.
    pub whatsapp_phone_number_id: Option<String>,
    /// `telegramBotToken`.
    pub telegram_bot_token: Option<String>,
}

impl ServerExtendedSettings {
    /// What is missing for `channel`, or none (`getExtendedSetUpProblem`).
    pub fn set_up_problem(&self, channel: ServerExtendedChannel) -> Option<&'static str> {
        match channel {
            ServerExtendedChannel::WhatsApp => {
                if non_empty(self.whatsapp_access_token.as_deref()).is_none() {
                    Some("Meta WhatsApp access token is not configured.")
                } else if non_empty(self.whatsapp_phone_number_id.as_deref()).is_none() {
                    Some("Meta WhatsApp phone number ID is not configured.")
                } else {
                    None
                }
            }
            ServerExtendedChannel::Telegram => non_empty(self.telegram_bot_token.as_deref())
                .is_none()
                .then_some("Telegram bot token is not configured."),
        }
    }
}

/// Where one of the server's extended channels stands
/// (`ServerExtendedChannelHealthStatus`, as far as OneUptime Health reads it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerExtendedChannelState {
    /// Which.
    pub channel: ServerExtendedChannel,
    /// Where it stands.
    pub state: ServerChannelState,
    /// Whether it fails because its credentials were refused when last checked.
    pub is_credentials_refused: bool,
    /// When its credentials were last checked, while it is set up.
    pub credentials_checked_at: Option<String>,
}

/// Where `channel` stands, from its settings and what it remembers
/// (`ServerSendingStatus.getExtendedChannelStatusFrom`).
pub fn extended_state_of(
    channel: ServerExtendedChannel,
    settings: &ServerExtendedSettings,
    entry: Option<&Value>,
) -> ServerExtendedChannelState {
    let problem = settings.set_up_problem(channel);
    let state = state_of(problem, entry);
    let field = |name: &str| said(entry.and_then(|entry| entry.get(name)));
    // Its credentials are why only when its sends are not (`getFailure`).
    let is_credentials_refused = state.state == ServerSendingState::Failing
        && field("failingSince").is_none()
        && field("credentialsProblem").is_some();
    ServerExtendedChannelState {
        channel,
        is_credentials_refused,
        credentials_checked_at: problem
            .is_none()
            .then(|| field("credentialsCheckedAt").map(str::to_string))
            .flatten(),
        state,
    }
}

/// WhatsApp's token and phone number ID, Telegram's bot token, and what each remembers.
type ExtendedSettingsRow = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<Value>,
);

/// Where the server's WhatsApp and Telegram stand now, from `GlobalConfig`
/// (`ServerSendingStatus.getExtendedChannelStatuses`). With no `GlobalConfig`
/// row, neither is set up.
/// The settings WhatsApp and Telegram need, as `GlobalConfig` holds them.
pub async fn read_extended_settings(pool: &PgPool) -> Result<ServerExtendedSettings, sqlx::Error> {
    let row: Option<ExtendedSettingsRow> = sqlx::query_as(
        r#"SELECT "metaWhatsAppAccessToken", "metaWhatsAppPhoneNumberId",
                      "telegramBotToken", "serverSendingHealth"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(Uuid::nil())
    .fetch_optional(pool)
    .await?;
    let (whatsapp_access_token, whatsapp_phone_number_id, telegram_bot_token, _) =
        row.unwrap_or_default();
    Ok(ServerExtendedSettings {
        whatsapp_access_token,
        whatsapp_phone_number_id,
        telegram_bot_token,
    })
}

pub async fn read_extended_channel_states(
    pool: &PgPool,
) -> Result<Vec<ServerExtendedChannelState>, sqlx::Error> {
    let row: Option<ExtendedSettingsRow> = sqlx::query_as(
        r#"SELECT "metaWhatsAppAccessToken", "metaWhatsAppPhoneNumberId",
                      "telegramBotToken", "serverSendingHealth"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(Uuid::nil())
    .fetch_optional(pool)
    .await?;
    let (whatsapp_access_token, whatsapp_phone_number_id, telegram_bot_token, health) =
        row.unwrap_or_default();
    let settings = ServerExtendedSettings {
        whatsapp_access_token,
        whatsapp_phone_number_id,
        telegram_bot_token,
    };
    Ok(ServerExtendedChannel::ALL
        .iter()
        .map(|channel| {
            extended_state_of(
                *channel,
                &settings,
                health.as_ref().and_then(|health| health.get(channel.key())),
            )
        })
        .collect())
}

/// The server's WhatsApp and Telegram, as OneUptime Health reads them.
#[derive(Debug, Clone)]
pub struct HealthExtendedChannels {
    pool: PgPool,
}

impl HealthExtendedChannels {
    /// Read from the `GlobalConfig` of `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn time_of(text: Option<&str>) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(text?.trim())
        .ok()
        .map(|time| time.with_timezone(&chrono::Utc))
}

#[async_trait::async_trait]
impl ou_admin::extended_channels::ExtendedChannelSource for HealthExtendedChannels {
    async fn channels(
        &self,
    ) -> Result<Vec<ou_admin::extended_channels::ExtendedChannelFacts>, String> {
        let states = read_extended_channel_states(&self.pool)
            .await
            .map_err(|err| err.to_string())?;
        Ok(states
            .into_iter()
            .map(|entry| ou_admin::extended_channels::ExtendedChannelFacts {
                channel: entry.channel.key().to_string(),
                is_failing: entry.state.state == ServerSendingState::Failing,
                failing_since: time_of(entry.state.failing_since.as_deref()),
                credentials_refused_at: entry
                    .is_credentials_refused
                    .then(|| time_of(entry.credentials_checked_at.as_deref()))
                    .flatten(),
                last_failure: entry.state.last_failure,
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn whatsapp_and_telegram_stand_by_their_settings_and_what_they_remember() {
        let set_up = ServerExtendedSettings {
            whatsapp_access_token: Some("token".to_string()),
            whatsapp_phone_number_id: Some(" ".to_string()),
            telegram_bot_token: Some("bot".to_string()),
        };
        let whatsapp = extended_state_of(ServerExtendedChannel::WhatsApp, &set_up, None);
        assert_eq!(whatsapp.state.state, ServerSendingState::NotSetUp);
        assert_eq!(
            whatsapp.state.set_up_problem.as_deref(),
            Some("Meta WhatsApp phone number ID is not configured.")
        );
        // Refused when its credentials were last checked: failing, for that.
        let refused = json!({
            "credentialsProblem": "Telegram refused the bot token.",
            "credentialsCheckedAt": "2026-12-17T11:00:00.000Z",
        });
        let telegram = extended_state_of(ServerExtendedChannel::Telegram, &set_up, Some(&refused));
        assert_eq!(telegram.state.state, ServerSendingState::Failing);
        assert!(telegram.is_credentials_refused);
        assert_eq!(
            telegram.state.last_failure.as_deref(),
            Some("Telegram refused the bot token.")
        );
        assert_eq!(
            telegram.credentials_checked_at.as_deref(),
            Some("2026-12-17T11:00:00.000Z")
        );
        // Its sends fail: that is why, whatever its credentials say.
        let sends = json!({
            "failingSince": "2026-12-17T09:00:00.000Z",
            "lastFailure": "Telegram answered 502.",
            "credentialsProblem": "Telegram refused the bot token.",
        });
        let failing = extended_state_of(ServerExtendedChannel::Telegram, &set_up, Some(&sends));
        assert_eq!(failing.state.state, ServerSendingState::Failing);
        assert!(!failing.is_credentials_refused);
        assert_eq!(
            failing.state.last_failure.as_deref(),
            Some("Telegram answered 502.")
        );
        assert_eq!(
            ServerExtendedSettings::default().set_up_problem(ServerExtendedChannel::Telegram),
            Some("Telegram bot token is not configured.")
        );
    }

    #[test]
    fn a_channel_is_failing_while_its_sends_fail_or_are_not_delivered_or_its_credentials_refused() {
        assert_eq!(state_of(None, None).state, ServerSendingState::Untested);
        for entry in [
            json!({"failingSince": "2026-12-01T00:00:00.000Z"}),
            json!({"deliveryFailingSince": "2026-12-01T00:00:00.000Z", "lastSucceededAt": "2026-12-01T00:00:00.000Z"}),
            json!({"credentialsProblem": "The provider refused the credentials."}),
        ] {
            let state = state_of(None, Some(&entry));
            assert_eq!(state.state, ServerSendingState::Failing, "{entry}");
            assert!(!state.can_send_now());
        }
        let working = state_of(
            None,
            Some(&json!({"lastSucceededAt": "2026-12-01T00:00:00.000Z"})),
        );
        assert_eq!(working.state, ServerSendingState::Working);
        assert!(working.can_send_now());
        // Not set up, whatever it remembers.
        let off = state_of(
            Some(PUSH_TURNED_OFF),
            Some(&json!({"lastSucceededAt": "2026-12-01T00:00:00.000Z"})),
        );
        assert_eq!(off.state, ServerSendingState::NotSetUp);
        assert_eq!(off.set_up_problem.as_deref(), Some(PUSH_TURNED_OFF));
        assert!(!off.can_send_now());
    }

    #[test]
    fn sms_and_calls_are_set_up_by_twilio_a_gateway_or_a_provider() {
        assert_eq!(
            ServerTelephonySettings::default().set_up_problems(),
            (Some(SMS_NOT_SET_UP), Some(CALL_NOT_SET_UP))
        );
        let twilio = ServerTelephonySettings {
            twilio_account_sid: Some("AC123".into()),
            twilio_auth_token: Some("token".into()),
            twilio_sms_phone_numbers: Some("+15550000000".into()),
            ..ServerTelephonySettings::default()
        };
        // A number to text from, none to call from.
        assert_eq!(twilio.set_up_problems(), (None, Some(CALL_NOT_SET_UP)));
        let calls_only = ServerTelephonySettings {
            twilio_primary_phone_number: Some("+15550000001".into()),
            twilio_used_for: Some("Calls only".into()),
            ..twilio
        };
        assert_eq!(calls_only.set_up_problems(), (Some(SMS_NOT_SET_UP), None));
        let gateway = ServerTelephonySettings {
            call_and_sms_provider: Some("Custom Gateway".into()),
            gateway_url: Some("https://gateway.example.com".into()),
            ..ServerTelephonySettings::default()
        };
        assert_eq!(gateway.set_up_problems(), (None, None));
    }

    #[test]
    fn the_environment_s_twilio_settings_stand_for_the_saved_ones() {
        let saved = ServerTelephonySettings {
            twilio_account_sid: Some("AC123".into()),
            twilio_auth_token: Some("token".into()),
            twilio_primary_phone_number: Some("+15550000001".into()),
            ..ServerTelephonySettings::default()
        };
        let env = EnvSource::from_pairs([("GLOBAL_TWILIO_ACCOUNT_SID", "AC999")]);
        // The environment names an account and no token: nothing is set up.
        assert_eq!(
            saved.with_environment(&env).set_up_problems(),
            (Some(SMS_NOT_SET_UP), Some(CALL_NOT_SET_UP))
        );
    }
}
