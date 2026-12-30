//! The settings a OneUptime server's core routes run with
//! ([`CoreDomainConfig::for_server`]), read from its environment as Node's
//! `EnvironmentConfig` reads them, with Node's warnings.

use crate::network_controller::store::cluster_of;
use crate::state::CoreDomainConfig;
use ou_auth::HttpProtocol;
use ou_config::{js, ConfigWarning, EnvSource};
use ou_model_hooks::global_config::CALL_VOICE_VALUES;
use ou_notifications::email_settings::{server_email_environment, server_email_environment_answer};
use ou_notifications::telephony_config::{
    provider_environment_answer, server_twilio_environment_answer, telephony_environment_warnings,
};
use serde_json::{json, Value};
use std::fmt;

/// Node's `parseIntEnvVar`, which `ou_config` keeps for every reader.
pub use ou_config::parse_int_env_var;

/// What `config.example.env` and the quickstart ship in both custom domain
/// CNAME settings (Node's `SHIPPED_CNAME_RECORD_PLACEHOLDER`), a name no
/// installation answers at.
pub const SHIPPED_CNAME_RECORD_PLACEHOLDER: &str = "oneuptime.yourcompany.com";

/// What the server says of its version when `APP_VERSION` is not set
/// (Node's `AppVersion`).
pub const UNKNOWN_VERSION: &str = "unknown";

/// What a server knows of itself that the core routes' settings start from.
#[derive(Clone)]
pub struct ServerSettings {
    /// The encryption secret, as the server reads `ENCRYPTION_SECRET`
    /// (Node's `EncryptionSecret`).
    pub encryption_secret: String,
}

/// The secret is not printed.
impl fmt::Debug for ServerSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerSettings").finish_non_exhaustive()
    }
}

/// What the core routes alone read of a server's settings, as Node read
/// them, with Node's warnings: how the codes that verify a person's email,
/// phone and other notification methods work (`NOTIFICATION_VERIFICATION_*`),
/// and how many checked monitors the Free plan has
/// (`ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN`, which the platform's routes
/// read through the same [`ou_config::free_plan_active_monitor_limit`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreLimits {
    /// How long a code lasts, in minutes (15, from 1).
    pub verification_code_expiry_minutes: i64,
    /// How many wrong codes a method takes before it is locked (5, from 1).
    pub verification_max_attempts: u32,
    /// How long before a code can be sent again, in seconds (60, from 1).
    pub verification_resend_cooldown_seconds: i64,
    /// How many checked monitors a Free plan project may have (10, from 0).
    pub free_plan_active_monitor_limit: u64,
}

impl CoreLimits {
    /// The limits `env` sets, with a warning in `warnings` for each value
    /// Node would warn of.
    pub fn from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Self {
        let expiry_minutes = parse_int_env_var(
            env,
            "NOTIFICATION_VERIFICATION_CODE_EXPIRY_MINUTES",
            15,
            1,
            warnings,
        );
        let max_attempts = parse_int_env_var(
            env,
            "NOTIFICATION_VERIFICATION_MAX_ATTEMPTS",
            5,
            1,
            warnings,
        );
        let resend_cooldown_seconds = parse_int_env_var(
            env,
            "NOTIFICATION_VERIFICATION_RESEND_COOLDOWN_SECONDS",
            60,
            1,
            warnings,
        );
        Self {
            verification_code_expiry_minutes: whole(expiry_minutes),
            verification_max_attempts: u32::try_from(max_attempts).unwrap_or(u32::MAX),
            verification_resend_cooldown_seconds: whole(resend_cooldown_seconds),
            free_plan_active_monitor_limit: ou_config::free_plan_active_monitor_limit(
                env, warnings,
            ),
        }
    }
}

impl CoreDomainConfig {
    /// The settings a server's core routes run with: `server`'s own, and the
    /// rest from `env` as Node reads them, with a warning in `warnings` for
    /// each value Node would warn of:
    ///
    /// - `ENCRYPTION_SECRET_PREVIOUS`, while it is set and is another secret
    ///   than the server's (Node's `PreviousEncryptionSecret`);
    /// - `HOST` as it is set, and `HTTP_PROTOCOL`, `https` or `http` exactly;
    /// - `STATUS_PAGE_CNAME_RECORD` and `DASHBOARD_CNAME_RECORD`, with
    ///   `HOST`'s name in place of the placeholder the examples ship
    ///   ([`cname_record_target_of`]), and `FORM_CNAME_RECORD`, else the
    ///   status pages' record;
    /// - `APP_VERSION` (else `unknown`), `IP_WHITELIST` and
    ///   `GITHUB_APP_WEBHOOK_SECRET`;
    /// - `DISABLE_UPDATE_CHECK` (`true` or `false`, any case) and
    ///   `UPDATE_CHANNEL`, which the update status reports;
    /// - `BILLING_ENABLED`, exactly `true`, and
    ///   `ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN` (10, from 0);
    /// - the `NOTIFICATION_VERIFICATION_*` codes' expiry (15 minutes),
    ///   attempts (5) and resend cooldown (60 seconds);
    /// - the Slack and Microsoft Teams apps' settings (`SLACK_APP_*`,
    ///   `MICROSOFT_TEAMS_APP_*`, `MICROSOFT_TEAMS_CLOUD`), with
    ///   `ENCRYPTION_SECRET`, which their health entries are marked with;
    /// - how the server was installed (`INSTALLED_WITH`, `POD_NAME`,
    ///   `KUBERNETES_SERVICE_HOST`), whose backup steps the setup
    ///   checklist's Backups step opens;
    /// - which of `VAPID_PUBLIC_KEY` and `VAPID_PRIVATE_KEY` are set, and
    ///   what the TLS certificate check reads (`HOST`, `HTTP_PROTOCOL`,
    ///   `PROVISION_SSL`, `SSL_CERTIFICATE_FILE`, `NODE_EXTRA_CA_CERTS`),
    ///   for the setup checklist's browser push and HTTPS rows, and what is
    ///   wrong with `GLOBAL_TWILIO_CALL_VOICE` and
    ///   `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` ([`call_voice_problems`]),
    ///   which it says beside SMS and calls;
    /// - the `GLOBAL_EMAIL_` and `GLOBAL_TWILIO_` variables, which the Admin Dashboard shows in
    ///   place of the saved email settings and Twilio account ([`SendingEnvironment`]);
    /// - `CLICKHOUSE_CLUSTER_NAME`, the cluster stored network traffic is changed on.
    ///
    /// Whether master admins must sign in with two-factor authentication is
    /// no setting: it is read from `GlobalConfig` whenever it is asked, as
    /// Node reads it.
    pub fn for_server(
        server: ServerSettings,
        env: &EnvSource,
        warnings: &mut Vec<ConfigWarning>,
    ) -> Self {
        let host = env.get("HOST");
        let status_page_cname_record =
            cname_record_target_of(env.get("STATUS_PAGE_CNAME_RECORD"), host);
        let form_cname_record = set(env.get("FORM_CNAME_RECORD"))
            .map_or_else(|| status_page_cname_record.clone(), ToString::to_string);
        let limits = CoreLimits::from_env(env, warnings);
        let previous_encryption_secret = env
            .previous_encryption_secret()
            .filter(|previous| *previous != server.encryption_secret);
        let billing_enabled = env.parse_switch("BILLING_ENABLED", false, true, warnings);
        let data_source_block_private_addresses = env.parse_switch(
            "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
            false,
            false,
            warnings,
        );
        Self {
            encryption_secret: server.encryption_secret,
            previous_encryption_secret,
            github_webhook_secret: set(env.get("GITHUB_APP_WEBHOOK_SECRET"))
                .map(ToString::to_string),
            ip_whitelist_csv: env.get("IP_WHITELIST").unwrap_or_default().to_string(),
            dashboard_cname_record: cname_record_target_of(env.get("DASHBOARD_CNAME_RECORD"), host),
            status_page_cname_record,
            form_cname_record,
            verification_code_expiry_minutes: limits.verification_code_expiry_minutes,
            verification_max_attempts: limits.verification_max_attempts,
            verification_resend_cooldown_seconds: limits.verification_resend_cooldown_seconds,
            free_plan_active_monitor_limit: limits.free_plan_active_monitor_limit,
            billing_enabled,
            data_source_block_private_addresses,
            server_version: set(env.get("APP_VERSION"))
                .unwrap_or(UNKNOWN_VERSION)
                .to_string(),
            host: host.unwrap_or_default().to_string(),
            http_protocol: match env.parse_exact_choice(
                "HTTP_PROTOCOL",
                &["http", "https"],
                warnings,
            ) {
                "https" => HttpProtocol::Https,
                _ => HttpProtocol::Http,
            },
            update_check_disabled: env.parse_switch("DISABLE_UPDATE_CHECK", false, false, warnings),
            update_channel: ou_workers::update_check::ReleaseChannel::from_setting(
                env.get("UPDATE_CHANNEL"),
            ),
            slack_app: ou_notifications::workspace_app_health::SlackAppSettings::from_lookup(
                |name| env.get(name).map(str::to_string),
            ),
            microsoft_teams_app:
                ou_notifications::workspace_app_health::MicrosoftTeamsAppSettings::from_lookup(
                    |name| env.get(name).map(str::to_string),
                ),
            install_kind: ou_config::setup::InstallKind::from_env(env),
            browser_push_keys: crate::state::BrowserPushKeys::from_env(env),
            tls_certificates: ou_admin::tls_certificates::TlsCertificateSettings::from_env(env),
            call_voice_problems: call_voice_problems(env, billing_enabled),
            sending_environment: SendingEnvironment::from_env(env, billing_enabled),
            open_source_deployment_webhook_url: set(env.get("OPEN_SOURCE_DEPLOYMENT_WEBHOOK_URL"))
                .map(ToString::to_string),
            operator_slack: ou_notifications::operator_slack::OperatorSlackWebhooks::from_lookup(
                |name| env.get_non_empty(name),
            ),
            clickhouse_cluster: cluster_of(env),
        }
    }
}

/// `GLOBAL_TWILIO_CALL_VOICE`, which sets the voice of the server's calls.
const CALL_VOICE_SETTING: &str = "GLOBAL_TWILIO_CALL_VOICE";
/// `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE`, which lets projects choose theirs.
const LET_PROJECTS_CHOOSE_CALL_VOICE_SETTING: &str = "GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE";

/// A setting of the server's call voice, as its variable says it.
struct CallVoiceSetting<T> {
    /// Whether the variable sets it: the one saved in the Admin Dashboard is not used then.
    is_set: bool,
    value: T,
    /// What is wrong with it, by the variable's name.
    problem: Option<String>,
}

/// The voice of the server's calls (Node's `readCallVoice`, #11064): none for one that
/// OneUptime does not offer.
fn read_call_voice(env: &EnvSource) -> CallVoiceSetting<Option<&str>> {
    let written = js::trim(env.get(CALL_VOICE_SETTING).unwrap_or_default());
    let value = Some(written).filter(|voice| CALL_VOICE_VALUES.contains(voice));
    let problem = (!written.is_empty() && value.is_none()).then(|| {
        format!(
            "{CALL_VOICE_SETTING}: \"{}\" is not a voice OneUptime offers, so calls speak with your Twilio account's default voice. Set it to one of {}, or leave it empty to choose the voice in the Admin Dashboard.",
            ou_db_pg::typed_values::refused_value(written),
            CALL_VOICE_VALUES.join(", "),
        )
    });
    CallVoiceSetting {
        is_set: !written.is_empty(),
        value,
        problem,
    }
}

/// Whether projects choose the voice of their calls (Node's `readLetProjectsChooseCallVoice`,
/// #11462): they do not while it is neither true nor false. A server that bills its projects for
/// calls ignores it.
fn read_let_projects_choose_call_voice(
    env: &EnvSource,
    is_billing_enabled: bool,
) -> CallVoiceSetting<bool> {
    let written = js::trim(
        env.get(LET_PROJECTS_CHOOSE_CALL_VOICE_SETTING)
            .unwrap_or_default(),
    );
    let problem = match written.to_lowercase().as_str() {
        "" => None,
        _ if is_billing_enabled => Some(format!(
            "{LET_PROJECTS_CHOOSE_CALL_VOICE_SETTING} is set, but this server bills its projects for calls, as OneUptime Cloud does: projects never choose the voice of their calls through its Twilio account, so the variable is ignored. Remove it."
        )),
        "true" | "false" => None,
        _ => Some(format!(
            "{LET_PROJECTS_CHOOSE_CALL_VOICE_SETTING}: \"{}\" is neither true nor false, so projects speak with the server's voice until it is fixed. Set it to true or false, or leave it empty to set Let projects choose their call voice in the Admin Dashboard.",
            ou_db_pg::typed_values::refused_value(written),
        )),
    };
    let is_set = !written.is_empty() && !is_billing_enabled;
    CallVoiceSetting {
        is_set,
        value: is_set && written.to_lowercase() == "true",
        problem,
    }
}

/// What is wrong with the settings of the server's call voice, each beside its variable.
fn call_voice_warnings(env: &EnvSource, is_billing_enabled: bool) -> Vec<(&'static str, String)> {
    let voice = read_call_voice(env).problem;
    let choose = read_let_projects_choose_call_voice(env, is_billing_enabled).problem;
    [
        (CALL_VOICE_SETTING, voice),
        (LET_PROJECTS_CHOOSE_CALL_VOICE_SETTING, choose),
    ]
    .into_iter()
    .filter_map(|(variable, problem)| Some((variable, problem?)))
    .collect()
}

/// What is wrong with the settings of the server's call voice, by the variable's name. Calls
/// still go out, so the setup checklist says each beside SMS and calls, whatever they stand at.
pub fn call_voice_problems(env: &EnvSource, is_billing_enabled: bool) -> Vec<String> {
    call_voice_warnings(env, is_billing_enabled)
        .into_iter()
        .map(|(_, problem)| problem)
        .collect()
}

/// What the app's log says as it starts of the variables that the server's email, SMS and calls
/// are set with, each beside the variable it is about: what is wrong with them, and which nothing
/// reads. The Admin Dashboard says the same where these are set.
pub fn sending_warnings(env: &EnvSource, is_billing_enabled: bool) -> Vec<ConfigWarning> {
    server_email_environment(env)
        .warnings()
        .into_iter()
        .map(|said| ("GLOBAL_EMAIL_SERVER_TYPE", said))
        .chain(telephony_environment_warnings(env))
        .chain(call_voice_warnings(env, is_billing_enabled))
        .map(|(variable, message)| ConfigWarning {
            key: variable.to_owned(),
            message,
        })
        .collect()
}

/// What the Admin Dashboard is told of the environment variables the server sends with, in place
/// of the settings saved there: without a password, a key or a token, only whether each is set.
#[derive(Debug, Clone, PartialEq)]
pub struct SendingEnvironment {
    /// `ServerEmailEnvironmentAnswer`.
    pub email: Value,
    /// `ServerTwilioEnvironmentAnswer`: the account, and what is set apart from it, the two
    /// settings of the call voice and what SMS and calls each go out through.
    pub twilio: Value,
}

impl SendingEnvironment {
    /// What is told of the variables of `env`.
    pub fn from_env(env: &EnvSource, is_billing_enabled: bool) -> Self {
        let mut twilio = server_twilio_environment_answer(env);
        let voice = read_call_voice(env);
        let choose = read_let_projects_choose_call_voice(env, is_billing_enabled);
        for (key, value) in [
            ("isCallVoiceSetByEnvironment", json!(voice.is_set)),
            ("callVoice", json!(voice.value)),
            ("callVoiceProblem", json!(voice.problem)),
            (
                "isLetProjectsChooseCallVoiceSetByEnvironment",
                json!(choose.is_set),
            ),
            ("letProjectsChooseCallVoice", json!(choose.value)),
            ("letProjectsChooseCallVoiceProblem", json!(choose.problem)),
            ("smsProvider", provider_environment_answer(env, false)),
            ("callProvider", provider_environment_answer(env, true)),
        ] {
            twilio[key] = value;
        }
        Self {
            email: server_email_environment_answer(env),
            twilio,
        }
    }
}

/// A value JavaScript's `value || fallback` keeps: one that is set and not
/// empty.
fn set(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

/// A safe integer as the `i64` the settings hold it in.
fn whole(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// The address a custom domain points its CNAME record at, from the
/// setting's `value` and `HOST` (Node's `cnameRecordTargetOf`): `HOST`'s
/// name ([`cname_target_of_host`]) in place of the placeholder the examples
/// ship, when it has one, and every other value - an empty one, which turns
/// custom domains off, among them - as it is.
pub fn cname_record_target_of(value: Option<&str>, host: Option<&str>) -> String {
    let value = value.unwrap_or_default();
    if js::trim(value).to_lowercase() != SHIPPED_CNAME_RECORD_PLACEHOLDER {
        return value.to_string();
    }
    let of_host = cname_target_of_host(host);
    if of_host.is_empty() {
        value.to_string()
    } else {
        of_host
    }
}

/// `HOST`'s name without its port when it is a domain name a CNAME record
/// can point at, and nothing for an IP address (an IPv6 one in brackets, as
/// `HOST` writes it), `localhost` or nothing (Node's `cnameTargetOfHost`).
/// A port is what follows the last `:`, after a name, an IPv4 address or a
/// bracketed IPv6 address.
pub fn cname_target_of_host(host: Option<&str>) -> String {
    let text = js::trim(host.unwrap_or_default());
    let bracketed = text.starts_with('[');
    let hostname = match text.rfind(':') {
        Some(colon)
            if colon > 0
                && (!bracketed || text[..colon].ends_with(']'))
                && is_port_number(&text[colon + 1..])
                && (bracketed || text.find(':') == Some(colon)) =>
        {
            &text[..colon]
        }
        _ => text,
    };
    if hostname.is_empty()
        || hostname.to_lowercase() == "localhost"
        || is_ipv4_address(hostname)
        || hostname.contains(':')
    {
        return String::new();
    }
    hostname.to_string()
}

/// One to five digits (Node's `PORT_NUMBER`, `/^\d{1,5}$/`).
fn is_port_number(text: &str) -> bool {
    (1..=5).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

/// Four groups of one to three digits, between dots (Node's
/// `IPV4_ADDRESS`, `/^\d{1,3}(\.\d{1,3}){3}$/`).
fn is_ipv4_address(text: &str) -> bool {
    let groups: Vec<&str> = text.split('.').collect();
    groups.len() == 4
        && groups.iter().all(|group| {
            (1..=3).contains(&group.len()) && group.bytes().all(|b| b.is_ascii_digit())
        })
}
