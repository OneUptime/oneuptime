//! The support bundle (`GET` & `POST /api/admin/health/support-bundle`,
//! #15730): the Node release's `answerSupportBundle` (`App/API/AdminHealth.ts`).
//!
//! One JSON document whose top-level keys are exactly those the Support
//! Bundle page of OneUptime Health lists before it is downloaded
//! (`SUPPORT_BUNDLE_CONTENTS` in
//! `AdminDashboard/src/Pages/Health/SupportBundleContents.ts`), so an admin
//! knows what leaves the install. Each holds what Node's held there,
//! redacted as Node redacted it: a setting's secret only as set, a
//! placeholder or unset; the configuration only from its allow list, never a
//! name that looks like a credential's; the Admin Dashboard's settings only
//! as switches, kinds and numbers; every message scrubbed of the credentials
//! it quotes.
//!
//! A section this server does not fill yet says so and names the issue that
//! tracks its port ([`not_collected_yet`], [`NOT_COLLECTED_SECTIONS`]): it is
//! never left out, nor passed off as empty. Each section is read on its own,
//! as Node's `readOr` read them: one that cannot be read is null, and the
//! others still come.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use futures::future::BoxFuture;
use ou_config::settings_list::{
    effective_settings, setting_definition, SecretState, SettingSource, SettingType,
    SettingValueState,
};
use ou_config::EnvSource;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};

use crate::enterprise_license::EnterpriseLicenseFeaturesFacts;
use crate::support_bundle_probes;
use crate::AdminState;

/// The issue that tracked the sections ported in #15899.
pub const NOT_COLLECTED_ISSUE: u32 = 15899;

/// The sections Node's bundle held that this server does not fill yet:
/// empty now that every section listed on OneUptime Health > Support Bundle
/// is collected (#15899).
pub const NOT_COLLECTED_SECTIONS: &[&str] = &[];

/// What a section this server does not fill yet holds: that it is not
/// collected, and the issue that tracks its port.
pub fn not_collected_yet() -> Value {
    json!({
        "isCollected": false,
        "reason": "This OneUptime server does not collect this section yet.",
        "trackingIssue": format!(
            "https://github.com/OneUptime/oneuptime/issues/{NOT_COLLECTED_ISSUE}"
        ),
    })
}

/// A time as JavaScript's `toISOString` writes it: milliseconds, and `Z`.
fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A number as JavaScript writes it in JSON: a whole one without a
/// fraction, and null for what JSON cannot hold.
fn js_number(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

// ---------------------------------------------------------------------------
// The settings: `config`, `configWarnings` and `settings`
// ---------------------------------------------------------------------------

/// Operationally relevant settings whose values `config` holds
/// (`SUPPORT_CONFIG_ALLOW_LIST`): pool sizes, timeouts, switches and the
/// datastores' hosts and ports, never a user name, a password, a secret, a
/// token, an OTLP header or TLS material. Each only when it is set. Of
/// Node's, those this release no longer reads
/// (`Scripts/Settings/Config/NoLongerRead.ts`) are left out: they change
/// nothing on this server.
pub const SUPPORT_CONFIG_ALLOW_LIST: &[&str] = &[
    "NODE_ENV",
    "HOST",
    // What the operator asked for; the edition this process runs is `instance.edition`.
    "IS_ENTERPRISE_EDITION",
    "ONEUPTIME_EDITION",
    "BILLING_ENABLED",
    "LOG_LEVEL",
    "APP_VERSION",
    "GIT_SHA",
    "RUN_DATABASE_MIGRATIONS_ON_BOOT",
    "TRUSTED_PROXY_HOPS",
    "DISABLE_TELEMETRY",
    "DISABLE_TELEMETRY_INGESTION",
    "DISABLE_UPDATE_CHECK",
    "DISABLE_INSTANCE_CHECK_IN",
    "DISABLE_QUEUE_WORKERS",
    "RECEIVES_INGRESS_TRAFFIC",
    "DISABLE_AUTOMATIC_INCIDENT_CREATION",
    "DISABLE_AUTOMATIC_ALERT_CREATION",
    "DISABLE_ON_CALL_CALENDAR_FEED",
    "ON_CALL_CALENDAR_FEED_RATE_LIMIT_WINDOW_SECONDS",
    "ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW",
    "ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_IP_PER_WINDOW",
    "DISABLE_MCP_OAUTH",
    "DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS",
    "DATABASE_HOST",
    "DATABASE_PORT",
    "DATABASE_NAME",
    "DATABASE_MAX_OPEN_CONNECTIONS",
    "DATABASE_STATEMENT_TIMEOUT_MS",
    "DATABASE_LOCK_TIMEOUT_MS",
    "DATABASE_IDLE_IN_TRANSACTION_TIMEOUT_MS",
    "DATABASE_CONNECTION_TIMEOUT_MS",
    "DATABASE_IDLE_TIMEOUT_MS",
    "DATABASE_CONNECTION_MAX_LIFETIME_MS",
    "DATABASE_IDLE_SESSION_TIMEOUT_MS",
    "DATABASE_SLOW_QUERY_LOG_THRESHOLD_MS",
    "DATABASE_MAX_QUEUE_JOB_CONNECTIONS",
    "PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS",
    "PROBE_SCHEDULING_MAX_CONCURRENT_MONITOR_TEST_REQUESTS",
    "CLICKHOUSE_HOST",
    "CLICKHOUSE_PORT",
    "CLICKHOUSE_DATABASE",
    "CLICKHOUSE_IS_HOST_HTTPS",
    "CLICKHOUSE_MAX_OPEN_CONNECTIONS",
    "CLICKHOUSE_INGEST_MAX_OPEN_CONNECTIONS",
    "VALKEY_HOST",
    "VALKEY_PORT",
    "VALKEY_DB",
    // The names these carried until 13.0.0: an install still on them names its cache too.
    "REDIS_HOST",
    "REDIS_PORT",
    "REDIS_DB",
    "WORKFLOW_TIMEOUT_IN_MS",
    "WORKFLOW_SCRIPT_TIMEOUT_IN_MS",
];

/// What a setting's name holds when it looks like a credential's, each an
/// alternative of `secretSettingNames.pattern` in
/// `Common/Utils/SecretPatterns.json`, which every support bundle hides by
/// (`SECRET_SETTING_NAME_PATTERN`): read without regard to case, `$` for the
/// end of the name.
pub const SECRET_SETTING_NAME_ALTERNATIVES: &[&str] = &[
    "PASSWORD",
    "PASSPHRASE",
    "SECRET",
    "TOKEN",
    "PRIVATE",
    "CREDENTIAL",
    "APIKEY",
    "_KEY",
    "HEADERS",
    "CERT",
    "_CA$",
    "_SSL",
    "AUTH",
    "WEBHOOK",
    "HEARTBEAT_URL",
    "CONNECTION_STRING",
];

/// The names [`SECRET_SETTING_NAME_ALTERNATIVES`] reads as a credential's
/// whose values are provably not secret (`secretSettingNames.exceptions`).
pub const SECRET_SETTING_NAME_EXCEPTIONS: &[&str] = &[
    "ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW",
    "DISABLE_MCP_OAUTH",
    "DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS",
];

/// Whether a setting's name looks like a credential's, so its value is
/// never told (`SECRET_KEY_PATTERN`, less its exceptions).
pub fn is_secret_setting_name(name: &str) -> bool {
    if SECRET_SETTING_NAME_EXCEPTIONS.contains(&name) {
        return false;
    }
    let name = name.to_ascii_uppercase();
    SECRET_SETTING_NAME_ALTERNATIVES
        .iter()
        .any(|alternative| match alternative.strip_suffix('$') {
            Some(ending) => name.ends_with(ending),
            None => name.contains(alternative),
        })
}

/// What a value a person reads may quote of a credential, taken out
/// (`scrubSecretsFromMessage`).
fn scrubbed(text: &str) -> String {
    ou_log_redaction::redact_log_string(text)
}

/// What the bundle says of the settings this process runs with, worked out
/// from its environment as it starts (the environment does not change while
/// it runs).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BundleSettings {
    /// `config`: the allow-listed settings that are set, as set
    /// (`getRedactedConfig`).
    pub config: Map<String, Value>,
    /// The settings set to a value OneUptime cannot read, each as the
    /// warning it logs, its value hidden when its name looks like a
    /// credential's (`getRedactedConfigWarnings`).
    pub config_warnings: Vec<Value>,
    /// `settings`: every setting of the list, with the value it runs with and
    /// where that comes from; a secret only as set, a placeholder or unset
    /// (`getSupportBundleSettings`).
    pub settings: Vec<Value>,
    /// `outboundProxy`: the proxy each scheme goes through, as host:port and
    /// never its user name or password, `NO_PROXY`, and what goes directly
    /// whatever `NO_PROXY` says (`OutboundProxySummary.read`).
    pub outbound_proxy: Value,
}

impl BundleSettings {
    /// What the bundle says of the settings `env` gives.
    pub fn from_env(env: &EnvSource) -> Self {
        let config = SUPPORT_CONFIG_ALLOW_LIST
            .iter()
            .filter(|name| !is_secret_setting_name(name))
            .filter_map(|name| {
                env.get(name)
                    .map(|value| ((*name).to_string(), Value::String(value.to_string())))
            })
            .collect();
        let mut config_warnings = Vec::new();
        let mut settings = Vec::new();
        for setting in effective_settings(env) {
            let mut entry = Map::new();
            entry.insert("name".to_string(), json!(setting.name));
            if setting.is_secret {
                entry.insert(
                    "secret".to_string(),
                    json!(crate::admin_configuration::secret_state_name(
                        setting.secret_state.unwrap_or(SecretState::Unset)
                    )),
                );
            } else {
                entry.insert("value".to_string(), json!(setting.value));
            }
            entry.insert(
                "source".to_string(),
                json!(match setting.source {
                    SettingSource::Default => "default",
                    SettingSource::Environment => "environment",
                }),
            );
            if setting.state == SettingValueState::Invalid {
                entry.insert("invalid".to_string(), json!(setting.reason));
                let read = setting.read_from.as_deref().unwrap_or(&setting.name);
                config_warnings.push(config_warning(
                    read,
                    env.get(read).unwrap_or_default(),
                    &setting.name,
                    setting.reason.as_deref().unwrap_or_default(),
                ));
            }
            if let Some(read_from) = &setting.read_from {
                entry.insert("readFrom".to_string(), json!(read_from));
            }
            settings.push(Value::Object(entry));
        }
        Self {
            config,
            config_warnings,
            settings,
            outbound_proxy: outbound_proxy(env),
        }
    }

    /// The warnings: those of the list's settings this process could not
    /// read, then the other settings it recorded as invalid since it started
    /// (`ou_config::invalid_settings`), of which it kept the name alone.
    pub fn config_warnings(&self) -> Vec<Value> {
        let mut warnings = self.config_warnings.clone();
        for name in ou_config::invalid_settings() {
            if !warnings.iter().any(|warning| warning["envVar"] == name) {
                warnings.push(json!({
                    "envVar": name,
                    "rawValue": null,
                    "fallbackValue": null,
                    "reason": null,
                    "message": format!("{name} has an invalid value; using default."),
                }));
            }
        }
        warnings
    }
}

/// One setting's warning, as `getRedactedConfigWarnings` says it: the value
/// `env_var` held, what is used instead and why.
fn config_warning(env_var: &str, raw: &str, setting: &str, reason: &str) -> Value {
    let default_value = setting_definition(setting).and_then(|definition| {
        let default_value = definition.default_value.as_deref()?;
        Some(match definition.kind {
            SettingType::Boolean => match default_value {
                "true" => json!(true),
                "false" => json!(false),
                other => json!(other),
            },
            SettingType::Integer | SettingType::Number | SettingType::Duration => default_value
                .trim()
                .parse::<f64>()
                .map_or_else(|_| json!(default_value), js_number),
            _ => json!(default_value),
        })
    });
    let fallback_value = default_value.unwrap_or(Value::Null);
    if is_secret_setting_name(env_var) {
        return json!({
            "envVar": env_var,
            "rawValue": "***REDACTED***",
            "fallbackValue": fallback_value,
            "reason": reason,
            "message": format!("{env_var} has an invalid value; using default."),
        });
    }
    let fallback_text = match &fallback_value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    json!({
        "envVar": env_var,
        "rawValue": scrubbed(raw),
        "fallbackValue": fallback_value,
        "reason": reason,
        "message": scrubbed(&format!(
            "Invalid environment variable {env_var}=\"{raw}\" ({reason}). Falling back to default {fallback_text}."
        )),
    })
}

// ---------------------------------------------------------------------------
// `outboundProxy`
// ---------------------------------------------------------------------------

/// The settings that name a host of OneUptime's own, as "host" or
/// "host:port" (`OWN_SERVICE_HOST_SETTINGS`).
const OWN_SERVICE_HOST_SETTINGS: [&str; 9] = [
    "SERVER_APP_HOSTNAME",
    "SERVER_HOME_HOSTNAME",
    "DATABASE_HOST",
    "DATABASE_DIRECT_HOST",
    "DATABASE_READ_REPLICA_HOST",
    "CLICKHOUSE_HOST",
    "CLICKHOUSE_READ_HOST",
    "VALKEY_HOST",
    "REDIS_HOST",
];

/// The settings that name one of OneUptime's own services by its URL
/// (`OWN_SERVICE_URL_SETTINGS`).
const OWN_SERVICE_URL_SETTINGS: [&str; 1] = ["TELEMETRY_WRITER_URL"];

/// This machine, as the summary names it (`THIS_MACHINE_ENTRIES`).
const THIS_MACHINE_ENTRIES: [&str; 4] = ["localhost", "*.localhost", "127.0.0.0/8", "::1"];

/// A host as a URL's hostname has it: lower case, no brackets, no final dot.
fn normalized_host(host: &str) -> String {
    let mut host = host.trim().to_lowercase();
    if host.len() >= 2 && host.starts_with('[') && host.ends_with(']') {
        host = host[1..host.len() - 1].to_string();
    }
    host.trim_end_matches('.').to_string()
}

/// Whether `host`, a URL's hostname, is this machine, by name or address
/// (`OwnServiceHosts.isThisMachine`): 127.0.0.0/8, 0.0.0.0, ::1 and ::, an
/// IPv4 address written as IPv6 included.
fn is_this_machine(host: &str) -> bool {
    let host = normalized_host(host);
    if host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    let is_this_machine_v4 =
        |address: std::net::Ipv4Addr| address.is_loopback() || address.is_unspecified();
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(address)) => is_this_machine_v4(address),
        Ok(std::net::IpAddr::V6(address)) => {
            address.is_loopback()
                || address.is_unspecified()
                || address.to_ipv4_mapped().is_some_and(is_this_machine_v4)
        }
        Err(_) => false,
    }
}

/// OneUptime's own hosts on this server, and the name endings that are its
/// own too (`OwnServiceHosts.read`).
fn own_service_hosts(env: &EnvSource) -> (Vec<String>, Vec<String>) {
    let mut hosts: Vec<String> = Vec::new();
    for setting in OWN_SERVICE_HOST_SETTINGS {
        for entry in env.get(setting).unwrap_or_default().split(',') {
            let entry = entry.trim();
            let host = match entry
                .strip_prefix('[')
                .and_then(|rest| rest.split_once(']'))
            {
                Some((inside, port))
                    if port.is_empty()
                        || port
                            .strip_prefix(':')
                            .is_some_and(|port| port.bytes().all(|byte| byte.is_ascii_digit())) =>
                {
                    normalized_host(inside)
                }
                // A port after a name or an IPv4 address; an IPv6 address has more colons.
                _ if entry.matches(':').count() == 1 => {
                    let (name, port) = entry.rsplit_once(':').unwrap_or((entry, ""));
                    if port.bytes().all(|byte| byte.is_ascii_digit()) {
                        normalized_host(name)
                    } else {
                        normalized_host(entry)
                    }
                }
                _ => normalized_host(entry),
            };
            if !host.is_empty() {
                hosts.push(host);
            }
        }
    }
    for setting in OWN_SERVICE_URL_SETTINGS {
        let value = env.get(setting).unwrap_or_default().trim();
        if let Some(host) = url::Url::parse(value)
            .ok()
            .and_then(|url| url.host_str().map(normalized_host))
            .filter(|host| !host.is_empty())
        {
            hosts.push(host);
        }
    }
    let mut unique: Vec<String> = Vec::new();
    for host in hosts {
        if !unique.contains(&host) {
            unique.push(host);
        }
    }
    // A Kubernetes Service's name: <name>.<namespace>.svc.<cluster domain>.
    let mut cluster_domains = vec!["cluster.local".to_string()];
    for host in &unique {
        let parts: Vec<&str> = host.splitn(4, '.').collect();
        if let [name, namespace, "svc", domain] = parts.as_slice() {
            if !name.is_empty()
                && !namespace.is_empty()
                && !domain.is_empty()
                && !cluster_domains.iter().any(|known| known == domain)
            {
                cluster_domains.push((*domain).to_string());
            }
        }
    }
    let mut suffixes = vec![".svc".to_string()];
    suffixes.extend(
        cluster_domains
            .iter()
            .map(|domain| format!(".svc.{domain}")),
    );
    (unique, suffixes)
}

/// A variable as the outbound proxy reads it: lower case first, its value
/// trimmed; none when empty.
fn proxy_variable(env: &EnvSource, name: &str) -> Option<(String, String)> {
    [name.to_lowercase(), name.to_uppercase()]
        .into_iter()
        .find_map(|written| {
            let value = env.get(&written).unwrap_or_default().trim().to_string();
            (!value.is_empty()).then_some((written, value))
        })
}

/// The proxy `scheme`'s requests go through (`readScheme`): as host:port,
/// whether its URL holds credentials - never shown - and why the server
/// cannot send through it.
fn proxy_of_scheme(env: &EnvSource, scheme: &str) -> Value {
    let Some((set_in, value)) = proxy_variable(env, &format!("{scheme}_proxy"))
        .or_else(|| proxy_variable(env, "all_proxy"))
    else {
        return json!({
            "scheme": scheme,
            "setIn": null,
            "proxy": null,
            "hasCredentials": false,
            "problem": null,
        });
    };
    let written = if value.contains("://") {
        value
    } else {
        format!("{scheme}://{value}")
    };
    let Some(proxy) = url::Url::parse(&written)
        .ok()
        .filter(|proxy| proxy.host_str().is_some_and(|host| !host.is_empty()))
    else {
        // Not a URL: whatever it holds is not shown.
        return json!({
            "scheme": scheme,
            "setIn": set_in,
            "proxy": null,
            "hasCredentials": false,
            "problem": "It is not a URL.",
        });
    };
    let host = proxy.host_str().unwrap_or_default();
    let port = proxy
        .port()
        .map(|port| port.to_string())
        .or_else(|| match proxy.scheme() {
            "https" => Some("443".to_string()),
            "http" => Some("80".to_string()),
            _ => None,
        });
    json!({
        "scheme": scheme,
        "setIn": set_in,
        "proxy": port.map_or_else(|| host.to_string(), |port| format!("{host}:{port}")),
        "hasCredentials": !proxy.username().is_empty()
            || proxy.password().is_some_and(|password| !password.is_empty()),
        "problem": if matches!(proxy.scheme(), "http" | "https") {
            Value::Null
        } else {
            json!("It is not an http or https proxy.")
        },
    })
}

/// The outbound proxy as the server's settings say it (`OutboundProxySummary.read`).
fn outbound_proxy(env: &EnvSource) -> Value {
    let schemes = [proxy_of_scheme(env, "https"), proxy_of_scheme(env, "http")];
    let is_set = schemes.iter().any(|scheme| !scheme["setIn"].is_null());
    let no_proxy: Vec<String> = proxy_variable(env, "no_proxy")
        .map(|(_, value)| {
            value
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|entry| !entry.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if !is_set {
        return json!({
            "isSet": false,
            "schemes": schemes,
            "noProxy": no_proxy,
            "directWhateverNoProxySays": [],
        });
    }
    let (hosts, suffixes) = own_service_hosts(env);
    // The host of a proxy as summarized: "proxy.corp:3128" or "[::1]:3128".
    let host_of = |proxy: &str| -> String {
        if let Some((inside, _)) = proxy
            .strip_prefix('[')
            .and_then(|rest| rest.split_once(']'))
        {
            return inside.to_string();
        }
        match proxy.rsplit_once(':') {
            Some((host, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => {
                host.to_string()
            }
            _ => proxy.to_string(),
        }
    };
    let is_any_proxy_elsewhere = schemes.iter().any(|scheme| {
        scheme["proxy"]
            .as_str()
            .is_some_and(|proxy| !is_this_machine(&host_of(proxy)))
    });
    let mut direct: Vec<String> = hosts;
    direct.extend(suffixes.iter().map(|suffix| format!("*{suffix}")));
    if is_any_proxy_elsewhere {
        direct.extend(
            THIS_MACHINE_ENTRIES
                .iter()
                .map(|entry| (*entry).to_string()),
        );
    }
    json!({
        "isSet": true,
        "schemes": schemes,
        "noProxy": no_proxy,
        "directWhateverNoProxySays": direct,
    })
}

// ---------------------------------------------------------------------------
// `trustedCaCertificates`, `twilioCallbacks` and `probeWorkRefusals`
// ---------------------------------------------------------------------------

/// The certificate authorities of your own the server trusts, from the file
/// `NODE_EXTRA_CA_CERTS` names: each one's subject, issuer, validity and
/// fingerprint, never the file's contents (`TrustedCaCertificates.read`).
fn trusted_ca_certificates(state: &AdminState, now: DateTime<Utc>) -> Value {
    let Some(file) = state
        .health_settings()
        .runtime_config
        .trusted_ca_file
        .as_deref()
    else {
        return json!({
            "isSet": false,
            "file": null,
            "certificates": [],
            "unreadableBlocks": 0,
            "problem": null,
            "reason": null,
        });
    };
    let read = crate::runtime_config::read_trusted_ca_certificates(file, now);
    if read.is_unreadable {
        return json!({
            "isSet": true,
            "file": file,
            "certificates": [],
            "unreadableBlocks": 0,
            "problem": "unreadable",
            "reason": read.reason,
        });
    }
    let certificates: Vec<Value> = read
        .certificates
        .iter()
        .map(|certificate| {
            json!({
                "subject": certificate.subject,
                "issuer": certificate.issuer,
                "validFrom": iso(certificate.valid_from),
                "expiresAt": iso(certificate.expires_at),
                "daysUntilExpiry": certificate.days_until_expiry,
                "fingerprint": certificate.fingerprint,
                "isCertificateAuthority": certificate.is_certificate_authority,
            })
        })
        .collect();
    json!({
        "isSet": true,
        "file": file,
        "unreadableBlocks": read.unreadable_blocks,
        "problem": if certificates.is_empty() { json!("no-certificates") } else { Value::Null },
        "certificates": certificates,
        "reason": null,
    })
}

/// Twilio's callbacks refused in the last day, by kind, and the SMS and
/// calls still waiting for theirs (`readScrubbedTwilioCallbacks`): each
/// refusal's reason scrubbed as every message in the bundle is; the kinds
/// null when Valkey cannot be read, those waiting when PostgreSQL cannot.
async fn twilio_callbacks(state: &AdminState, now: DateTime<Utc>) -> Value {
    use crate::twilio_callbacks::{read_callback_kinds, read_callback_logs};
    let (kinds, logs) = tokio::join!(
        async {
            match state.cache_backend() {
                Some(cache) => read_callback_kinds(cache.as_ref(), now).await.ok(),
                None => None,
            }
        },
        async {
            match state.postgres_pool() {
                Some(pool) => read_callback_logs(pool, now)
                    .await
                    .map_err(|err| {
                        tracing::error!(
                            "OneUptime Health could not read the SMS and calls waiting for Twilio's callbacks: {err}"
                        );
                    })
                    .ok(),
                None => None,
            }
        }
    );
    let kinds = kinds.map(|kinds| {
        kinds
            .iter()
            .map(|kind| {
                json!({
                    "kind": kind.kind,
                    "refused": kind.refused,
                    "lastRefusedAt": kind.last_refused_at.map(iso),
                    "lastRefusalReason": kind.last_refusal_reason.as_deref().map(scrubbed),
                    "lastAcceptedAt": kind.last_accepted_at.map(iso),
                })
            })
            .collect::<Vec<_>>()
    });
    json!({
        "kinds": kinds,
        "unanswered": logs.as_ref().map(|(unanswered, _)| json!({
            "sms": unanswered.sms,
            "calls": unanswered.calls,
            "newestUnansweredAt": unanswered.newest_unanswered_at.map(iso),
            "newestAnsweredAt": unanswered.newest_answered_at.map(iso),
        })),
        "isOnCallCallsInUse": logs.is_some_and(|(_, is_in_use)| is_in_use),
        "readAt": iso(now),
    })
}

/// The App replicas refusing the probes their work, and how many report
/// (`ProbeSchedulingFleetMetrics.readWorkRefusals`): null without Valkey, or
/// when it cannot be read.
async fn probe_work_refusals(state: &AdminState, now: DateTime<Utc>) -> Value {
    let Some(cache) = state.cache_backend() else {
        return Value::Null;
    };
    let Some(refusals) = crate::probe_work_refusals::read_work_refusals(
        cache.as_ref(),
        state.probe_scheduling_cache_key(),
        now,
    )
    .await
    else {
        return Value::Null;
    };
    json!({
        "replicas": refusals.replicas.iter().map(|replica| json!({
            "replica": replica.replica,
            "since": iso(replica.since),
            "lastRefusingAt": iso(replica.last_refusing_at),
            "isRefusingNow": replica.is_refusing_now,
            "asked": replica.asked,
            "refused": replica.refused,
            "probes": replica.probes,
        })).collect::<Vec<_>>(),
        "replicasReporting": refusals.replicas_reporting,
    })
}

// ---------------------------------------------------------------------------
// `instance` and `runtime`
// ---------------------------------------------------------------------------

/// The release, build, edition and license this process runs, and HOST
/// (`instance`). The edition is the one this process runs, never the raw
/// `IS_ENTERPRISE_EDITION` setting (`getSupportBundleEdition`). This server
/// runs no Node.js: `nodeVersion` is null.
async fn instance(state: &AdminState) -> Value {
    let is_enterprise = state.enterprise_features.is_enterprise_edition();
    json!({
        "appVersion": state.app_version(),
        "gitSha": state.health_settings().git_sha.as_deref().unwrap_or("unknown"),
        "edition": if is_enterprise { "Enterprise" } else { "Community" },
        "license": if is_enterprise { license(state).await } else { Value::Null },
        "host": &*state.ingress.host,
        "nodeVersion": null,
    })
}

/// The license's status, verification, grace reason, dates, limits and
/// covered features, never its key, token or company (`getSupportBundleLicense`).
async fn license(state: &AdminState) -> Value {
    let facts = match &state.license {
        Some(source) => source.license().await,
        None => None,
    };
    let Some(facts) = facts else {
        return json!({ "status": "unknown" });
    };
    let features = match facts.features {
        Some(EnterpriseLicenseFeaturesFacts::All) => json!("all"),
        Some(EnterpriseLicenseFeaturesFacts::Listed(list)) => json!(list),
        None => Value::Null,
    };
    json!({
        "status": facts.status,
        "verification": facts.verification,
        "graceReason": facts.grace_reason,
        "expiresAt": facts.expires_at.map(iso),
        "graceEndsAt": facts.grace_ends_at.map(iso),
        "isEvaluation": facts.is_evaluation,
        "userLimit": facts.user_limit,
        "features": features,
        "instanceHealthAvailable": state
            .enterprise_features
            .feature_availability("instance-health")
            .is_ok(),
    })
}

/// The platform as Node's `process.platform` names it.
fn node_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

/// The processor's architecture as Node's `process.arch` names it.
fn node_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        "powerpc64" => "ppc64",
        other => other,
    }
}

/// A `/proc/meminfo` field, in bytes.
fn meminfo_bytes(meminfo: &str, field: &str) -> Option<u64> {
    meminfo.lines().find_map(|line| {
        let kilobytes = line.strip_prefix(field)?.strip_prefix(':')?;
        let kilobytes: u64 = kilobytes.trim().strip_suffix("kB")?.trim().parse().ok()?;
        kilobytes.checked_mul(1024)
    })
}

/// The machine's logical processors, as Node's `os.cpus().length` counts
/// them: those `/proc/cpuinfo` lists, whatever share of them a container
/// may use.
fn cpu_count() -> usize {
    std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .map(|cpuinfo| {
            cpuinfo
                .lines()
                .filter(|line| line.starts_with("processor"))
                .count()
        })
        .filter(|count| *count > 0)
        .or_else(|| std::thread::available_parallelism().ok().map(Into::into))
        .unwrap_or(1)
}

/// The 1, 5 and 15 minute load averages (`os.loadavg()`).
fn load_average() -> Value {
    let read = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let averages: Vec<Value> = read
        .split_whitespace()
        .take(3)
        .filter_map(|average| average.parse::<f64>().ok())
        .map(js_number)
        .collect();
    if averages.len() == 3 {
        Value::Array(averages)
    } else {
        json!([0, 0, 0])
    }
}

/// The process and its machine (`getRuntimeInfo`): uptime, memory, CPUs and
/// load, what is asked for when a server runs out of memory, restarts or
/// runs slow. None of it is customer data. This server runs no JavaScript
/// heap, so the heap's sizes are null. The error its code does not handle is
/// a panic, which it goes on after: Node's uncaught exception kept running.
fn runtime(state: &AdminState) -> Value {
    let faults = ou_runtime::faults::fault_counts();
    let meminfo = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    json!({
        "processUptimeSeconds": state.uptime_seconds(),
        "platform": node_platform(),
        "arch": node_arch(),
        "hostname": crate::fleet_processes::machine_hostname(),
        "cpuCount": cpu_count(),
        "systemTotalMemoryBytes": meminfo_bytes(&meminfo, "MemTotal"),
        "systemFreeMemoryBytes": meminfo_bytes(&meminfo, "MemAvailable"),
        "loadAverage": load_average(),
        "processMemory": {
            "rssBytes": crate::process_registry::resident_bytes(),
            "heapTotalBytes": null,
            "heapUsedBytes": null,
            "externalBytes": null,
        },
        "processFaults": {
            "uncaughtExceptionsKeptRunning": faults.kept_running,
            "lastUncaughtExceptionAt": faults.last_at.map(iso),
            "unhandledRejections": 0,
            "lastUnhandledRejectionAt": null,
        },
    })
}

// ---------------------------------------------------------------------------
// `adminDashboardSettings`
// ---------------------------------------------------------------------------

/// The Admin Dashboard's switches the bundle says (`SUPPORT_BUNDLE_SETTING_SWITCHES`).
pub const SUPPORT_BUNDLE_SETTING_SWITCHES: &[&str] = &[
    // Sign-in and sign-up.
    "disableSignup",
    "requireSsoForLogin",
    "disableMagicLinkLogin",
    "requireTwoFactorAuthForMasterAdmins",
    "disableUserProjectCreation",
    "suggestServerAccountsWhenInviting",
    "useSeparateSsoSessionLengths",
    "isMasterApiKeyEnabled",
    // Notifications.
    "disablePushNotifications",
    "isSMTPSecure",
    "letProjectsChooseCallVoice",
    "telegramPollForUpdates",
    "isServerAlertPushOn",
    "allowUnverifiedAdminPhoneNotifications",
    // The license.
    "enterpriseLicenseIsEvaluation",
    // OneUptime Health's notifications and ClickHouse pruning.
    "clickhouseCapacityNotificationEnabled",
    "clickhouseDataPruningEnabled",
    "redisMemoryNotificationEnabled",
    "redisConnectionNotificationEnabled",
    "redisKeyEvictionNotificationEnabled",
    "redisPersistenceFailureNotificationEnabled",
    "postgresStorageNotificationEnabled",
    "postgresConnectionNotificationEnabled",
    "postgresWraparoundNotificationEnabled",
    "postgresReplicationSlotNotificationEnabled",
    // Feedback.
    "disableProductFeedback",
    "keepDocsFeedback",
];

/// The Admin Dashboard's kinds the bundle says, each with every value it
/// may be said as (`SUPPORT_BUNDLE_SETTING_KINDS`).
pub const SUPPORT_BUNDLE_SETTING_KINDS: &[(&str, &[&str])] = &[
    (
        "emailServerType",
        &[
            "Sendgrid",
            "Custom SMTP",
            "Amazon SES",
            "Mailgun",
            "Postmark",
            "Resend",
        ],
    ),
    (
        "smtpTransportType",
        &[
            "SMTP",
            "Microsoft Graph",
            "Amazon SES",
            "SendGrid",
            "Mailgun",
            "Postmark",
            "Resend",
        ],
    ),
    ("smtpAuthType", &["Username and Password", "OAuth", "None"]),
    (
        "smtpOAuthProviderType",
        &["Client Credentials", "JWT Bearer"],
    ),
    (
        "amazonSesAuthenticationType",
        &["Access Key", "Server IAM Role"],
    ),
    ("mailgunRegion", &["US", "EU"]),
    ("callAndSmsProvider", &["Twilio", "Gateway"]),
    (
        "twilioUsedFor",
        &["Calls and SMS", "SMS only", "Calls only"],
    ),
];

/// The Admin Dashboard's numbers the bundle says (`SUPPORT_BUNDLE_SETTING_NUMBERS`).
pub const SUPPORT_BUNDLE_SETTING_NUMBERS: &[&str] = &[
    // Sessions, in minutes.
    "sessionLengthInMinutes",
    "sessionIdleTimeoutInMinutes",
    "ssoSessionLengthInMinutes",
    "ssoSessionIdleTimeoutInMinutes",
    // The license.
    "enterpriseLicenseUserLimit",
    "enterpriseLicenseCurrentUserCount",
    "enterpriseLicenseExpiryReminderDays",
    // How long data is kept, in days.
    "monitorLogRetentionInDays",
    "monitorMetricRetentionInDays",
    "telemetryUsageRetentionInDays",
    "maxIncidentRetentionInDays",
    "maxAlertRetentionInDays",
    "defaultIncidentRetentionInDays",
    "defaultAlertRetentionInDays",
    "maxTelemetryRetentionInDays",
    "defaultTelemetryRetentionInDays",
    "notificationLogRetentionInDays",
    "runLogRetentionInDays",
    "aiHistoryRetentionInDays",
    "fullCheckRetentionInDays",
    "monitorStatusHistoryRetentionInDays",
    // OneUptime Health's thresholds and limits.
    "clickhouseCapacityNotificationThresholdPercent",
    "clickhouseDataPruningThresholdPercent",
    "clickhouseDataPruningTargetPercent",
    "redisMemoryNotificationThresholdPercent",
    "redisConnectionNotificationThresholdPercent",
    "postgresStorageLimitInGb",
    "postgresStorageNotificationThresholdPercent",
    "postgresConnectionNotificationThresholdPercent",
    "postgresWraparoundNotificationThresholdPercent",
    "postgresRetainedWalLimitInGb",
    // Telemetry ingestion budgets and rate limits.
    "totalDailyIngestionBudgetInGB",
    "totalIngestionRateLimitInMBPerSecond",
    "logsDailyIngestionBudgetInGB",
    "tracesDailyIngestionBudgetInGB",
    "metricsDailyIngestionBudgetInGB",
    "profilesDailyIngestionBudgetInGB",
    "securityEventsDailyIngestionBudgetInGB",
    "logsIngestionRateLimitInMBPerSecond",
    "tracesIngestionRateLimitInMBPerSecond",
    "metricsIngestionRateLimitInMBPerSecond",
    "profilesIngestionRateLimitInMBPerSecond",
    "securityEventsIngestionRateLimitInMBPerSecond",
    "telemetryIngestionBudgetWarningPercent",
];

/// A kind's value that is none of its kind's (`UNRECOGNIZED_SETTING_KIND`).
pub const UNRECOGNIZED_SETTING_KIND: &str = "unrecognized";

/// A number, or a decimal column's text holding one (`readNumber`).
fn read_number(value: Option<&Value>) -> Value {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => {
            let text = text.trim();
            let digits = text.strip_prefix('-').unwrap_or(text);
            let (whole, fraction) = digits.split_once('.').unwrap_or((digits, "0"));
            let is_number = !whole.is_empty()
                && !fraction.is_empty()
                && whole.bytes().all(|byte| byte.is_ascii_digit())
                && fraction.bytes().all(|byte| byte.is_ascii_digit());
            is_number.then(|| text.parse::<f64>().ok()).flatten()
        }
        _ => None,
    };
    number
        .filter(|number| number.is_finite())
        .map_or(Value::Null, js_number)
}

/// The settings as the bundle says them, from the `GlobalConfig` row's
/// columns (`summarizeSupportBundleSettings`): a switch only as true or
/// false, a number only as a number, a kind only as one of its kind's
/// values - anything else "unrecognized" - so no text a setting holds is
/// ever copied; null for one not set, or without the row.
pub fn summarize_admin_dashboard_settings(row: Option<&Map<String, Value>>) -> Value {
    let read = |name: &str| row.and_then(|row| row.get(name));
    let switches: Map<String, Value> = SUPPORT_BUNDLE_SETTING_SWITCHES
        .iter()
        .map(|name| {
            let value = match read(name) {
                Some(Value::Bool(flag)) => Value::Bool(*flag),
                _ => Value::Null,
            };
            ((*name).to_string(), value)
        })
        .collect();
    let kinds: Map<String, Value> = SUPPORT_BUNDLE_SETTING_KINDS
        .iter()
        .map(|(name, values)| {
            let value = match read(name) {
                None | Some(Value::Null) => Value::Null,
                Some(Value::String(text)) if text.is_empty() => Value::Null,
                Some(Value::String(text)) if values.contains(&text.as_str()) => json!(text),
                Some(_) => json!(UNRECOGNIZED_SETTING_KIND),
            };
            ((*name).to_string(), value)
        })
        .collect();
    let numbers: Map<String, Value> = SUPPORT_BUNDLE_SETTING_NUMBERS
        .iter()
        .map(|name| ((*name).to_string(), read_number(read(name))))
        .collect();
    json!({ "switches": switches, "kinds": kinds, "numbers": numbers })
}

/// The Admin Dashboard's settings (`getSupportBundleSettings` of
/// `SupportBundleSettings.ts`): only the columns it says are read, so no
/// secret is even decrypted.
async fn admin_dashboard_settings(pool: &PgPool) -> Result<Value, sqlx::Error> {
    let columns: Vec<String> = SUPPORT_BUNDLE_SETTING_SWITCHES
        .iter()
        .chain(SUPPORT_BUNDLE_SETTING_KINDS.iter().map(|(name, _)| name))
        .chain(SUPPORT_BUNDLE_SETTING_NUMBERS.iter())
        .map(|name| format!("\"{name}\""))
        .collect();
    let sql = format!(
        r#"SELECT to_jsonb("settings") FROM (
             SELECT {} FROM "GlobalConfig"
             WHERE "_id" = '00000000-0000-0000-0000-000000000000' AND "deletedAt" IS NULL
           ) AS "settings""#,
        columns.join(", ")
    );
    let row: Option<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .fetch_optional(pool)
        .await?;
    Ok(summarize_admin_dashboard_settings(
        row.as_ref().and_then(Value::as_object),
    ))
}

// ---------------------------------------------------------------------------
// `history`
// ---------------------------------------------------------------------------

/// The month `history` holds, the same as `receivingHistory`'s and
/// `doctorHistory`'s (`SUPPORT_BUNDLE_HISTORY_DAYS`).
pub const SUPPORT_BUNDLE_HISTORY_DAYS: i64 = 30;
/// The most entries of the instance health log `history` holds, the newest
/// (`SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES`).
pub const SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES: usize = 500;
/// Where the month's other records are (`HISTORY_ELSEWHERE_NOTE`).
pub const HISTORY_ELSEWHERE_NOTE: &str = "When OneUptime was not receiving and the telemetry it lost are under `receivingHistory`; when each Health finding was open, and what changed on the server, under `doctorHistory`.";

/// The days `receivingHistory` holds (`RECEIVING_HISTORY_BUNDLE_DAYS`).
const RECEIVING_HISTORY_BUNDLE_DAYS: i64 = 30;

/// The most bytes a redacted value takes before it is left out (`MAX_JOB_VALUE_BYTES`).
const MAX_VALUE_BYTES: usize = 32_768;

/// A value redacted as a failed job's body is, and capped at its size
/// (`redactValueForSupportBundle`).
fn redacted_value(value: &Value, label: &str) -> Value {
    let redacted = ou_log_redaction::redact_log_value(value);
    let length = serde_json::to_string(&redacted)
        .map(|text| text.encode_utf16().count())
        .unwrap_or(0);
    if length > MAX_VALUE_BYTES {
        return json!({
            "_truncated": true,
            "_note": format!(
                "{label} omitted — exceeds {} KB after redaction",
                MAX_VALUE_BYTES / 1024
            ),
            "_approxSizeBytes": length,
        });
    }
    redacted
}

/// The instance health log of the month since `since` (OneUptime Health >
/// Instance Logs), the newest first, each message scrubbed as every log line
/// the bundle carries is (`readInstanceHealthLog`).
async fn read_instance_health_log(
    pool: &PgPool,
    since: DateTime<Utc>,
) -> Result<Value, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "createdAt", "eventType", "status", "message", "completedAt", "nextCheckAt",
                  "capacityBeforePercent"::float8 AS "capacityBeforePercent",
                  "capacityAfterPercent"::float8 AS "capacityAfterPercent",
                  "thresholdPercent", "targetPercent", "estimatedFreedBytes", "metadata"
           FROM "InstanceHealthLog"
           WHERE "deletedAt" IS NULL AND "createdAt" >= $1
           ORDER BY "createdAt" DESC
           LIMIT $2"#,
    )
    .bind(since)
    // One more than is listed: whether the list was cut short.
    .bind(i64::try_from(SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES + 1).unwrap_or(i64::MAX))
    .fetch_all(pool)
    .await?;
    let is_truncated = rows.len() > SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES;
    let mut entries = Vec::with_capacity(rows.len().min(SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES));
    for row in rows.iter().take(SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES) {
        let text = |column: &str| -> Result<Option<String>, sqlx::Error> {
            Ok(row
                .try_get::<Option<String>, _>(column)?
                .filter(|text| !text.is_empty()))
        };
        let time = |column: &str| -> Result<Option<String>, sqlx::Error> {
            Ok(row.try_get::<Option<DateTime<Utc>>, _>(column)?.map(iso))
        };
        let decimal = |column: &str| -> Result<Value, sqlx::Error> {
            Ok(row
                .try_get::<Option<f64>, _>(column)?
                .map_or(Value::Null, js_number))
        };
        let metadata: Option<Value> = row.try_get("metadata")?;
        entries.push(json!({
            "createdAt": time("createdAt")?,
            "eventType": text("eventType")?,
            "status": text("status")?,
            "message": scrubbed(&text("message")?.unwrap_or_default()),
            "completedAt": time("completedAt")?,
            "nextCheckAt": time("nextCheckAt")?,
            "capacityBeforePercent": decimal("capacityBeforePercent")?,
            "capacityAfterPercent": decimal("capacityAfterPercent")?,
            "thresholdPercent": row.try_get::<Option<i32>, _>("thresholdPercent")?,
            "targetPercent": row.try_get::<Option<i32>, _>("targetPercent")?,
            "estimatedFreedBytes": row.try_get::<Option<i64>, _>("estimatedFreedBytes")?,
            "metadata": metadata
                .filter(|metadata| !metadata.is_null())
                .map_or(Value::Null, |metadata| redacted_value(&metadata, "Metadata")),
        }));
    }
    Ok(json!({
        "entries": entries,
        "isTruncated": is_truncated,
        "error": null,
    }))
}

/// The last 30 days of the instance health log (`getSupportBundleHistory`),
/// naming where the month's other records are; when the log cannot be read,
/// why.
async fn history(pool: Option<&PgPool>, now: DateTime<Utc>) -> Value {
    let since = now - Duration::days(SUPPORT_BUNDLE_HISTORY_DAYS);
    let instance_health_log = match pool {
        None => json!({
            "entries": [],
            "isTruncated": false,
            "error": "Postgres is not connected.",
        }),
        Some(pool) => match read_instance_health_log(pool, since).await {
            Ok(log) => log,
            Err(err) => {
                tracing::error!(
                    "AdminHealth: could not read the instance health log for the support bundle: {err}"
                );
                json!({
                    "entries": [],
                    "isTruncated": false,
                    "error": scrubbed(&format!("The instance health log could not be read: {err}")),
                })
            }
        },
    };
    json!({
        "windowDays": SUPPORT_BUNDLE_HISTORY_DAYS,
        "since": iso(since),
        "maxEntries": SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES,
        "note": HISTORY_ELSEWHERE_NOTE,
        "instanceHealthLog": instance_health_log,
    })
}

// ---------------------------------------------------------------------------
// `visitorAddresses`
// ---------------------------------------------------------------------------

/// The private addresses several people signed in from in the last 30 days
/// (`getSharedVisitorAddresses`), as `GET /api/admin/health/visitor-addresses`
/// and the bundle answer them: not checked without PostgreSQL; an error when
/// the sessions cannot be read.
pub(crate) async fn visitor_addresses(
    state: &AdminState,
    now: DateTime<Utc>,
) -> Result<Value, String> {
    use crate::shared_visitor_addresses::{
        read_all_shared_visitor_addresses, LIST_LIMIT, MINIMUM_PEOPLE, WINDOW_DAYS,
    };
    let (checked, addresses) = match state.postgres_pool() {
        Some(pool) => (true, read_all_shared_visitor_addresses(pool, now).await?),
        None => (false, Vec::new()),
    };
    let listed: Vec<Value> = addresses
        .iter()
        .take(LIST_LIMIT)
        .map(|shared| {
            json!({
                "address": shared.address,
                "people": shared.people,
                "lastSeenAt": shared.last_seen_at.map(iso),
            })
        })
        .collect();
    Ok(json!({
        "checked": checked,
        "windowDays": WINDOW_DAYS,
        "minimumPeople": MINIMUM_PEOPLE,
        "trustedProxyHops": state.health_settings().trusted_proxy_hops,
        "addressCount": addresses.len(),
        "addresses": listed,
    }))
}

// ---------------------------------------------------------------------------
// The bundle
// ---------------------------------------------------------------------------

/// A section that is read, boxed where it is made: the reads' state lives
/// on the heap, so reading every section at once takes little stack.
type Section<'a> = BoxFuture<'a, Value>;

/// A section's answer, or null when it could not be read, said in the log
/// (`readOr`).
fn read_or_null<T: serde::Serialize, E: std::fmt::Display>(
    read: Result<T, E>,
    what: &str,
) -> Value {
    match read {
        Ok(answer) => serde_json::to_value(answer).unwrap_or(Value::Null),
        Err(err) => {
            tracing::error!("AdminHealth: could not read {what} for the support bundle: {err}");
            Value::Null
        }
    }
}

fn doctor_section(state: &AdminState) -> Section<'_> {
    Box::pin(async move {
        serde_json::to_value(crate::admin_health::build_admin_health_summary(state).await)
            .unwrap_or(Value::Null)
    })
}

fn capacity_section(state: &AdminState) -> Section<'_> {
    Box::pin(async move {
        serde_json::to_value(crate::instance_capacity_read::read_capacity_answer(state).await)
            .unwrap_or(Value::Null)
    })
}

/// The last 30 days, counted in UTC; whoever saved settings named by their
/// id alone: the bundle leaves the server.
fn doctor_history_section(state: &AdminState) -> Section<'_> {
    Box::pin(async move {
        let history = crate::admin_health_routes::read_findings_history(
            state,
            crate::health_history::DEFAULT_DAYS,
            crate::health_history::history_timezone(None),
            false,
        )
        .await;
        read_or_null(history, "the history of what needed attention")
    })
}

fn network_and_domains_section(
    state: &AdminState,
    network: Option<crate::network_check::NetworkCheckResult>,
) -> Section<'_> {
    Box::pin(async move {
        serde_json::to_value(
            crate::admin_health_routes::read_network_page(state, network, None).await,
        )
        .unwrap_or(Value::Null)
    })
}

fn notification_delivery_section(state: &AdminState) -> Section<'_> {
    Box::pin(crate::admin_health_routes::collect_delivery_bundle(state))
}

fn visitor_addresses_section(state: &AdminState, now: DateTime<Utc>) -> Section<'_> {
    Box::pin(
        async move { read_or_null(visitor_addresses(state, now).await, "the visitor addresses") },
    )
}

fn migrations_section(state: &AdminState) -> Section<'_> {
    Box::pin(crate::admin_health_routes::collect_migrations(state))
}

fn running_processes_section(state: &AdminState) -> Section<'_> {
    Box::pin(crate::admin_health_routes::collect_running_processes(state))
}

/// Without the settings' fingerprints, which never leave the server.
fn processes_section(state: &AdminState) -> Section<'_> {
    Box::pin(crate::admin_health_routes::collect_processes(state))
}

fn versions_section(state: &AdminState) -> Section<'_> {
    Box::pin(crate::admin_health_routes::collect_versions(state))
}

fn receiving_history_section(state: &AdminState) -> Section<'_> {
    Box::pin(crate::admin_health_routes::collect_receiving(
        state,
        RECEIVING_HISTORY_BUNDLE_DAYS,
    ))
}

fn postgres_read_replica_section(state: &AdminState) -> Section<'_> {
    Box::pin(crate::read_replica::read_replica_diagnostics(
        state.read_replica(),
    ))
}

fn admin_dashboard_settings_section(state: &AdminState) -> Section<'_> {
    Box::pin(async move {
        match state.postgres_pool() {
            Some(pool) => read_or_null(
                admin_dashboard_settings(pool).await,
                "the Admin Dashboard's settings",
            ),
            None => Value::Null,
        }
    })
}

fn history_section(state: &AdminState, now: DateTime<Utc>) -> Section<'_> {
    Box::pin(history(state.postgres_pool(), now))
}

fn instance_section(state: &AdminState) -> Section<'_> {
    Box::pin(instance(state))
}

fn twilio_callbacks_section(state: &AdminState, now: DateTime<Utc>) -> Section<'_> {
    Box::pin(twilio_callbacks(state, now))
}

fn probe_work_refusals_section(state: &AdminState, now: DateTime<Utc>) -> Section<'_> {
    Box::pin(probe_work_refusals(state, now))
}

fn postgres_schema_section(state: &AdminState) -> Section<'_> {
    Box::pin(support_bundle_probes::postgres_schema(
        state.postgres_pool(),
    ))
}

fn clickhouse_schema_section(state: &AdminState) -> Section<'_> {
    let default_db = state
        .config_snapshot()
        .bundle
        .config
        .get("CLICKHOUSE_DATABASE")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("oneuptime");
    Box::pin(support_bundle_probes::clickhouse_schema(
        state.clickhouse_client().map(std::sync::Arc::as_ref),
        default_db,
    ))
}

fn components_section(state: &AdminState, now: DateTime<Utc>) -> Section<'_> {
    Box::pin(support_bundle_probes::components(state, now))
}

fn queue_diagnostics_section(state: &AdminState) -> Section<'_> {
    Box::pin(support_bundle_probes::queue_diagnostics(
        state.postgres_pool(),
    ))
}

fn logs_section(state: &AdminState, now: DateTime<Utc>) -> Section<'_> {
    Box::pin(support_bundle_probes::diagnostic_logs(state, now))
}

fn postgres_diagnostics_section(state: &AdminState) -> Section<'_> {
    Box::pin(support_bundle_probes::postgres_diagnostics(
        state.postgres_pool(),
    ))
}

fn postgres_cluster_health_section(state: &AdminState) -> Section<'_> {
    Box::pin(support_bundle_probes::postgres_cluster_health(
        state.postgres_pool(),
    ))
}

fn postgres_session_diagnostics_section(state: &AdminState, now: DateTime<Utc>) -> Section<'_> {
    Box::pin(support_bundle_probes::postgres_session_diagnostics(
        state, now,
    ))
}

fn clickhouse_diagnostics_section(state: &AdminState) -> Section<'_> {
    Box::pin(support_bundle_probes::clickhouse_diagnostics(
        state.clickhouse_client().map(std::sync::Arc::as_ref),
        &state.health_settings().clickhouse_cluster,
    ))
}

fn clickhouse_telemetry_ingestion_section(state: &AdminState) -> Section<'_> {
    Box::pin(support_bundle_probes::clickhouse_telemetry_ingestion(
        state.clickhouse_client().map(std::sync::Arc::as_ref),
        &state.health_settings().clickhouse_cluster,
    ))
}

fn probe_fleet_diagnostics_section(state: &AdminState, now: DateTime<Utc>) -> Section<'_> {
    Box::pin(support_bundle_probes::probe_fleet_diagnostics(state, now))
}

fn global_probes_behind_section(state: &AdminState, now: DateTime<Utc>) -> Section<'_> {
    Box::pin(support_bundle_probes::global_probes_behind_section(
        state, now,
    ))
}

fn tls_certificates_section(state: &AdminState, now: DateTime<Utc>) -> Section<'_> {
    Box::pin(support_bundle_probes::tls_certificates_summary(state, now))
}

/// The bundle (`answerSupportBundle`): every section Node's held, each read
/// at once and on its own; the network check and the address check are not
/// run, only what they last found is read.
pub async fn build(state: &AdminState) -> Value {
    let now = Utc::now();
    let network = state.network_check_store().read(now).await;
    let read: Vec<(&str, Section<'_>)> = vec![
        ("doctor", doctor_section(state)),
        ("capacity", capacity_section(state)),
        ("doctorHistory", doctor_history_section(state)),
        (
            "networkAndDomains",
            network_and_domains_section(state, network.clone()),
        ),
        ("notificationDelivery", notification_delivery_section(state)),
        ("visitorAddresses", visitor_addresses_section(state, now)),
        ("migrations", migrations_section(state)),
        ("runningProcesses", running_processes_section(state)),
        ("processes", processes_section(state)),
        ("versions", versions_section(state)),
        ("receivingHistory", receiving_history_section(state)),
        ("postgresReadReplica", postgres_read_replica_section(state)),
        (
            "adminDashboardSettings",
            admin_dashboard_settings_section(state),
        ),
        ("history", history_section(state, now)),
        ("instance", instance_section(state)),
        ("twilioCallbacks", twilio_callbacks_section(state, now)),
        ("probeWorkRefusals", probe_work_refusals_section(state, now)),
        ("postgres", postgres_schema_section(state)),
        ("clickhouse", clickhouse_schema_section(state)),
        ("components", components_section(state, now)),
        ("queueDiagnostics", queue_diagnostics_section(state)),
        ("logs", logs_section(state, now)),
        ("postgresDiagnostics", postgres_diagnostics_section(state)),
        (
            "postgresClusterHealth",
            postgres_cluster_health_section(state),
        ),
        (
            "postgresSessionDiagnostics",
            postgres_session_diagnostics_section(state, now),
        ),
        (
            "clickhouseDiagnostics",
            clickhouse_diagnostics_section(state),
        ),
        (
            "clickhouseTelemetryIngestion",
            clickhouse_telemetry_ingestion_section(state),
        ),
        (
            "probeFleetDiagnostics",
            probe_fleet_diagnostics_section(state, now),
        ),
        (
            "globalProbesBehind",
            global_probes_behind_section(state, now),
        ),
        ("tlsCertificates", tls_certificates_section(state, now)),
    ];
    let (names, sections): (Vec<&str>, Vec<Section<'_>>) = read.into_iter().unzip();
    let answers = futures::future::join_all(sections).await;

    let settings = &state.config_snapshot().bundle;
    let mut bundle = Map::new();
    bundle.insert("generatedAt".to_string(), json!(iso(now)));
    bundle.insert("runtime".to_string(), runtime(state));
    bundle.insert("config".to_string(), Value::Object(settings.config.clone()));
    bundle.insert(
        "configWarnings".to_string(),
        Value::Array(settings.config_warnings()),
    );
    bundle.insert(
        "settings".to_string(),
        Value::Array(settings.settings.clone()),
    );
    bundle.insert(
        "network".to_string(),
        serde_json::to_value(network).unwrap_or(Value::Null),
    );
    bundle.insert("outboundProxy".to_string(), settings.outbound_proxy.clone());
    bundle.insert(
        "trustedCaCertificates".to_string(),
        trusted_ca_certificates(state, now),
    );
    for (name, answer) in names.into_iter().zip(answers) {
        bundle.insert(name.to_string(), answer);
    }
    for section in NOT_COLLECTED_SECTIONS {
        bundle.insert((*section).to_string(), not_collected_yet());
    }
    Value::Object(bundle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret_patterns() -> Result<Value, Box<dyn std::error::Error>> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../packages/Common/Utils/SecretPatterns.json");
        Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
    }

    /// The names every support bundle hides are those `SecretPatterns.json` says.
    #[test]
    fn the_secret_setting_names_are_those_every_support_bundle_hides(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let patterns = secret_patterns()?;
        assert_eq!(
            patterns["secretSettingNames"]["pattern"],
            SECRET_SETTING_NAME_ALTERNATIVES.join("|")
        );
        assert_eq!(patterns["secretSettingNames"]["flags"], "i");
        assert_eq!(
            patterns["secretSettingNames"]["exceptions"],
            json!(SECRET_SETTING_NAME_EXCEPTIONS)
        );
        Ok(())
    }

    #[test]
    fn a_name_that_looks_like_a_credentials_is_secret_whatever_its_case() {
        for name in [
            "DATABASE_PASSWORD",
            "oneuptime_secret",
            "SLACK_WEBHOOK_URL",
            "VALKEY_TLS_CA",
            "CLICKHOUSE_TLS_CERT",
            "OTEL_EXPORTER_OTLP_HEADERS",
            "SELF_HEARTBEAT_URL",
            "AZURE_CONNECTION_STRING",
            "GOOGLE_PRIVATE_KEY",
        ] {
            assert!(is_secret_setting_name(name), "{name}");
        }
        for name in [
            "DATABASE_HOST",
            "VALKEY_CACHE_TTL",
            "ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW",
            "DISABLE_MCP_OAUTH",
            "DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS",
        ] {
            assert!(!is_secret_setting_name(name), "{name}");
        }
    }

    /// No allow-listed name is one the bundle would hide anyway.
    #[test]
    fn the_allow_list_names_no_credential() {
        for name in SUPPORT_CONFIG_ALLOW_LIST {
            assert!(!is_secret_setting_name(name), "{name}");
        }
    }

    #[test]
    fn config_holds_the_allow_listed_settings_that_are_set_and_nothing_else() {
        let settings = BundleSettings::from_env(&EnvSource::from_pairs([
            ("DATABASE_HOST", "postgres"),
            ("DATABASE_PASSWORD", "hunter2"),
            ("LOG_LEVEL", ""),
            ("ONEUPTIME_SECRET", "cluster-key"),
        ]));
        assert_eq!(
            Value::Object(settings.config),
            json!({ "DATABASE_HOST": "postgres", "LOG_LEVEL": "" })
        );
    }

    /// A secret is said only as set, a placeholder or unset; every other
    /// setting with its value and where it comes from, and a value
    /// OneUptime cannot read with why and the warning it logs.
    #[test]
    fn settings_say_a_secret_only_as_set_and_an_invalid_value_with_why(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let settings = BundleSettings::from_env(&EnvSource::from_pairs([
            ("ONEUPTIME_SECRET", "a-cluster-key-of-our-own"),
            ("DATABASE_PASSWORD", "hunter2"),
            ("DATABASE_PORT", "54xx"),
            ("LOG_LEVEL", "debug"),
        ]));
        let entry = |name: &str| {
            settings
                .settings
                .iter()
                .find(|entry| entry["name"] == name)
                .cloned()
                .unwrap_or(Value::Null)
        };
        assert_eq!(
            entry("ONEUPTIME_SECRET"),
            json!({ "name": "ONEUPTIME_SECRET", "secret": "set", "source": "environment" })
        );
        assert_eq!(entry("LOG_LEVEL")["source"], "environment");
        assert_eq!(entry("DATABASE_PORT")["source"], "default");
        assert!(entry("DATABASE_PORT")["invalid"].is_string());
        let serialized = serde_json::to_string(&settings.settings)?;
        assert!(!serialized.contains("hunter2"));
        assert!(!serialized.contains("a-cluster-key-of-our-own"));

        let warning = settings
            .config_warnings
            .iter()
            .find(|warning| warning["envVar"] == "DATABASE_PORT")
            .cloned()
            .unwrap_or(Value::Null);
        assert_eq!(warning["rawValue"], "54xx");
        assert_eq!(warning["fallbackValue"], 5432);
        assert_eq!(warning["reason"], entry("DATABASE_PORT")["invalid"]);
        assert_eq!(
            warning["message"],
            format!(
                "Invalid environment variable DATABASE_PORT=\"54xx\" ({}). Falling back to default 5432.",
                warning["reason"].as_str().unwrap_or_default()
            )
        );
        Ok(())
    }

    #[test]
    fn a_secrets_invalid_value_is_never_said() {
        let warning = config_warning("SMTP_PASSWORD_X", "hunter2", "SMTP_PASSWORD_X", "why");
        assert_eq!(warning["rawValue"], "***REDACTED***");
        assert_eq!(
            warning["message"],
            "SMTP_PASSWORD_X has an invalid value; using default."
        );
    }

    #[test]
    fn the_admin_dashboards_settings_are_switches_kinds_and_numbers_only() {
        let row = json!({
            "disableSignup": true,
            "isSMTPSecure": "yes",
            "emailServerType": "Custom SMTP",
            "smtpAuthType": "smtp.example.com:hunter2",
            "mailgunRegion": "",
            "sessionLengthInMinutes": 43200,
            "postgresStorageLimitInGb": "12.50",
            "maxAlertRetentionInDays": "thirty",
        });
        let summary = summarize_admin_dashboard_settings(row.as_object());
        assert_eq!(summary["switches"]["disableSignup"], true);
        assert_eq!(summary["switches"]["isSMTPSecure"], Value::Null);
        assert_eq!(summary["switches"]["requireSsoForLogin"], Value::Null);
        assert_eq!(summary["kinds"]["emailServerType"], "Custom SMTP");
        assert_eq!(summary["kinds"]["smtpAuthType"], UNRECOGNIZED_SETTING_KIND);
        assert_eq!(summary["kinds"]["mailgunRegion"], Value::Null);
        assert_eq!(summary["numbers"]["sessionLengthInMinutes"], 43200);
        assert_eq!(summary["numbers"]["postgresStorageLimitInGb"], 12.5);
        assert_eq!(summary["numbers"]["maxAlertRetentionInDays"], Value::Null);
        assert_eq!(
            summary["switches"].as_object().map(Map::len),
            Some(SUPPORT_BUNDLE_SETTING_SWITCHES.len())
        );
        assert_eq!(
            summarize_admin_dashboard_settings(None)["numbers"]["sessionLengthInMinutes"],
            Value::Null
        );
    }

    /// The proxy each scheme goes through as host:port, never its user name
    /// or password, and what goes directly whatever NO_PROXY says:
    /// OneUptime's own services and, with the proxy on another machine, this
    /// one (`OutboundProxySummary.read`).
    #[test]
    fn the_outbound_proxy_is_said_without_its_credentials() {
        let summary = outbound_proxy(&EnvSource::from_pairs([
            (
                "https_proxy",
                " http://someone:proxy-password@Proxy.Corp:3128 ",
            ),
            ("NO_PROXY", "localhost, .corp internal.example"),
            ("DATABASE_HOST", "postgres.oneuptime.svc.cluster.example"),
            ("VALKEY_HOST", "Valkey:6379"),
            ("CLICKHOUSE_HOST", "[fd00::5]:8123"),
            ("TELEMETRY_WRITER_URL", "http://telemetry:3403/ingest"),
        ]));
        assert_eq!(
            summary,
            json!({
                "isSet": true,
                "schemes": [
                    {
                        "scheme": "https",
                        "setIn": "https_proxy",
                        "proxy": "proxy.corp:3128",
                        "hasCredentials": true,
                        "problem": null,
                    },
                    {
                        "scheme": "http",
                        "setIn": null,
                        "proxy": null,
                        "hasCredentials": false,
                        "problem": null,
                    },
                ],
                "noProxy": ["localhost", ".corp", "internal.example"],
                "directWhateverNoProxySays": [
                    "postgres.oneuptime.svc.cluster.example",
                    "fd00::5",
                    "valkey",
                    "telemetry",
                    "*.svc",
                    "*.svc.cluster.local",
                    "*.svc.cluster.example",
                    "localhost",
                    "*.localhost",
                    "127.0.0.0/8",
                    "::1",
                ],
            })
        );
        assert!(!summary.to_string().contains("proxy-password"));
    }

    #[test]
    fn a_proxy_on_this_machine_or_of_another_kind_is_said_so() {
        let summary = outbound_proxy(&EnvSource::from_pairs([(
            "ALL_PROXY",
            "socks5://127.0.0.1:1080",
        )]));
        assert_eq!(summary["schemes"][0]["setIn"], "ALL_PROXY");
        assert_eq!(summary["schemes"][0]["proxy"], "127.0.0.1:1080");
        assert_eq!(
            summary["schemes"][0]["problem"],
            "It is not an http or https proxy."
        );
        // The proxy is this machine: what is this machine's goes through it.
        assert_eq!(
            summary["directWhateverNoProxySays"],
            json!(["*.svc", "*.svc.cluster.local"])
        );

        let summary = outbound_proxy(&EnvSource::from_pairs([("HTTP_PROXY", "http://")]));
        assert_eq!(summary["schemes"][1]["problem"], "It is not a URL.");
        assert_eq!(summary["schemes"][1]["proxy"], Value::Null);

        let summary = outbound_proxy(&EnvSource::from_pairs([("no_proxy", "*")]));
        assert_eq!(
            summary,
            json!({
                "isSet": false,
                "schemes": [
                    { "scheme": "https", "setIn": null, "proxy": null, "hasCredentials": false, "problem": null },
                    { "scheme": "http", "setIn": null, "proxy": null, "hasCredentials": false, "problem": null },
                ],
                "noProxy": ["*"],
                "directWhateverNoProxySays": [],
            })
        );
    }

    #[test]
    fn this_machine_is_its_names_and_addresses() {
        for host in [
            "localhost",
            "app.localhost",
            "127.0.0.1",
            "127.8.0.1",
            "0.0.0.0",
            "::1",
            "[::1]",
            "::",
            "::ffff:127.0.0.1",
        ] {
            assert!(is_this_machine(host), "{host}");
        }
        for host in ["proxy.corp", "10.0.0.1", "::2", "fd00::1"] {
            assert!(!is_this_machine(host), "{host}");
        }
    }

    #[test]
    fn meminfo_is_read_in_bytes() {
        let meminfo =
            "MemTotal:       16303856 kB\nMemFree:         1234 kB\nMemAvailable:    8000000 kB\n";
        assert_eq!(meminfo_bytes(meminfo, "MemTotal"), Some(16_303_856 * 1024));
        assert_eq!(
            meminfo_bytes(meminfo, "MemAvailable"),
            Some(8_000_000 * 1024)
        );
        assert_eq!(meminfo_bytes(meminfo, "Mem"), None);
    }

    #[test]
    fn a_value_too_large_after_redaction_is_left_out_saying_so() {
        let large = json!({ "lines": "x".repeat(MAX_VALUE_BYTES + 1) });
        let capped = redacted_value(&large, "Metadata");
        assert_eq!(capped["_truncated"], true);
        assert_eq!(
            capped["_note"],
            "Metadata omitted — exceeds 32 KB after redaction"
        );
        let small = json!({ "percent": 91, "password": "hunter2" });
        assert!(!redacted_value(&small, "Metadata")
            .to_string()
            .contains("hunter2"));
    }
}
