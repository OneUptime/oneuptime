//! AI provider accounts a project connects (Node's `Utils/LlmObservability`): what "Test
//! connection" reads of an account, and the pieces a read of it is made of.
//!
//! Ported so far: the test of an OpenAI or an Anthropic organization's admin key
//! (`POST /llm-observability-connection/test`). It reads the last
//! [`test_results::LLM_CONNECTION_TEST_DAYS`] days of usage and cost, through the guarded
//! connector transport, and says whether the key works and what a read would bring in; it
//! imports and stores nothing. The other providers' tests, and the reads that keep usage
//! (`LlmObservability:PullConnection`), are not ported yet (#14466).
//!
//! - [`error`]: the one error a provider call ends with (`LlmProviderError`).
//! - [`http`]: one request to a provider's API (`LlmProviderHttp`).
//! - [`usage`]: what a read brings in, the bill shared among the usage (`LlmCostAllocation`).
//! - [`test_results`]: what a test answers (`LlmConnectorTestResults`).
//! - [`openai`], [`anthropic`]: the two connectors' clients and readers.

pub mod anthropic;
pub mod error;
pub mod http;
pub mod openai;
pub mod read;
pub mod test_results;
pub mod usage;
pub mod writer;

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use ou_security_connectors::catalog::{ConnectorField, FieldKind};
use ou_security_connectors::settings::validate_fields;
use ou_security_connectors::transport::GuardedTransport;
/// What a connector asks a provider through (`LlmConnectorTransport`).
pub use ou_security_connectors::ConnectorTransport;
use serde_json::{Map, Value};

use test_results::{from_error, from_usage, TestFailure, TestResult, LLM_CONNECTION_TEST_DAYS};
use usage::{add_days, start_of_utc_day};

/// The transport a server asks AI providers' APIs through (`DataSourceHttpFetch`): private
/// addresses kept out where the server keeps off them, naming itself as OneUptime `app_version`.
pub fn guarded_transport(
    block_private_addresses: bool,
    app_version: &str,
) -> Arc<dyn ConnectorTransport> {
    Arc::new(GuardedTransport::new(
        block_private_addresses,
        ou_http_kit::outbound_user_agent(app_version),
    ))
}

/// A provider whose connections this server tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestedProvider {
    /// An OpenAI organization (`LlmConnectionProvider.OpenAI`).
    OpenAi,
    /// An Anthropic organization (`LlmConnectionProvider.Anthropic`).
    Anthropic,
}

/// The admin key both read with (`secretFields` of `LlmConnectionCatalog`).
const ADMIN_KEY_FIELDS: [ConnectorField; 1] = [ConnectorField {
    key: "adminKey",
    title: "Admin key",
    kind: FieldKind::Password,
    required: true,
}];

impl TestedProvider {
    /// The provider `value` names, among those this server tests.
    pub fn of(value: &str) -> Option<Self> {
        match value {
            "openai" => Some(Self::OpenAi),
            "anthropic" => Some(Self::Anthropic),
            _ => None,
        }
    }

    /// Its name, as stored.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
        }
    }

    /// Its title.
    pub fn title(self) -> &'static str {
        match self {
            Self::OpenAi => "OpenAI",
            Self::Anthropic => "Anthropic",
        }
    }
}

/// The decrypted settings of one connection (`LlmConnectionSettings`): never sent back, never
/// logged.
#[derive(Clone, PartialEq)]
pub struct Settings {
    /// The provider.
    pub provider: TestedProvider,
    /// The catalog's non-secret keys.
    pub config: Map<String, Value>,
    /// Its secret keys.
    pub secrets: Map<String, Value>,
}

/// Settings hold credentials: only the provider is printed.
impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("provider", &self.provider)
            .finish_non_exhaustive()
    }
}

impl Settings {
    /// Every secret value, for redacting what a failure says (`getSecretValues`).
    pub fn secret_values(&self) -> Vec<String> {
        self.secrets
            .values()
            .filter_map(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .collect()
    }

    /// The admin key, trimmed (`readSetting(secrets, "adminKey")`).
    pub(crate) fn admin_key(&self) -> String {
        self.secrets
            .get("adminKey")
            .and_then(Value::as_str)
            .map(|key| key.trim().to_string())
            .unwrap_or_default()
    }
}

/// The settings a test reads with, checked as a save checks them (`validateSettings`): no key
/// the provider does not have, every credential it needs, and the provider's own rules for its
/// key.
///
/// # Errors
///
/// What is wrong, for the person filling the form.
pub fn validate_settings(
    provider: TestedProvider,
    config: Map<String, Value>,
    secrets: Map<String, Value>,
    require_required_secrets: bool,
) -> Result<Settings, String> {
    validate_fields(provider.title(), &[], &config, "Settings", true)?;
    validate_fields(
        provider.title(),
        &ADMIN_KEY_FIELDS,
        &secrets,
        "Credentials",
        require_required_secrets,
    )?;
    let settings = Settings {
        provider,
        config,
        secrets,
    };
    validate_connector_settings(&settings)?;
    Ok(settings)
}

/// The connector's own rules (`validateSettings` of the connector): an admin key of its kind.
pub(crate) fn validate_connector_settings(settings: &Settings) -> Result<(), String> {
    match settings.provider {
        TestedProvider::OpenAi => openai::validate_admin_key(&settings.admin_key()),
        TestedProvider::Anthropic => anthropic::validate_admin_key(&settings.admin_key()),
    }
}

/// What a form sent over the stored credentials (`mergeSecrets`): a value replaces the stored
/// one, an empty one keeps it, and `null` takes it away.
///
/// # Errors
///
/// When a `null` names a credential the provider does not have and none is stored under.
pub fn merge_secrets(
    provider: TestedProvider,
    stored: &Map<String, Value>,
    provided: &Map<String, Value>,
) -> Result<Map<String, Value>, String> {
    let mut merged = stored.clone();
    for (key, value) in provided {
        match value {
            Value::Null => {
                let is_known = ADMIN_KEY_FIELDS.iter().any(|field| field.key == key);
                if !is_known && !stored.contains_key(key) {
                    return Err(format!(
                        "Credentials contains an unknown setting \"{key}\" for {}.",
                        provider.title()
                    ));
                }
                merged.remove(key);
            }
            Value::String(text) if text.is_empty() => {}
            value => {
                merged.insert(key.clone(), value.clone());
            }
        }
    }
    Ok(merged)
}

/// A small real read of the account (`testConnection`): the last
/// [`LLM_CONNECTION_TEST_DAYS`] UTC days of usage and cost, today included. Never fails: a
/// failure is a result with status `fail`.
pub async fn test_connection(
    settings: &Settings,
    transport: &dyn ConnectorTransport,
    now: DateTime<Utc>,
    timeout: Option<Duration>,
) -> TestResult {
    let started = Instant::now();
    let end = add_days(start_of_utc_day(now), 1);
    let start = add_days(end, -LLM_CONNECTION_TEST_DAYS);
    let elapsed =
        |started: Instant| u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let provider = settings.provider.as_str();
    if let Err(message) = validate_connector_settings(settings) {
        return from_error(
            provider,
            &TestFailure::Settings(message),
            &settings.secret_values(),
            elapsed(started),
        );
    }
    let read = match settings.provider {
        TestedProvider::OpenAi => {
            let mut client = openai::client(transport, &settings.admin_key(), timeout, None);
            openai::read_test_window(&mut client, start, end).await
        }
        TestedProvider::Anthropic => {
            let mut client = anthropic::client(transport, &settings.admin_key(), timeout, None);
            anthropic::read_test_window(&mut client, start, end).await
        }
    };
    match read {
        Ok(records) => from_usage(
            provider,
            &records,
            LLM_CONNECTION_TEST_DAYS,
            elapsed(started),
        ),
        Err(error) => from_error(
            provider,
            &TestFailure::Provider(error),
            &settings.secret_values(),
            elapsed(started),
        ),
    }
}
