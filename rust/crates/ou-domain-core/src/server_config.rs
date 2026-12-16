//! The settings a OneUptime server's core routes run with
//! ([`CoreDomainConfig::for_server`]), read from its environment as Node's
//! `EnvironmentConfig` reads them, with Node's warnings.

use crate::state::CoreDomainConfig;
use ou_auth::HttpProtocol;
use ou_config::{js, ConfigWarning, EnvSource};
use std::fmt;

/// What `config.example.env` and the quickstart ship in both custom domain
/// CNAME settings (Node's `SHIPPED_CNAME_RECORD_PLACEHOLDER`), a name no
/// installation answers at.
pub const SHIPPED_CNAME_RECORD_PLACEHOLDER: &str = "oneuptime.yourcompany.com";

/// What the server says of its version when `APP_VERSION` is not set
/// (Node's `AppVersion`).
pub const UNKNOWN_VERSION: &str = "unknown";

/// JavaScript's `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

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
    ///   attempts (5) and resend cooldown (60 seconds).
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
        let at_least_one = |name: &str, default: u64, warnings: &mut Vec<ConfigWarning>| {
            parse_int_env_var(env, name, default, 1, warnings)
        };
        let previous_encryption_secret = env
            .previous_encryption_secret()
            .filter(|previous| *previous != server.encryption_secret);
        Self {
            encryption_secret: server.encryption_secret,
            previous_encryption_secret,
            github_webhook_secret: set(env.get("GITHUB_APP_WEBHOOK_SECRET"))
                .map(ToString::to_string),
            ip_whitelist_csv: env.get("IP_WHITELIST").unwrap_or_default().to_string(),
            dashboard_cname_record: cname_record_target_of(env.get("DASHBOARD_CNAME_RECORD"), host),
            status_page_cname_record,
            form_cname_record,
            verification_code_expiry_minutes: whole(at_least_one(
                "NOTIFICATION_VERIFICATION_CODE_EXPIRY_MINUTES",
                15,
                warnings,
            )),
            verification_max_attempts: u32::try_from(at_least_one(
                "NOTIFICATION_VERIFICATION_MAX_ATTEMPTS",
                5,
                warnings,
            ))
            .unwrap_or(u32::MAX),
            verification_resend_cooldown_seconds: whole(at_least_one(
                "NOTIFICATION_VERIFICATION_RESEND_COOLDOWN_SECONDS",
                60,
                warnings,
            )),
            free_plan_active_monitor_limit: parse_int_env_var(
                env,
                "ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN",
                10,
                0,
                warnings,
            ),
            billing_enabled: env.parse_switch("BILLING_ENABLED", false, true, warnings),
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

/// Node's `parseIntEnvVar(name, default, { min })`: plain decimal digits,
/// with an optional `-` and JavaScript's spaces around them, for a safe
/// integer from `min` up. Unset or blank is `default`; anything else keeps
/// `default`, with Node's warning.
pub fn parse_int_env_var(
    env: &EnvSource,
    name: &str,
    default: u64,
    min: u64,
    warnings: &mut Vec<ConfigWarning>,
) -> u64 {
    let Some(raw) = env.get(name).filter(|raw| !js::trim(raw).is_empty()) else {
        return default;
    };
    let trimmed = js::trim(raw);
    let digits = trimmed.strip_prefix('-').unwrap_or(trimmed);
    let reason = if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        format!("expected an integer >= {min}")
    } else {
        let safe = trimmed
            .parse::<i64>()
            .ok()
            .filter(|value| value.unsigned_abs() <= MAX_SAFE_INTEGER);
        match safe {
            None => "integer is out of safe range".to_string(),
            Some(value) if value < 0 || value.unsigned_abs() < min => {
                format!("must be at least {min}")
            }
            Some(value) => return value.unsigned_abs(),
        }
    };
    ou_config::record_invalid_setting(name);
    warnings.push(ConfigWarning {
        key: name.to_string(),
        message: format!(
            "Invalid environment variable {name}=\"{raw}\" ({reason}). Falling back to default {default}."
        ),
    });
    default
}
