//! AI provider accounts a project connects (Node's `Utils/LlmObservability`): what "Test
//! connection" reads of an account, and the pieces a read of it is made of.
//!
//! Ported so far: OpenAI and Anthropic organizations, read with an admin key, the Azure
//! OpenAI and Microsoft Foundry resources of an Azure subscription, read as an app
//! registration, a Google Cloud project's Vertex AI models, read as a service account, and
//! Amazon Bedrock in an AWS account's Regions, read with an access key, and a Cursor team, read
//! by the hour with an Admin API key; and of the company AI tools, Claude Enterprise's chats,
//! read with a compliance access key, and Microsoft 365 Copilot's interactions, read as an app
//! registration: every provider of Node's catalog. "Test connection"
//! (`POST /llm-observability-connection/test`) reads the last
//! [`test_results::LLM_CONNECTION_TEST_DAYS`] days through the guarded connector transport and
//! stores nothing; a read ([`read`]) keeps a provider account's usage as daily (Cursor: hourly)
//! metrics, and a company AI tool's chats as AI calls.
//!
//! - [`error`]: the one error a provider call ends with (`LlmProviderError`).
//! - [`http`]: one request to a provider's API (`LlmProviderHttp`).
//! - [`usage`]: what a read brings in, the bill shared among the usage (`LlmCostAllocation`).
//! - [`chats`], [`chat_spans`], [`chat_import`]: a company AI tool's turns, as GenAI spans,
//!   kept through the trace ingest (`LlmChatSpanPayload`, `LlmConnectionPullRunner.importTurns`).
//! - [`gone_tools`]: the services of tools that only their traces tell of, found after an upgrade.
//! - [`test_results`]: what a test answers (`LlmConnectorTestResults`).
//! - [`openai`], [`anthropic`], [`azure`], [`vertex`], [`bedrock`], [`cursor`],
//!   [`claude_enterprise`], [`copilot`]: the connectors' clients and readers; [`entra`] the
//!   Microsoft sign-in.

pub mod anthropic;
pub mod azure;
pub mod bedrock;
pub mod chat_import;
pub mod chat_spans;
pub mod chats;
pub mod claude_enterprise;
pub mod copilot;
pub mod cursor;
pub mod entra;
pub mod error;
pub mod gone_tools;
pub mod http;
pub mod openai;
pub mod read;
pub mod test_results;
pub mod usage;
pub mod vertex;
pub mod writer;

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use ou_model_hooks::saved_credentials::{title_of, LLM_OBSERVABILITY_CONNECTION};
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

/// A provider whose connections this server tests and reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestedProvider {
    /// An OpenAI organization (`LlmConnectionProvider.OpenAI`).
    OpenAi,
    /// An Anthropic organization (`LlmConnectionProvider.Anthropic`).
    Anthropic,
    /// The Azure OpenAI and Foundry resources of a subscription
    /// (`LlmConnectionProvider.AzureOpenAI`).
    AzureOpenAi,
    /// The Vertex AI models of a Google Cloud project (`LlmConnectionProvider.GoogleVertexAI`).
    GoogleVertexAi,
    /// Amazon Bedrock in an AWS account's Regions (`LlmConnectionProvider.AwsBedrock`).
    AwsBedrock,
    /// A Cursor team's usage and cost by the hour (`LlmConnectionProvider.Cursor`).
    Cursor,
    /// The claude.ai chats of a Claude Enterprise organization
    /// (`LlmConnectionProvider.ClaudeEnterprise`).
    ClaudeEnterprise,
    /// What a Microsoft 365 tenant's people ask Copilot
    /// (`LlmConnectionProvider.Microsoft365Copilot`).
    Microsoft365Copilot,
}

/// What a connection brings in (`LlmConnectionKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionKind {
    /// What an AI provider account used and what it cost.
    ProviderAccount,
    /// What the company's people asked an AI tool, and what it answered.
    CompanyTool,
}

/// The admin key OpenAI and Anthropic read with (`secretFields` of `LlmConnectionCatalog`).
const ADMIN_KEY_FIELDS: [ConnectorField; 1] = [ConnectorField {
    key: "adminKey",
    title: "Admin key",
    kind: FieldKind::Password,
    required: true,
}];

/// The clouds an Azure connection reads (`MICROSOFT_CLOUD_OPTIONS`).
const MICROSOFT_CLOUDS: [&str; 2] = ["public", "usgov"];

/// What an Azure connection reads with (`configFields` of `LlmConnectionCatalog`).
const AZURE_CONFIG_FIELDS: [ConnectorField; 4] = [
    ConnectorField {
        key: "tenantId",
        title: "Directory (tenant) ID",
        kind: FieldKind::Text,
        required: true,
    },
    ConnectorField {
        key: "clientId",
        title: "Application (client) ID",
        kind: FieldKind::Text,
        required: true,
    },
    ConnectorField {
        key: "subscriptionId",
        title: "Subscription ID",
        kind: FieldKind::Text,
        required: true,
    },
    ConnectorField {
        key: "cloud",
        title: "Cloud",
        kind: FieldKind::Dropdown(&MICROSOFT_CLOUDS),
        required: true,
    },
];

/// The app registration's secret (`AZURE_CLIENT_SECRET_FIELD`).
const AZURE_SECRET_FIELDS: [ConnectorField; 1] = [ConnectorField {
    key: "clientSecret",
    title: "Client secret",
    kind: FieldKind::Password,
    required: true,
}];

/// The Google Cloud project a Vertex AI connection reads.
const VERTEX_CONFIG_FIELDS: [ConnectorField; 1] = [ConnectorField {
    key: "projectId",
    title: "Project ID",
    kind: FieldKind::Text,
    required: true,
}];

/// The service account's key it reads with.
const VERTEX_SECRET_FIELDS: [ConnectorField; 1] = [ConnectorField {
    key: "serviceAccountJson",
    title: "Service account key (JSON)",
    kind: FieldKind::Json,
    required: true,
}];

/// The access key and the Regions an Amazon Bedrock connection reads.
const BEDROCK_CONFIG_FIELDS: [ConnectorField; 2] = [
    ConnectorField {
        key: "accessKeyId",
        title: "Access key ID",
        kind: FieldKind::Text,
        required: true,
    },
    ConnectorField {
        key: "regions",
        title: "Regions",
        kind: FieldKind::Text,
        required: true,
    },
];

/// What a Microsoft 365 Copilot connection reads with: Azure's sign-in, and the group whose
/// people alone are read when it names one.
const COPILOT_CONFIG_FIELDS: [ConnectorField; 4] = [
    ConnectorField {
        key: "tenantId",
        title: "Directory (tenant) ID",
        kind: FieldKind::Text,
        required: true,
    },
    ConnectorField {
        key: "clientId",
        title: "Application (client) ID",
        kind: FieldKind::Text,
        required: true,
    },
    ConnectorField {
        key: "groupId",
        title: "Only people in this group",
        kind: FieldKind::Text,
        required: false,
    },
    ConnectorField {
        key: "cloud",
        title: "Cloud",
        kind: FieldKind::Dropdown(&MICROSOFT_CLOUDS),
        required: true,
    },
];

/// The Admin API key a Cursor team is read with.
const CURSOR_SECRET_FIELDS: [ConnectorField; 1] = [ConnectorField {
    key: "apiKey",
    title: "Admin API key",
    kind: FieldKind::Password,
    required: true,
}];

/// The compliance access key Claude Enterprise's chats are read with.
const CLAUDE_ENTERPRISE_SECRET_FIELDS: [ConnectorField; 1] = [ConnectorField {
    key: "complianceAccessKey",
    title: "Compliance access key",
    kind: FieldKind::Password,
    required: true,
}];

/// The access key's secret.
const BEDROCK_SECRET_FIELDS: [ConnectorField; 1] = [ConnectorField {
    key: "secretAccessKey",
    title: "Secret access key",
    kind: FieldKind::Password,
    required: true,
}];

impl TestedProvider {
    /// The provider `value` names, among those this server tests.
    pub fn of(value: &str) -> Option<Self> {
        match value {
            "openai" => Some(Self::OpenAi),
            "anthropic" => Some(Self::Anthropic),
            "azure-openai" => Some(Self::AzureOpenAi),
            "google-vertex-ai" => Some(Self::GoogleVertexAi),
            "aws-bedrock" => Some(Self::AwsBedrock),
            "cursor" => Some(Self::Cursor),
            "claude-enterprise" => Some(Self::ClaudeEnterprise),
            "microsoft-365-copilot" => Some(Self::Microsoft365Copilot),
            _ => None,
        }
    }

    /// Its name, as stored.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::AzureOpenAi => "azure-openai",
            Self::GoogleVertexAi => "google-vertex-ai",
            Self::AwsBedrock => "aws-bedrock",
            Self::Cursor => "cursor",
            Self::ClaudeEnterprise => "claude-enterprise",
            Self::Microsoft365Copilot => "microsoft-365-copilot",
        }
    }

    /// Its title.
    pub fn title(self) -> &'static str {
        match self {
            Self::OpenAi => "OpenAI",
            Self::Anthropic => "Anthropic",
            Self::AzureOpenAi => "Azure OpenAI and Microsoft Foundry",
            Self::GoogleVertexAi => "Google Vertex AI",
            Self::AwsBedrock => "Amazon Bedrock",
            Self::Cursor => "Cursor",
            Self::ClaudeEnterprise => "Claude Enterprise",
            Self::Microsoft365Copilot => "Microsoft 365 Copilot",
        }
    }

    /// What it brings in (`kind`).
    pub const fn kind(self) -> ConnectionKind {
        match self {
            Self::ClaudeEnterprise | Self::Microsoft365Copilot => ConnectionKind::CompanyTool,
            Self::OpenAi
            | Self::Anthropic
            | Self::AzureOpenAi
            | Self::GoogleVertexAi
            | Self::AwsBedrock
            | Self::Cursor => ConnectionKind::ProviderAccount,
        }
    }

    /// The settings it reads with (`configFields`).
    pub fn config_fields(self) -> &'static [ConnectorField] {
        match self {
            Self::OpenAi | Self::Anthropic | Self::Cursor | Self::ClaudeEnterprise => &[],
            Self::AzureOpenAi => &AZURE_CONFIG_FIELDS,
            Self::GoogleVertexAi => &VERTEX_CONFIG_FIELDS,
            Self::AwsBedrock => &BEDROCK_CONFIG_FIELDS,
            Self::Microsoft365Copilot => &COPILOT_CONFIG_FIELDS,
        }
    }

    /// The credentials it reads with (`secretFields`).
    pub fn secret_fields(self) -> &'static [ConnectorField] {
        match self {
            Self::OpenAi | Self::Anthropic => &ADMIN_KEY_FIELDS,
            Self::AzureOpenAi | Self::Microsoft365Copilot => &AZURE_SECRET_FIELDS,
            Self::GoogleVertexAi => &VERTEX_SECRET_FIELDS,
            Self::AwsBedrock => &BEDROCK_SECRET_FIELDS,
            Self::Cursor => &CURSOR_SECRET_FIELDS,
            Self::ClaudeEnterprise => &CLAUDE_ENTERPRISE_SECRET_FIELDS,
        }
    }

    /// Whether OneUptime prices its tokens, the provider naming no cost (`costIsEstimated`).
    pub const fn cost_is_estimated(self) -> bool {
        matches!(
            self,
            Self::AzureOpenAi | Self::GoogleVertexAi | Self::AwsBedrock
        )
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
        self.secret_text("adminKey")
    }

    /// A setting, as text (`readSetting(config, key)`).
    pub fn config_text(&self, key: &str) -> String {
        read_setting(&self.config, key)
    }

    /// A credential, as text (`readSetting(secrets, key)`).
    pub fn secret_text(&self, key: &str) -> String {
        read_setting(&self.secrets, key)
    }
}

/// `readSetting`: text trimmed, a number or a boolean as its text, `""` for anything else.
fn read_setting(values: &Map<String, Value>, key: &str) -> String {
    match values.get(key) {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(flag)) => flag.to_string(),
        _ => String::new(),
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
    let config = with_defaults(provider, config);
    validate_fields(
        provider.title(),
        provider.config_fields(),
        &config,
        "Settings",
        true,
    )?;
    validate_fields(
        provider.title(),
        provider.secret_fields(),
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

/// The settings with what the form starts with where they say nothing (`withDefaults`).
pub(crate) fn with_defaults(
    provider: TestedProvider,
    mut config: Map<String, Value>,
) -> Map<String, Value> {
    let defaults = [("cloud", "public"), ("regions", "us-east-1")];
    for (key, default) in defaults {
        let is_setting = provider
            .config_fields()
            .iter()
            .any(|field| field.key == key);
        let says_nothing = match config.get(key) {
            None | Some(Value::Null) => true,
            Some(value) => value.as_str().is_some_and(|text| text.trim().is_empty()),
        };
        if is_setting && says_nothing {
            config.insert(key.to_string(), Value::String(default.to_string()));
        }
    }
    config
}

/// The connector's own rules (`validateSettings` of the connector): an admin key of its kind,
/// or an Azure tenant, client, subscription and cloud.
pub(crate) fn validate_connector_settings(settings: &Settings) -> Result<(), String> {
    match settings.provider {
        TestedProvider::OpenAi => openai::validate_admin_key(&settings.admin_key()),
        TestedProvider::Anthropic => anthropic::validate_admin_key(&settings.admin_key()),
        TestedProvider::AzureOpenAi => azure::validate(settings),
        TestedProvider::GoogleVertexAi => vertex::validate(settings),
        TestedProvider::AwsBedrock => bedrock::validate(settings),
        TestedProvider::Cursor => cursor::validate(settings),
        TestedProvider::ClaudeEnterprise => claude_enterprise::validate(settings),
        TestedProvider::Microsoft365Copilot => copilot::validate(settings),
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
                let is_known = provider
                    .secret_fields()
                    .iter()
                    .any(|field| field.key == key);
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

/// What is stored of a saved connection once it is changed, which is also what a test of the
/// change reads with: `config`, where it is sent, is all of the settings, and the `given`
/// credentials go over the stored ones.
///
/// # Errors
///
/// What is wrong, for the person filling the form.
pub(crate) fn changed_settings(
    provider: TestedProvider,
    (stored_config, stored_secrets): (&Map<String, Value>, &Map<String, Value>),
    (config, given): (Option<Map<String, Value>>, &Map<String, Value>),
) -> Result<Settings, String> {
    let config = config.unwrap_or_else(|| stored_config.clone());
    let secrets = merge_secrets(provider, stored_secrets, given)?;
    let changed = validate_settings(provider, config, secrets, true)?;
    LLM_OBSERVABILITY_CONNECTION.check_documents(
        (stored_config, &changed.config),
        (&changed.secrets, given),
        |key| title_of(provider.secret_fields(), key),
    )?;
    Ok(changed)
}

/// A small real read of the account (`testConnection`): the last
/// [`LLM_CONNECTION_TEST_DAYS`] UTC days of usage and cost, today included - or, for a company
/// AI tool, its chats of the last days, counted and never read. Never fails: a failure is a
/// result with status `fail`.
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
        TestedProvider::ClaudeEnterprise => {
            return claude_enterprise::test_connection(settings, transport, now, timeout).await
        }
        TestedProvider::Microsoft365Copilot => {
            return copilot::test_connection(settings, transport, now, timeout).await
        }
        TestedProvider::Cursor => {
            return cursor::test_connection(settings, transport, now, timeout, &cursor::RealPacing)
                .await
        }
        TestedProvider::OpenAi => {
            let mut client = openai::client(transport, &settings.admin_key(), timeout, None);
            openai::read_test_window(&mut client, start, end)
                .await
                .map(|records| (records, None))
        }
        TestedProvider::Anthropic => {
            let mut client = anthropic::client(transport, &settings.admin_key(), timeout, None);
            anthropic::read_test_window(&mut client, start, end)
                .await
                .map(|records| (records, None))
        }
        TestedProvider::AzureOpenAi => {
            let mut client = match azure::MonitorClient::new(transport, settings, timeout) {
                Ok(client) => client,
                Err(message) => {
                    return from_error(
                        provider,
                        &TestFailure::Settings(message),
                        &settings.secret_values(),
                        elapsed(started),
                    )
                }
            };
            let window = usage::UsageWindow {
                start_day: start,
                end_day: end,
            };
            azure::fetch_usage(&mut client, &settings.config_text("subscriptionId"), window)
                .await
                .map(|fetched| (fetched.records, fetched.resources))
        }
        TestedProvider::GoogleVertexAi => {
            let mut client = match vertex::MonitoringClient::new(transport, settings, timeout) {
                Ok(client) => client,
                Err(message) => {
                    return from_error(
                        provider,
                        &TestFailure::Settings(message),
                        &settings.secret_values(),
                        elapsed(started),
                    )
                }
            };
            let window = usage::UsageWindow {
                start_day: start,
                end_day: end,
            };
            vertex::fetch_usage(&mut client, window, now)
                .await
                .map(|fetched| (fetched.records, None))
        }
        TestedProvider::AwsBedrock => {
            let window = usage::UsageWindow {
                start_day: start,
                end_day: end,
            };
            bedrock::fetch_usage(transport, settings, window, timeout, now)
                .await
                .map(|fetched| (fetched.records, None))
        }
    };
    match read {
        Ok((records, resources)) => {
            let mut result = from_usage(
                provider,
                &records,
                LLM_CONNECTION_TEST_DAYS,
                elapsed(started),
            );
            // Every resource read, used or not: a test that finds none fails, with the role to
            // give.
            if let (Some(counts), Some(resources)) = (result.counts.as_mut(), resources) {
                counts.resources = Some(resources);
            }
            result
        }
        Err(error) => from_error(
            provider,
            &TestFailure::Provider(error),
            &settings.secret_values(),
            elapsed(started),
        ),
    }
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod coverage_tests;
