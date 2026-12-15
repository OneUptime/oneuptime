//! `GET /api/admin/configuration` (#12880, `App/API/AdminConfiguration.ts` &
//! `Common/Server/Config/ConfigurationPage.ts`):
//! redacted server configuration inspection behind master-admin authentication.
//!
//! CRITICAL SECURITY INVARIANT: No secret setting value (passwords, encryption keys,
//! cluster keys, JWT secrets, API tokens, or URL credentials) is EVER included in
//! the response — secret settings report only `secretState: "set" | "placeholder" | "unset"`
//! with `value: null`.

use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use ou_config::EnvSource;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::AdminState;

/// Known placeholder values shipped in `config.example.env` (never treated as safe secrets).
const KNOWN_SECRET_PLACEHOLDERS: &[&str] = &[
    "please-change-this",
    "change-me",
    "changeme",
    "password",
    "secret",
    "oneuptime",
    "your-secret-here",
    "replace-me",
];

/// Substrings in an environment variable name indicating it holds a secret.
const SECRET_NAME_MARKERS: &[&str] = &[
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "TOKEN",
    "PRIVATE_KEY",
    "API_KEY",
    "APIKEY",
    "CREDENTIAL",
    "CLIENT_KEY",
    "SIGNING_KEY",
    "MASTER_KEY",
    "ACCESS_KEY",
    "AUTH_KEY",
    "HEARTBEAT_URL",
];

/// State of a secret configuration setting (never exposing its actual value).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SecretSettingState {
    /// Configured with a non-placeholder secret value.
    Set,
    /// Set to a known insecure example placeholder.
    Placeholder,
    /// Not configured or empty.
    Unset,
}

/// Source of a configuration row's effective value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConfigurationSource {
    /// Read from the process environment.
    Environment,
    /// Using the built-in default.
    Default,
}

/// One redacted configuration row returned by `GET /api/admin/configuration`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigurationRow {
    /// Environment variable / setting name.
    pub name: String,
    /// Logical group (`"Core"`, `"Database"`, `"Cache"`, `"ClickHouse"`, `"Security"`, `"Workers"`, `"Telemetry"`).
    pub group: String,
    /// Effective value (`None` for every secret setting or unset value).
    pub value: Option<String>,
    /// Where the value came from.
    pub source: ConfigurationSource,
    /// `true` when this setting holds a secret and its value is redacted.
    pub is_secret: bool,
    /// For secret settings: `"set"`, `"placeholder"`, or `"unset"`; `None` for non-secrets.
    pub secret_state: Option<SecretSettingState>,
    /// Optional warning (e.g. insecure secret placeholder).
    pub warning: Option<String>,
}

/// Response returned by `GET /api/admin/configuration`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigurationAnswer {
    /// Installation kind (`"kubernetes"`, `"docker-compose"`, or `"self-hosted"`).
    pub install_kind: String,
    /// Configured installation `HOST`.
    pub host: String,
    /// Ordered redacted configuration rows.
    pub rows: Vec<ConfigurationRow>,
}

struct SettingSpec {
    name: &'static str,
    group: &'static str,
    default: Option<&'static str>,
    is_secret: bool,
}

const KNOWN_SETTINGS: &[SettingSpec] = &[
    SettingSpec {
        name: "HOST",
        group: "Core",
        default: Some("localhost"),
        is_secret: false,
    },
    SettingSpec {
        name: "HTTP_PROTOCOL",
        group: "Core",
        default: Some("http"),
        is_secret: false,
    },
    SettingSpec {
        name: "APP_ROLE",
        group: "Core",
        default: Some("all"),
        is_secret: false,
    },
    SettingSpec {
        name: "LOG_LEVEL",
        group: "Core",
        default: Some("INFO"),
        is_secret: false,
    },
    SettingSpec {
        name: "NODE_ENV",
        group: "Core",
        default: Some("production"),
        is_secret: false,
    },
    SettingSpec {
        name: "DISABLE_TELEMETRY",
        group: "Telemetry",
        default: Some("false"),
        is_secret: false,
    },
    SettingSpec {
        name: "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
        group: "Telemetry",
        default: None,
        is_secret: false,
    },
    SettingSpec {
        name: "DATABASE_HOST",
        group: "Database",
        default: Some("postgres"),
        is_secret: false,
    },
    SettingSpec {
        name: "DATABASE_PORT",
        group: "Database",
        default: Some("5432"),
        is_secret: false,
    },
    SettingSpec {
        name: "DATABASE_NAME",
        group: "Database",
        default: Some("oneuptime"),
        is_secret: false,
    },
    SettingSpec {
        name: "DATABASE_USERNAME",
        group: "Database",
        default: Some("postgres"),
        is_secret: false,
    },
    SettingSpec {
        name: "DATABASE_PASSWORD",
        group: "Database",
        default: None,
        is_secret: true,
    },
    SettingSpec {
        name: "DATABASE_SSL_REJECT_UNAUTHORIZED",
        group: "Database",
        default: Some("false"),
        is_secret: false,
    },
    SettingSpec {
        name: "REDIS_HOST",
        group: "Cache",
        default: Some("redis"),
        is_secret: false,
    },
    SettingSpec {
        name: "REDIS_PORT",
        group: "Cache",
        default: Some("6379"),
        is_secret: false,
    },
    SettingSpec {
        name: "REDIS_PASSWORD",
        group: "Cache",
        default: None,
        is_secret: true,
    },
    SettingSpec {
        name: "VALKEY_HOST",
        group: "Cache",
        default: None,
        is_secret: false,
    },
    SettingSpec {
        name: "VALKEY_PASSWORD",
        group: "Cache",
        default: None,
        is_secret: true,
    },
    SettingSpec {
        name: "CLICKHOUSE_HOST",
        group: "ClickHouse",
        default: Some("clickhouse"),
        is_secret: false,
    },
    SettingSpec {
        name: "CLICKHOUSE_PORT",
        group: "ClickHouse",
        default: Some("8123"),
        is_secret: false,
    },
    SettingSpec {
        name: "CLICKHOUSE_DATABASE",
        group: "ClickHouse",
        default: Some("oneuptime"),
        is_secret: false,
    },
    SettingSpec {
        name: "CLICKHOUSE_USER",
        group: "ClickHouse",
        default: Some("default"),
        is_secret: false,
    },
    SettingSpec {
        name: "CLICKHOUSE_PASSWORD",
        group: "ClickHouse",
        default: None,
        is_secret: true,
    },
    SettingSpec {
        name: "ONEUPTIME_SECRET",
        group: "Security",
        default: None,
        is_secret: true,
    },
    SettingSpec {
        name: "ENCRYPTION_SECRET",
        group: "Security",
        default: None,
        is_secret: true,
    },
    SettingSpec {
        name: "ENCRYPTION_SECRET_PREVIOUS",
        group: "Security",
        default: None,
        is_secret: true,
    },
    SettingSpec {
        name: "JWT_SECRET",
        group: "Security",
        default: None,
        is_secret: true,
    },
    SettingSpec {
        name: "TRUSTED_PROXY_HOPS",
        group: "Security",
        default: Some("1"),
        is_secret: false,
    },
    SettingSpec {
        name: "WORKER_QUEUES",
        group: "Workers",
        default: None,
        is_secret: false,
    },
    SettingSpec {
        name: "WORKER_CONCURRENCY",
        group: "Workers",
        default: Some("5"),
        is_secret: false,
    },
];

/// Returns `true` if `name` matches any secret variable naming convention.
pub fn is_secret_setting_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    SECRET_NAME_MARKERS.iter().any(|m| upper.contains(m))
}

/// Strips embedded password credentials from URL values (e.g. `postgres://u:pw@h/db` -> `postgres://u:***@h/db`).
pub fn redact_url_credentials(raw: &str) -> String {
    if let Ok(mut parsed) = Url::parse(raw) {
        if parsed.password().is_some() {
            let _ = parsed.set_password(Some("***"));
            return parsed.to_string();
        }
    }
    raw.to_string()
}

fn classify_secret(raw: Option<&str>) -> (SecretSettingState, Option<String>, &'static str) {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => (SecretSettingState::Unset, None, "unset"),
        Some(val) => {
            let lower = val.to_ascii_lowercase();
            let is_placeholder = KNOWN_SECRET_PLACEHOLDERS
                .iter()
                .any(|p| lower == *p || lower.contains("please-change-this"));
            if is_placeholder {
                (
                    SecretSettingState::Placeholder,
                    Some("This secret is still set to an example placeholder value.".to_string()),
                    "placeholder",
                )
            } else {
                (SecretSettingState::Set, None, "set")
            }
        }
    }
}

/// Redacted snapshot of server configuration held by [`AdminState`].
#[derive(Debug, Clone)]
pub struct AdminConfigSnapshot {
    /// Installation kind (`"kubernetes"`, `"docker-compose"`, `"self-hosted"`).
    pub install_kind: String,
    /// Pre-redacted configuration rows (raw secrets are never retained in the snapshot).
    pub rows: Vec<ConfigurationRow>,
}

impl AdminConfigSnapshot {
    /// Builds a redacted [`AdminConfigSnapshot`] from `env`, discarding all raw secret values immediately.
    pub fn from_env(env: &EnvSource) -> Self {
        let install_kind = if env.get_non_empty("KUBERNETES_SERVICE_HOST").is_some() {
            "kubernetes".to_string()
        } else if env.get_non_empty("COMPOSE_PROJECT_NAME").is_some()
            || env.get_non_empty("ONEUPTIME_INSTALL_KIND").as_deref() == Some("docker-compose")
        {
            "docker-compose".to_string()
        } else {
            env.get_non_empty("ONEUPTIME_INSTALL_KIND")
                .unwrap_or_else(|| "self-hosted".to_string())
        };

        let mut rows = Vec::with_capacity(KNOWN_SETTINGS.len());
        for spec in KNOWN_SETTINGS {
            let env_val = env.get_non_empty(spec.name);
            let is_secret = spec.is_secret || is_secret_setting_name(spec.name);
            if is_secret {
                let (secret_state, warning, _) = classify_secret(env_val.as_deref());
                rows.push(ConfigurationRow {
                    name: spec.name.to_string(),
                    group: spec.group.to_string(),
                    value: None,
                    source: if env_val.is_some() {
                        ConfigurationSource::Environment
                    } else {
                        ConfigurationSource::Default
                    },
                    is_secret: true,
                    secret_state: Some(secret_state),
                    warning,
                });
            } else {
                let (value, source) = match env_val {
                    Some(v) => (
                        Some(redact_url_credentials(&v)),
                        ConfigurationSource::Environment,
                    ),
                    None => (
                        spec.default.map(ToOwned::to_owned),
                        ConfigurationSource::Default,
                    ),
                };
                rows.push(ConfigurationRow {
                    name: spec.name.to_string(),
                    group: spec.group.to_string(),
                    value,
                    source,
                    is_secret: false,
                    secret_state: None,
                    warning: None,
                });
            }
        }

        Self { install_kind, rows }
    }

    /// Produces the wire [`ConfigurationAnswer`] using `host` as fallback host.
    pub fn to_answer(&self, host: &str) -> ConfigurationAnswer {
        ConfigurationAnswer {
            install_kind: self.install_kind.clone(),
            host: host.to_string(),
            rows: self.rows.clone(),
        }
    }
}

/// `GET /api/admin/configuration`.
pub(crate) async fn handle_get(State(state): State<AdminState>) -> Response {
    let answer = state.config_answer();
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let body = serde_json::to_string(&answer).unwrap_or_else(|_| "{}".to_string());
    (StatusCode::OK, headers, body).into_response()
}
