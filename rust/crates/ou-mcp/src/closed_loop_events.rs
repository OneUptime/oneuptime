//! Closed-loop MCP event types, validation, filter matching, private-record redaction,
//! linear-time secret scrubbing, and SSE wire framing (`#13949`), matching Node's
//! `packages/Common/Types/Mcp/McpClosedLoopEvent.ts`.

use std::collections::HashSet;

use chrono::DateTime;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use url::Url;

/// Replacement placeholder written wherever a secret or private value is redacted.
pub const MCP_EVENT_REDACTED_PLACEHOLDER: &str = "[REDACTED]";
/// Maximum characters kept in `summary` after sanitization.
pub const MAX_MCP_EVENT_SUMMARY_LENGTH: usize = 500;
/// Maximum characters kept in any string leaf inside `details`.
pub const MAX_MCP_EVENT_DETAIL_STRING_LENGTH: usize = 2_000;
/// Maximum serialized byte size of `details` after sanitization (16 KiB).
pub const MAX_MCP_EVENT_DETAILS_BYTES: usize = 16 * 1024;
/// Maximum `serviceIds` / `codeRepositoryIds` filter entries per request or webhook.
pub const MAX_MCP_EVENT_FILTER_IDS: usize = 50;
/// Maximum character length of a webhook subscription URL.
pub const MAX_MCP_WEBHOOK_URL_LENGTH: usize = 2_048;
/// Minimum length of a caller-supplied webhook signing secret.
pub const MIN_MCP_WEBHOOK_SECRET_LENGTH: usize = 16;
/// Maximum length of a caller-supplied webhook signing secret.
pub const MAX_MCP_WEBHOOK_SECRET_LENGTH: usize = 256;

const MAX_IDENTIFIER_LENGTH: usize = 128;
const MAX_SCRUB_DEPTH: usize = 8;
const MAX_SCRUB_ARRAY_ITEMS: usize = 50;

/// Closed-loop event types emitted over SSE (`GET /mcp/events`) and signed outbound
/// agent event webhooks (`POST /mcp/webhooks`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum McpClosedLoopEventType {
    /// A deployed fix regressed in production.
    #[serde(rename = "fix.regressed")]
    FixRegressed,
    /// A deployed fix was verified in production.
    #[serde(rename = "fix.verified")]
    FixVerified,
    /// CI checks failed on an open pull request.
    #[serde(rename = "pr.ci_failed")]
    PrCiFailed,
    /// A post-deploy regression was detected in production.
    #[serde(rename = "deploy.regressed")]
    DeployRegressed,
    /// AI triage classified a production insight as a code fault.
    #[serde(rename = "insight.code_fault")]
    InsightCodeFault,
}

/// All valid closed-loop MCP event types in canonical order.
pub const MCP_CLOSED_LOOP_EVENT_TYPES: [McpClosedLoopEventType; 5] = [
    McpClosedLoopEventType::FixRegressed,
    McpClosedLoopEventType::FixVerified,
    McpClosedLoopEventType::PrCiFailed,
    McpClosedLoopEventType::DeployRegressed,
    McpClosedLoopEventType::InsightCodeFault,
];

impl McpClosedLoopEventType {
    /// Canonical wire string for this event type.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FixRegressed => "fix.regressed",
            Self::FixVerified => "fix.verified",
            Self::PrCiFailed => "pr.ci_failed",
            Self::DeployRegressed => "deploy.regressed",
            Self::InsightCodeFault => "insight.code_fault",
        }
    }

    /// Parses a wire string into a [`McpClosedLoopEventType`].
    pub fn parse_str(value: &str) -> Option<Self> {
        match value {
            "fix.regressed" => Some(Self::FixRegressed),
            "fix.verified" => Some(Self::FixVerified),
            "pr.ci_failed" => Some(Self::PrCiFailed),
            "deploy.regressed" => Some(Self::DeployRegressed),
            "insight.code_fault" => Some(Self::InsightCodeFault),
            _ => None,
        }
    }

    /// Generic summary substituted when `is_private_record` is true.
    pub const fn private_record_summary(self) -> &'static str {
        match self {
            Self::FixRegressed => {
                "A deployed fix regressed in production. View details in OneUptime."
            }
            Self::FixVerified => {
                "A deployed fix was verified in production. View details in OneUptime."
            }
            Self::PrCiFailed => "CI checks failed on a pull request. View details in OneUptime.",
            Self::DeployRegressed => {
                "A post-deploy regression was detected in production. View details in OneUptime."
            }
            Self::InsightCodeFault => {
                "A code-fault AI insight was detected. View details in OneUptime."
            }
        }
    }
}

impl std::fmt::Display for McpClosedLoopEventType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Severity tier of a closed-loop MCP event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpClosedLoopEventSeverity {
    /// Critical impact.
    Critical,
    /// High impact.
    High,
    /// Medium impact.
    Medium,
    /// Low impact.
    Low,
    /// Informational event.
    Info,
}

/// All valid event severities in canonical order.
pub const MCP_CLOSED_LOOP_EVENT_SEVERITIES: [&str; 5] =
    ["critical", "high", "medium", "low", "info"];

/// Normalizes an arbitrary severity string (including `"informational"` -> `Info`).
pub fn normalize_mcp_event_severity(value: &str) -> Option<McpClosedLoopEventSeverity> {
    match value.trim().to_ascii_lowercase().as_str() {
        "critical" => Some(McpClosedLoopEventSeverity::Critical),
        "high" => Some(McpClosedLoopEventSeverity::High),
        "medium" => Some(McpClosedLoopEventSeverity::Medium),
        "low" => Some(McpClosedLoopEventSeverity::Low),
        "info" | "informational" => Some(McpClosedLoopEventSeverity::Info),
        _ => None,
    }
}

/// Closed-loop event payload matching Node's `McpClosedLoopEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpClosedLoopEvent {
    /// Unique event identifier (also sent in SSE `id:` and `X-OneUptime-Delivery`).
    pub event_id: String,
    /// Closed-loop event type.
    #[serde(rename = "type")]
    pub event_type: McpClosedLoopEventType,
    /// ISO-8601 UTC timestamp string.
    pub timestamp: String,
    /// Project identifier owning this event.
    pub project_id: String,
    /// Optional service identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    /// Optional human-readable service name (omitted on private records).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_name: Option<String>,
    /// Optional code repository identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_repository_id: Option<String>,
    /// Optional repository `owner/name` (omitted on private records).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_full_name: Option<String>,
    /// Optional positive pull request number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request_number: Option<u64>,
    /// Optional pull request URL (omitted on private records).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request_url: Option<String>,
    /// Optional severity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<McpClosedLoopEventSeverity>,
    /// Human-readable summary (replaced by generic wording on private records).
    pub summary: String,
    /// Structured metadata (redacted & secret-scrubbed before delivery).
    pub details: Map<String, Value>,
    /// Dashboard deep link.
    pub deep_link_url: String,
    /// Whether this event came from a private record and must be redacted.
    pub is_private_record: bool,
}

/// Subscription filter applied to SSE streams and outbound webhooks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpEventFilter {
    /// Restricts delivery to these event types when non-empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_types: Option<Vec<McpClosedLoopEventType>>,
    /// Restricts delivery to these `serviceId` values when non-empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_ids: Option<Vec<String>>,
    /// Restricts delivery to these `codeRepositoryId` values when non-empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_repository_ids: Option<Vec<String>>,
}

/// Stored project-scoped agent event webhook subscription (`AgentEventWebhookSubscription`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentEventWebhookSubscription {
    /// Subscription identifier.
    pub id: String,
    /// Project owning this subscription.
    pub project_id: String,
    /// Target webhook URL.
    pub url: String,
    /// HMAC-SHA256 signing secret (redacted in `Debug` and omitted from public list responses).
    pub secret: String,
    /// Subscribed closed-loop event types.
    pub event_types: Vec<McpClosedLoopEventType>,
    /// Optional service filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_ids: Option<Vec<String>>,
    /// Optional code repository filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_repository_ids: Option<Vec<String>>,
    /// Whether deliveries are enabled.
    pub enabled: bool,
    /// ISO-8601 creation timestamp.
    pub created_at: String,
}

impl std::fmt::Debug for AgentEventWebhookSubscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentEventWebhookSubscription")
            .field("id", &self.id)
            .field("project_id", &self.project_id)
            .field("url", &self.url)
            .field("secret", &MCP_EVENT_REDACTED_PLACEHOLDER)
            .field("event_types", &self.event_types)
            .field("service_ids", &self.service_ids)
            .field("code_repository_ids", &self.code_repository_ids)
            .field("enabled", &self.enabled)
            .field("created_at", &self.created_at)
            .finish()
    }
}

/// Public representation of a webhook subscription returned by `POST /mcp/webhooks` and
/// `GET /mcp/webhooks` (never includes `secret`; reports `hasSecret` instead).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicAgentEventWebhookSubscription {
    /// Subscription identifier.
    pub id: String,
    /// Owning project identifier.
    pub project_id: String,
    /// Target webhook URL.
    pub url: String,
    /// Subscribed event types.
    pub event_types: Vec<McpClosedLoopEventType>,
    /// Optional service filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_ids: Option<Vec<String>>,
    /// Optional code repository filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_repository_ids: Option<Vec<String>>,
    /// Whether deliveries are enabled.
    pub enabled: bool,
    /// ISO-8601 creation timestamp.
    pub created_at: String,
    /// True when the subscription has a non-empty signing secret.
    pub has_secret: bool,
}

/// Converts a stored subscription to its secret-free public view.
pub fn to_public_webhook_subscription(
    subscription: &AgentEventWebhookSubscription,
) -> PublicAgentEventWebhookSubscription {
    PublicAgentEventWebhookSubscription {
        id: subscription.id.clone(),
        project_id: subscription.project_id.clone(),
        url: subscription.url.clone(),
        event_types: subscription.event_types.clone(),
        service_ids: subscription.service_ids.clone(),
        code_repository_ids: subscription.code_repository_ids.clone(),
        enabled: subscription.enabled,
        created_at: subscription.created_at.clone(),
        has_secret: !subscription.secret.is_empty(),
    }
}

/// Raw query-string inputs accepted by `GET /mcp/events`.
#[derive(Debug, Clone, Default)]
pub struct McpEventFilterQueryInput {
    /// Values from `types=...`.
    pub types: Vec<String>,
    /// Values from `eventTypes=...`.
    pub event_types: Vec<String>,
    /// Values from `serviceId=...`.
    pub service_id: Vec<String>,
    /// Values from `serviceIds=...`.
    pub service_ids: Vec<String>,
    /// Values from `repositoryId=...`.
    pub repository_id: Vec<String>,
    /// Values from `codeRepositoryId=...`.
    pub code_repository_id: Vec<String>,
    /// Values from `codeRepositoryIds=...`.
    pub code_repository_ids: Vec<String>,
}

/// Validated `POST /mcp/webhooks` payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedWebhookSubscriptionInput {
    /// Normalized webhook URL.
    pub url: String,
    /// Optional caller-supplied signing secret.
    pub secret: Option<String>,
    /// Subscribed closed-loop event types (defaults to all 5 when omitted).
    pub event_types: Vec<McpClosedLoopEventType>,
    /// Optional service filter.
    pub service_ids: Option<Vec<String>>,
    /// Optional code repository filter.
    pub code_repository_ids: Option<Vec<String>>,
    /// Whether the subscription is active (defaults to `true`).
    pub enabled: bool,
}

const PRIVATE_RECORD_ALLOWED_DETAIL_KEYS: &[&str] = &[
    "insightId",
    "aiRunId",
    "pullRequestRecordId",
    "changeId",
    "attemptNumber",
    "maxAttempts",
    "productionStatus",
    "insightType",
    "classification",
    "verdict",
    "occurrenceCount",
    "redacted",
];

const SENSITIVE_KEY_FRAGMENTS: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "secret",
    "token",
    "credential",
    "authorization",
    "cookie",
    "apikey",
    "privatekey",
    "accesskey",
    "accountkey",
    "secretkey",
    "signingkey",
    "encryptionkey",
    "signature",
    "jwt",
    "bearer",
    "sessionid",
    "connectionstring",
    "connectionuri",
    "dsn",
    "sslkey",
    "clusterkey",
    "agentkey",
    "runnerkey",
    "probekey",
    "ingestionkey",
    "licensekey",
];

const NON_SENSITIVE_KEY_EXACT: &[&str] = &[
    "tokencount",
    "tokensused",
    "totaltokens",
    "inputtokens",
    "outputtokens",
    "maxtokens",
    "tokentype",
    "hassecret",
    "signatureversion",
    "signaturemethod",
];

const TEXT_SECRET_KEY_WORDS: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "secret",
    "token",
    "credentials",
    "credential",
    "authorization",
    "cookie",
    "api_key",
    "api-key",
    "apikey",
    "private_key",
    "private-key",
    "privatekey",
    "access_key",
    "access-key",
    "accesskey",
    "account_key",
    "account-key",
    "accountkey",
    "secret_key",
    "secret-key",
    "secretkey",
    "signing_key",
    "signing-key",
    "signingkey",
    "connection_string",
    "connection-string",
    "connectionstring",
    "dsn",
    "cluster_key",
    "cluster-key",
    "clusterkey",
    "agent_key",
    "agent-key",
    "agentkey",
    "runner_key",
    "runner-key",
    "runnerkey",
    "probe_key",
    "probe-key",
    "probekey",
    "ingestion_key",
    "ingestion-key",
    "ingestionkey",
    "license_key",
    "license-key",
    "licensekey",
    "sharedaccesskey",
    "sharedaccesssignature",
];

fn valid_types_list() -> String {
    MCP_CLOSED_LOOP_EVENT_TYPES
        .iter()
        .map(|t| t.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn is_safe_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_IDENTIFIER_LENGTH
        && value.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'@' | b'/' | b'-')
        })
}

fn normalize_identifier(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

fn truncate_string(value: &str, max_chars: usize) -> String {
    let count = value.chars().count();
    if count <= max_chars {
        return value.to_string();
    }
    let keep = max_chars.saturating_sub(3);
    let mut out: String = value.chars().take(keep).collect();
    out.push_str("...");
    out
}

fn has_control_chars(value: &str) -> bool {
    value.bytes().any(|b| b <= 31 || b == 127)
}

fn strip_control_chars(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            let code = ch as u32;
            if (code <= 31 && code != 9) || code == 127 {
                ' '
            } else {
                ch
            }
        })
        .collect()
}

fn split_csv_list(entries: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for entry in entries {
        for part in entry.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

fn normalize_key_for_sensitivity(key: &str) -> String {
    key.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn is_sensitive_detail_key(key: &str) -> bool {
    let normalized = normalize_key_for_sensitivity(key);
    if normalized.is_empty() || NON_SENSITIVE_KEY_EXACT.contains(&normalized.as_str()) {
        return false;
    }
    SENSITIVE_KEY_FRAGMENTS
        .iter()
        .any(|fragment| normalized.contains(fragment))
}

/// Validates an arbitrary JSON value as a [`McpClosedLoopEvent`], returning the validated
/// struct or the list of validation errors (`validateMcpClosedLoopEvent`).
pub fn validate_mcp_closed_loop_event(input: &Value) -> Result<McpClosedLoopEvent, Vec<String>> {
    let Some(obj) = input.as_object() else {
        return Err(vec!["Event must be a JSON object.".to_string()]);
    };

    let mut errors = Vec::new();

    let event_id = obj
        .get("eventId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if event_id.is_empty() || event_id.len() > MAX_IDENTIFIER_LENGTH {
        errors.push("eventId must be a non-empty string up to 128 characters.".to_string());
    }

    let event_type = obj
        .get("type")
        .and_then(Value::as_str)
        .and_then(McpClosedLoopEventType::parse_str);
    if event_type.is_none() {
        errors.push(format!("type must be one of: {}.", valid_types_list()));
    }

    let timestamp = obj
        .get("timestamp")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if timestamp.is_empty() || DateTime::parse_from_rfc3339(timestamp).is_err() {
        errors.push("timestamp must be a valid ISO-8601 date string.".to_string());
    }

    let project_id = obj
        .get("projectId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if project_id.is_empty() || project_id.len() > MAX_IDENTIFIER_LENGTH {
        errors.push("projectId must be a non-empty string.".to_string());
    }

    let summary = obj
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if summary.is_empty() {
        errors.push("summary must be a non-empty string.".to_string());
    }

    let details = obj.get("details").and_then(Value::as_object);
    if details.is_none() {
        errors.push("details must be a plain object.".to_string());
    }

    let deep_link_url = obj.get("deepLinkUrl").and_then(Value::as_str);
    if deep_link_url.is_none() {
        errors.push("deepLinkUrl must be a string.".to_string());
    }

    let is_private_record = obj.get("isPrivateRecord").and_then(Value::as_bool);
    if is_private_record.is_none() {
        errors.push("isPrivateRecord must be a boolean.".to_string());
    }

    let pull_request_number = match obj.get("pullRequestNumber") {
        None => None,
        Some(v) => match v.as_u64() {
            Some(n) if n > 0 => Some(n),
            _ => {
                errors.push(
                    "pullRequestNumber must be a positive integer when provided.".to_string(),
                );
                None
            }
        },
    };

    let severity = match obj.get("severity") {
        None => None,
        Some(v) => match v.as_str().and_then(normalize_mcp_event_severity) {
            Some(sev) => Some(sev),
            None => {
                errors.push(format!(
                    "severity must be one of: {}.",
                    MCP_CLOSED_LOOP_EVENT_SEVERITIES.join(", ")
                ));
                None
            }
        },
    };

    if !errors.is_empty() {
        return Err(errors);
    }

    let opt_str = |key: &str| -> Option<String> {
        obj.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };

    let (Some(event_type), Some(details), Some(deep_link_url), Some(is_private_record)) =
        (event_type, details, deep_link_url, is_private_record)
    else {
        return Err(vec!["Invalid MCP closed-loop event.".to_string()]);
    };

    Ok(McpClosedLoopEvent {
        event_id: event_id.to_string(),
        event_type,
        timestamp: timestamp.to_string(),
        project_id: project_id.to_string(),
        service_id: opt_str("serviceId"),
        service_name: opt_str("serviceName"),
        code_repository_id: opt_str("codeRepositoryId"),
        repository_full_name: opt_str("repositoryFullName"),
        pull_request_number,
        pull_request_url: opt_str("pullRequestUrl"),
        severity,
        summary: summary.to_string(),
        details: details.clone(),
        deep_link_url: deep_link_url.trim().to_string(),
        is_private_record,
    })
}

/// Validates a typed [`McpClosedLoopEvent`] directly.
pub fn validate_mcp_closed_loop_event_struct(
    event: &McpClosedLoopEvent,
) -> Result<McpClosedLoopEvent, Vec<String>> {
    let value = serde_json::to_value(event).map_err(|err| vec![err.to_string()])?;
    validate_mcp_closed_loop_event(&value)
}

/// Parses and validates `GET /mcp/events` filter query parameters (`parseMcpEventFilterQuery`).
pub fn parse_mcp_event_filter_query(
    query: &McpEventFilterQueryInput,
) -> Result<McpEventFilter, String> {
    let mut raw_types = split_csv_list(&query.types);
    raw_types.extend(split_csv_list(&query.event_types));

    let mut event_types = Vec::new();
    let mut invalid_types = Vec::new();
    for item in raw_types {
        if let Some(parsed) = McpClosedLoopEventType::parse_str(&item) {
            if !event_types.contains(&parsed) {
                event_types.push(parsed);
            }
        } else if !invalid_types.contains(&item) {
            invalid_types.push(item);
        }
    }
    if !invalid_types.is_empty() {
        return Err(format!(
            "Unknown MCP event type(s): {}. Valid event types are: {}.",
            invalid_types.join(", "),
            valid_types_list()
        ));
    }

    let mut raw_service_ids = Vec::new();
    let mut seen_services = HashSet::new();
    for id in split_csv_list(&query.service_id)
        .into_iter()
        .chain(split_csv_list(&query.service_ids))
    {
        if seen_services.insert(id.clone()) {
            raw_service_ids.push(id);
        }
    }
    if raw_service_ids.len() > MAX_MCP_EVENT_FILTER_IDS {
        return Err(format!(
            "At most {MAX_MCP_EVENT_FILTER_IDS} serviceId values may be specified."
        ));
    }
    for id in &raw_service_ids {
        if !is_safe_identifier(id) {
            return Err(format!(
                "Invalid serviceId filter value: \"{}\".",
                truncate_string(id, 40)
            ));
        }
    }

    let mut raw_repo_ids = Vec::new();
    let mut seen_repos = HashSet::new();
    for id in split_csv_list(&query.repository_id)
        .into_iter()
        .chain(split_csv_list(&query.code_repository_id))
        .chain(split_csv_list(&query.code_repository_ids))
    {
        if seen_repos.insert(id.clone()) {
            raw_repo_ids.push(id);
        }
    }
    if raw_repo_ids.len() > MAX_MCP_EVENT_FILTER_IDS {
        return Err(format!(
            "At most {MAX_MCP_EVENT_FILTER_IDS} repositoryId values may be specified."
        ));
    }
    for id in &raw_repo_ids {
        if !is_safe_identifier(id) {
            return Err(format!(
                "Invalid repositoryId filter value: \"{}\".",
                truncate_string(id, 40)
            ));
        }
    }

    Ok(McpEventFilter {
        event_types: (!event_types.is_empty()).then_some(event_types),
        service_ids: (!raw_service_ids.is_empty()).then_some(raw_service_ids),
        code_repository_ids: (!raw_repo_ids.is_empty()).then_some(raw_repo_ids),
    })
}

fn parse_optional_id_array(
    raw: Option<&Value>,
    field_name: &str,
) -> Result<Option<Vec<String>>, String> {
    let Some(val) = raw else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(arr) = val.as_array() else {
        return Err(format!("{field_name} must be an array of strings."));
    };
    let mut ids = Vec::new();
    for item in arr {
        let Some(text) = item.as_str() else {
            return Err(format!("{field_name} entries must be non-empty strings."));
        };
        let trimmed = text.trim();
        if trimmed.is_empty() || !is_safe_identifier(trimmed) {
            return Err(format!("{field_name} contains an invalid identifier."));
        }
        if !ids.iter().any(|existing| existing == trimmed) {
            ids.push(trimmed.to_string());
        }
    }
    if ids.len() > MAX_MCP_EVENT_FILTER_IDS {
        return Err(format!(
            "{field_name} may contain at most {MAX_MCP_EVENT_FILTER_IDS} entries."
        ));
    }
    Ok((!ids.is_empty()).then_some(ids))
}

/// Validates a `POST /mcp/webhooks` JSON body (`validateWebhookSubscriptionInput`).
pub fn validate_webhook_subscription_input(
    input: &Value,
) -> Result<ValidatedWebhookSubscriptionInput, String> {
    let Some(obj) = input.as_object() else {
        return Err("Request body must be a JSON object.".to_string());
    };

    let raw_url = obj
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if raw_url.is_empty() {
        return Err("url is required and must be a non-empty string.".to_string());
    }
    if raw_url.len() > MAX_MCP_WEBHOOK_URL_LENGTH {
        return Err(format!(
            "url must be at most {MAX_MCP_WEBHOOK_URL_LENGTH} characters."
        ));
    }

    let parsed_url =
        Url::parse(raw_url).map_err(|_| "url must be a valid http or https URL.".to_string())?;
    if !matches!(parsed_url.scheme(), "http" | "https") {
        return Err("url must use http or https protocol.".to_string());
    }
    if !parsed_url.username().is_empty() || parsed_url.password().is_some() {
        return Err("url must not contain embedded credentials.".to_string());
    }

    let mut event_types = MCP_CLOSED_LOOP_EVENT_TYPES.to_vec();
    if let Some(raw_types) = obj.get("eventTypes") {
        let Some(arr) = raw_types.as_array() else {
            return Err("eventTypes must be an array of valid MCP event types.".to_string());
        };
        let mut parsed_types = Vec::new();
        let mut invalid_types = Vec::new();
        for candidate in arr {
            match candidate
                .as_str()
                .and_then(McpClosedLoopEventType::parse_str)
            {
                Some(ty) => {
                    if !parsed_types.contains(&ty) {
                        parsed_types.push(ty);
                    }
                }
                None => invalid_types.push(
                    candidate
                        .as_str()
                        .map(ToString::to_string)
                        .unwrap_or_else(|| candidate.to_string()),
                ),
            }
        }
        if !invalid_types.is_empty() {
            return Err(format!(
                "Unknown event type(s): {}. Valid event types are: {}.",
                invalid_types.join(", "),
                valid_types_list()
            ));
        }
        if parsed_types.is_empty() {
            return Err("eventTypes must contain at least one event type.".to_string());
        }
        event_types = parsed_types;
    }

    let mut secret = None;
    if let Some(raw_secret) = obj.get("secret") {
        let Some(s) = raw_secret.as_str() else {
            return Err("secret must be a string when provided.".to_string());
        };
        let trimmed = s.trim();
        if trimmed.len() < MIN_MCP_WEBHOOK_SECRET_LENGTH
            || trimmed.len() > MAX_MCP_WEBHOOK_SECRET_LENGTH
        {
            return Err(format!(
                "secret must be between {MIN_MCP_WEBHOOK_SECRET_LENGTH} and {MAX_MCP_WEBHOOK_SECRET_LENGTH} characters."
            ));
        }
        if has_control_chars(trimmed) {
            return Err("secret must not contain control characters.".to_string());
        }
        secret = Some(trimmed.to_string());
    }

    let service_ids = parse_optional_id_array(obj.get("serviceIds"), "serviceIds")?;
    let code_repository_ids =
        parse_optional_id_array(obj.get("codeRepositoryIds"), "codeRepositoryIds")?;

    let mut enabled = true;
    if let Some(raw_enabled) = obj.get("enabled") {
        let Some(b) = raw_enabled.as_bool() else {
            return Err("enabled must be a boolean when provided.".to_string());
        };
        enabled = b;
    }

    Ok(ValidatedWebhookSubscriptionInput {
        url: raw_url.to_string(),
        secret,
        event_types,
        service_ids,
        code_repository_ids,
        enabled,
    })
}

/// Returns true if `event` matches every populated dimension of `filter`.
pub fn matches_mcp_event_filter(event: &McpClosedLoopEvent, filter: &McpEventFilter) -> bool {
    if let Some(types) = &filter.event_types {
        if !types.is_empty() && !types.contains(&event.event_type) {
            return false;
        }
    }

    if let Some(service_ids) = &filter.service_ids {
        if !service_ids.is_empty() {
            let Some(ev_svc) = event.service_id.as_deref() else {
                return false;
            };
            let ev_norm = normalize_identifier(ev_svc);
            if !service_ids
                .iter()
                .any(|cand| normalize_identifier(cand) == ev_norm)
            {
                return false;
            }
        }
    }

    if let Some(repo_ids) = &filter.code_repository_ids {
        if !repo_ids.is_empty() {
            let Some(ev_repo) = event.code_repository_id.as_deref() else {
                return false;
            };
            let ev_norm = normalize_identifier(ev_repo);
            if !repo_ids
                .iter()
                .any(|cand| normalize_identifier(cand) == ev_norm)
            {
                return false;
            }
        }
    }

    true
}

/// Returns true if `subscription` is enabled, belongs to the same project, and matches `event`.
pub fn matches_webhook_subscription(
    event: &McpClosedLoopEvent,
    subscription: &AgentEventWebhookSubscription,
) -> bool {
    if !subscription.enabled
        || subscription.project_id.trim().is_empty()
        || event.project_id.trim().is_empty()
        || normalize_identifier(&subscription.project_id) != normalize_identifier(&event.project_id)
    {
        return false;
    }
    matches_mcp_event_filter(
        event,
        &McpEventFilter {
            event_types: Some(subscription.event_types.clone()),
            service_ids: subscription.service_ids.clone(),
            code_repository_ids: subscription.code_repository_ids.clone(),
        },
    )
}

/// Returns true when `b` is a standard PEM base64 character (`A-Z`, `a-z`, `0-9`, `+`, `/`, `=`).
fn is_pem_base64_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')
}

/// Returns true when `trimmed` is an RFC 1421 PEM encapsulation header line that can precede the
/// base64 body of an encrypted private key (e.g. `Proc-Type: 4,ENCRYPTED`, `DEK-Info: ...`).
fn is_pem_encapsulation_header_line(trimmed: &str) -> bool {
    let Some((name, value)) = trimmed.split_once(':') else {
        return false;
    };
    let name = name.trim();
    !name.is_empty()
        && !value.trim().is_empty()
        && (name.eq_ignore_ascii_case("Proc-Type")
            || name.eq_ignore_ascii_case("DEK-Info")
            || name.eq_ignore_ascii_case("Content-Domain")
            || name.eq_ignore_ascii_case("Originator-Certificate")
            || name.eq_ignore_ascii_case("Issuer-Certificate")
            || name.eq_ignore_ascii_case("MIC-Info")
            || name.eq_ignore_ascii_case("Key-Info"))
}

/// Returns true when `trimmed` is a single multi-line PEM base64 payload line (optionally cut
/// off with `...` or `…`) or a partial/truncated `-----END...` footer marker.
fn is_pem_body_or_partial_end_line(trimmed: &str) -> bool {
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with("-----END") || trimmed.starts_with("----") {
        return trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | ' '));
    }
    let body = trimmed
        .strip_suffix("...")
        .or_else(|| trimmed.strip_suffix('…'))
        .unwrap_or(trimmed);
    !body.is_empty() && body.bytes().all(is_pem_base64_char)
}

/// Scans forward from `header_end` (immediately after `-----BEGIN ... PRIVATE KEY-----`) when no
/// matching `-----END ...-----` marker is present, returning the byte index where the truncated
/// private key payload ends.
fn find_truncated_private_key_end(text: &str, header_end: usize) -> usize {
    let rest = &text[header_end..];
    let first_nl = rest.find('\n');
    let first_line_raw = match first_nl {
        Some(idx) => &rest[..idx],
        None => rest,
    };
    let first_line_trimmed = first_line_raw.trim_end_matches('\r').trim();
    if !first_line_trimmed.is_empty() {
        // Inline single-line or JSON-escaped (`\n`) payload immediately after the header.
        let bytes = rest.as_bytes();
        let mut end = 0usize;
        let mut cursor = 0usize;
        while cursor < bytes.len() {
            if bytes[cursor] == b'\n' || bytes[cursor] == b'\r' {
                break;
            }
            if bytes[cursor] == b' ' || bytes[cursor] == b'\t' {
                cursor += 1;
                continue;
            }
            if bytes[cursor] == b'\\'
                && bytes
                    .get(cursor + 1)
                    .is_some_and(|n| matches!(*n, b'n' | b'r'))
            {
                cursor += 2;
                end = cursor;
                continue;
            }
            if rest[cursor..].starts_with("-----END") {
                cursor += "-----END".len();
                while cursor < bytes.len()
                    && (bytes[cursor].is_ascii_alphanumeric()
                        || matches!(bytes[cursor], b'-' | b' '))
                {
                    cursor += 1;
                }
                end = cursor;
                continue;
            }
            if rest[cursor..].starts_with("...") && end > 0 {
                cursor += 3;
                end = cursor;
                break;
            }
            if rest[cursor..].starts_with('…') && end > 0 {
                cursor += '…'.len_utf8();
                end = cursor;
                break;
            }
            if is_pem_base64_char(bytes[cursor]) {
                let tok_start = cursor;
                while cursor < bytes.len() && is_pem_base64_char(bytes[cursor]) {
                    cursor += 1;
                }
                let token = &rest[tok_start..cursor];
                let looks_like_b64 = end == 0
                    || token.len() >= 16
                    || token
                        .bytes()
                        .any(|b| matches!(b, b'+' | b'/' | b'=' | b'0'..=b'9'));
                if looks_like_b64 {
                    end = cursor;
                    continue;
                }
                break;
            }
            break;
        }
        if first_nl.is_none() || end < first_line_raw.len() {
            return header_end + end;
        }
    }

    let mut consumed_end = header_end;
    let mut pos = match first_nl {
        Some(idx) => header_end + idx + 1,
        None => return consumed_end,
    };

    while pos < text.len() {
        let line_start = pos;
        let line_end = match text[pos..].find('\n') {
            Some(rel) => pos + rel,
            None => text.len(),
        };
        let next_pos = if line_end < text.len() {
            line_end + 1
        } else {
            line_end
        };
        let trimmed = text[line_start..line_end].trim_end_matches('\r').trim();

        if trimmed.is_empty() {
            // Encrypted PEM (RFC 1421) places a blank line between headers (`DEK-Info:`) and
            // the base64 body. Only continue across a blank line if the next non-empty line is
            // unmistakably PEM base64 material or a partial `-----END` footer.
            let mut peek = next_pos;
            let mut next_is_pem_body = false;
            while peek < text.len() {
                let p_end = match text[peek..].find('\n') {
                    Some(rel) => peek + rel,
                    None => text.len(),
                };
                let p_trimmed = text[peek..p_end].trim_end_matches('\r').trim();
                if !p_trimmed.is_empty() {
                    next_is_pem_body = is_pem_body_or_partial_end_line(p_trimmed)
                        && (p_trimmed.starts_with("-----END")
                            || p_trimmed.len() >= 16
                            || p_trimmed
                                .bytes()
                                .any(|b| matches!(b, b'+' | b'/' | b'=' | b'0'..=b'9')));
                    break;
                }
                peek = if p_end < text.len() { p_end + 1 } else { p_end };
            }
            if next_is_pem_body {
                pos = next_pos;
                continue;
            }
            break;
        }

        if is_pem_encapsulation_header_line(trimmed) || is_pem_body_or_partial_end_line(trimmed) {
            consumed_end = line_end;
            pos = next_pos;
            continue;
        }

        break;
    }

    consumed_end
}

/// Replaces PEM private key blocks (`-----BEGIN ... PRIVATE KEY-----...-----END ... PRIVATE KEY-----`),
/// including truncated blocks whose closing `-----END ...-----` marker was cut off.
fn replace_private_key_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while cursor < text.len() {
        let Some(begin_rel) = text[cursor..].find("-----BEGIN ") else {
            out.push_str(&text[cursor..]);
            break;
        };
        let begin_idx = cursor + begin_rel;
        let after_begin = begin_idx + "-----BEGIN ".len();
        let Some(header_end_rel) = text[after_begin..].find("-----") else {
            out.push_str(&text[cursor..]);
            break;
        };
        let label = &text[after_begin..after_begin + header_end_rel];
        let header_end = after_begin + header_end_rel + "-----".len();
        if !label.contains('\n')
            && !label.contains('\r')
            && label.len() <= 64
            && label.to_ascii_uppercase().contains("PRIVATE KEY")
        {
            let end_marker = format!("-----END {label}-----");
            if let Some(end_rel) = text[header_end..].find(&end_marker) {
                out.push_str(&text[cursor..begin_idx]);
                out.push_str(MCP_EVENT_REDACTED_PLACEHOLDER);
                cursor = header_end + end_rel + end_marker.len();
                continue;
            }
            let truncated_end = find_truncated_private_key_end(text, header_end);
            out.push_str(&text[cursor..begin_idx]);
            out.push_str(MCP_EVENT_REDACTED_PLACEHOLDER);
            cursor = truncated_end;
            continue;
        }
        out.push_str(&text[cursor..header_end]);
        cursor = header_end;
    }
    out
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')
}

fn is_base64url_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
}

fn scrub_auth_scheme_tokens(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let at_word_start = i == 0 || !is_word_byte(bytes[i - 1]);
        if at_word_start {
            let scheme = ["Bearer", "Basic", "Token"].into_iter().find(|s| {
                bytes.len() >= i + s.len()
                    && bytes[i..i + s.len()].eq_ignore_ascii_case(s.as_bytes())
                    && bytes
                        .get(i + s.len())
                        .is_some_and(|b| b.is_ascii_whitespace())
            });
            if let Some(scheme_name) = scheme {
                let mut ws_end = i + scheme_name.len();
                while ws_end < bytes.len() && bytes[ws_end].is_ascii_whitespace() {
                    ws_end += 1;
                }
                let mut tok_end = ws_end;
                let mut has_non_alpha = false;
                while tok_end < bytes.len() && is_token_char(bytes[tok_end]) {
                    if !bytes[tok_end].is_ascii_alphabetic() {
                        has_non_alpha = true;
                    }
                    tok_end += 1;
                }
                if tok_end - ws_end >= 8 && has_non_alpha {
                    out.push_str(&text[i..i + scheme_name.len()]);
                    out.push(' ');
                    out.push_str(MCP_EVENT_REDACTED_PLACEHOLDER);
                    i = tok_end;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn key_contains_secret_word(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    if NON_SENSITIVE_KEY_EXACT.contains(&normalize_key_for_sensitivity(&lower).as_str()) {
        return false;
    }
    TEXT_SECRET_KEY_WORDS.iter().any(|w| lower.contains(w))
}

fn scrub_json_quoted_secrets(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let mut key_end = i + 1;
            while key_end < bytes.len()
                && key_end - (i + 1) <= 80
                && (bytes[key_end].is_ascii_alphanumeric()
                    || matches!(bytes[key_end], b'_' | b'.' | b'-'))
            {
                key_end += 1;
            }
            if key_end < bytes.len() && bytes[key_end] == b'"' {
                let key = &text[i + 1..key_end];
                if key_contains_secret_word(key) {
                    let mut colon = key_end + 1;
                    while colon < bytes.len() && bytes[colon].is_ascii_whitespace() {
                        colon += 1;
                    }
                    if colon < bytes.len() && bytes[colon] == b':' {
                        let mut val_start = colon + 1;
                        while val_start < bytes.len() && bytes[val_start].is_ascii_whitespace() {
                            val_start += 1;
                        }
                        if val_start < bytes.len() && bytes[val_start] == b'"' {
                            let mut val_end = val_start + 1;
                            while val_end < bytes.len() {
                                if bytes[val_end] == b'\\' && val_end + 1 < bytes.len() {
                                    val_end += 2;
                                    continue;
                                }
                                if bytes[val_end] == b'"' {
                                    break;
                                }
                                val_end += 1;
                            }
                            if val_end < bytes.len() && bytes[val_end] == b'"' {
                                out.push_str(&text[i..val_start]);
                                out.push('"');
                                out.push_str(MCP_EVENT_REDACTED_PLACEHOLDER);
                                out.push('"');
                                i = val_end + 1;
                                continue;
                            }
                        }
                    }
                }
            }
        }
        let ch = text[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn scrub_kv_secrets(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let at_word_start = i == 0 || !is_word_byte(bytes[i - 1]);
        if at_word_start && bytes[i].is_ascii_alphabetic() {
            let mut key_end = i;
            while key_end < bytes.len()
                && key_end - i <= 80
                && (bytes[key_end].is_ascii_alphanumeric()
                    || matches!(bytes[key_end], b'_' | b'.' | b'-'))
            {
                key_end += 1;
            }
            let key = &text[i..key_end];
            if key_contains_secret_word(key) {
                let mut sep = key_end;
                while sep < bytes.len() && bytes[sep] == b' ' {
                    sep += 1;
                }
                if sep < bytes.len() && matches!(bytes[sep], b'=' | b':') {
                    let mut val_start = sep + 1;
                    while val_start < bytes.len() && bytes[val_start] == b' ' {
                        val_start += 1;
                    }
                    if val_start < bytes.len() {
                        if text[val_start..].starts_with(MCP_EVENT_REDACTED_PLACEHOLDER) {
                            let end = val_start + MCP_EVENT_REDACTED_PLACEHOLDER.len();
                            out.push_str(&text[i..end]);
                            i = end;
                            continue;
                        }
                        let val_end = if matches!(bytes[val_start], b'"' | b'\'') {
                            let quote = bytes[val_start];
                            let mut cur = val_start + 1;
                            while cur < bytes.len() && bytes[cur] != quote {
                                cur += 1;
                            }
                            if cur < bytes.len() {
                                cur + 1
                            } else {
                                val_start
                            }
                        } else {
                            let mut cur = val_start;
                            // Handle `Bearer <tok>` / `Basic <tok>` / `Token <tok>` as a single value.
                            for scheme in ["Bearer", "Basic", "Token"] {
                                if bytes.len() > cur + scheme.len()
                                    && bytes[cur..cur + scheme.len()]
                                        .eq_ignore_ascii_case(scheme.as_bytes())
                                    && bytes[cur + scheme.len()].is_ascii_whitespace()
                                {
                                    cur += scheme.len();
                                    while cur < bytes.len() && bytes[cur].is_ascii_whitespace() {
                                        cur += 1;
                                    }
                                    break;
                                }
                            }
                            while cur < bytes.len()
                                && !bytes[cur].is_ascii_whitespace()
                                && !matches!(
                                    bytes[cur],
                                    b',' | b';' | b'&' | b')' | b']' | b'}' | b'"' | b'\''
                                )
                            {
                                cur += 1;
                            }
                            cur
                        };
                        if val_end > val_start {
                            out.push_str(&text[i..val_start]);
                            out.push_str(MCP_EVENT_REDACTED_PLACEHOLDER);
                            i = val_end;
                            continue;
                        }
                    }
                }
            }
        }
        let ch = text[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn scrub_url_credentials(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(scheme_rel) = text[i..].find("://") {
            let scheme_end = i + scheme_rel;
            let mut scheme_start = scheme_end;
            while scheme_start > i
                && (bytes[scheme_start - 1].is_ascii_alphanumeric()
                    || matches!(bytes[scheme_start - 1], b'+' | b'.' | b'-'))
            {
                scheme_start -= 1;
            }
            let auth_start = scheme_end + 3;
            if scheme_start < scheme_end
                && bytes[scheme_start].is_ascii_alphabetic()
                && auth_start < bytes.len()
            {
                let mut cur = auth_start;
                let mut colon_pos = None;
                let mut at_pos = None;
                while cur < bytes.len() && !bytes[cur].is_ascii_whitespace() && bytes[cur] != b'/' {
                    if bytes[cur] == b':' && colon_pos.is_none() {
                        colon_pos = Some(cur);
                    } else if bytes[cur] == b'@' {
                        at_pos = Some(cur);
                        break;
                    }
                    cur += 1;
                }
                if let (Some(colon), Some(at)) = (colon_pos, at_pos) {
                    if colon > auth_start && at > colon + 1 {
                        out.push_str(&text[i..=colon]);
                        out.push_str(MCP_EVENT_REDACTED_PLACEHOLDER);
                        out.push('@');
                        i = at + 1;
                        continue;
                    }
                }
            }
            out.push_str(&text[i..auth_start]);
            i = auth_start;
        } else {
            out.push_str(&text[i..]);
            break;
        }
    }
    out
}

fn scrub_known_token_prefixes(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let word_start = i == 0 || !is_word_byte(bytes[i - 1]);
        if word_start {
            // 1. OneUptime code-agent key: `ouca_<uuid>_<64 hex>` -> keep prefix, redact secret.
            if bytes.len() >= i + 5 + 36 + 1 + 64
                && bytes[i..i + 5].eq_ignore_ascii_case(b"ouca_")
                && bytes[i + 5 + 36] == b'_'
                && bytes[i + 5 + 37..i + 5 + 37 + 64]
                    .iter()
                    .all(u8::is_ascii_hexdigit)
            {
                let prefix_end = i + 5 + 37;
                let end = prefix_end + 64;
                if end == bytes.len() || !is_word_byte(bytes[end]) {
                    out.push_str(&text[i..prefix_end]);
                    out.push_str(MCP_EVENT_REDACTED_PLACEHOLDER);
                    i = end;
                    continue;
                }
            }

            // 2. OneUptime MCP OAuth tokens: `oumcp_(at|rt|ac|cs)_<16+>`
            if let Some(rest) = text[i..].strip_prefix("oumcp_") {
                if rest.len() >= 19 && matches!(rest.get(..3), Some("at_" | "rt_" | "ac_" | "cs_"))
                {
                    let mut end = i + 9;
                    while end < bytes.len() && is_base64url_char(bytes[end]) {
                        end += 1;
                    }
                    if end - (i + 9) >= 16 {
                        out.push_str(MCP_EVENT_REDACTED_PLACEHOLDER);
                        i = end;
                        continue;
                    }
                }
            }

            // 3. GitHub tokens: `gh[pousr]_<20+>` or `github_pat_<20+>`
            for prefix in ["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_"] {
                if text[i..].starts_with(prefix) {
                    let mut end = i + prefix.len();
                    let allow_underscore = prefix == "github_pat_";
                    while end < bytes.len()
                        && (bytes[end].is_ascii_alphanumeric()
                            || (allow_underscore && bytes[end] == b'_'))
                    {
                        end += 1;
                    }
                    if end - (i + prefix.len()) >= 20 {
                        out.push_str(MCP_EVENT_REDACTED_PLACEHOLDER);
                        i = end;
                        continue;
                    }
                }
            }

            // 4. AWS access key IDs: `(AKIA|ASIA|AGPA|AIDA|AROA|AIPA|ANPA|ANVA|ASCA)[0-9A-Z]{16}`
            if bytes.len() >= i + 20 {
                let head = &bytes[i..i + 4];
                if matches!(
                    head,
                    b"AKIA"
                        | b"ASIA"
                        | b"AGPA"
                        | b"AIDA"
                        | b"AROA"
                        | b"AIPA"
                        | b"ANPA"
                        | b"ANVA"
                        | b"ASCA"
                ) && bytes[i + 4..i + 20]
                    .iter()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                    && (i + 20 == bytes.len() || !is_word_byte(bytes[i + 20]))
                {
                    out.push_str(MCP_EVENT_REDACTED_PLACEHOLDER);
                    i += 20;
                    continue;
                }
            }

            // 5. Google API keys: `AIza[0-9A-Za-z_-]{35}`
            if bytes.len() >= i + 39
                && &bytes[i..i + 4] == b"AIza"
                && bytes[i + 4..i + 39].iter().all(|b| is_base64url_char(*b))
                && (i + 39 == bytes.len() || !is_word_byte(bytes[i + 39]))
            {
                out.push_str(MCP_EVENT_REDACTED_PLACEHOLDER);
                i += 39;
                continue;
            }

            // 6. Slack tokens: `xox[abeprs]-...` or `xapp-...`
            if bytes.len() >= i + 13
                && ((bytes[i..i + 3].eq_ignore_ascii_case(b"xox")
                    && matches!(
                        bytes[i + 3].to_ascii_lowercase(),
                        b'a' | b'b' | b'e' | b'p' | b'r' | b's'
                    )
                    && bytes[i + 4] == b'-')
                    || bytes[i..i + 5].eq_ignore_ascii_case(b"xapp-"))
            {
                let mut end = i + 5;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'-')
                {
                    end += 1;
                }
                if end - (i + 5) >= 8 {
                    out.push_str(MCP_EVENT_REDACTED_PLACEHOLDER);
                    i = end;
                    continue;
                }
            }

            // 7. OpenAI / Anthropic keys: `sk-(ant-|proj-)?[A-Za-z0-9_-]{20,}`
            if text[i..].starts_with("sk-") {
                let mut body_start = i + 3;
                if text[body_start..].starts_with("ant-") {
                    body_start += 4;
                } else if text[body_start..].starts_with("proj-") {
                    body_start += 5;
                }
                let mut end = body_start;
                while end < bytes.len() && is_base64url_char(bytes[end]) {
                    end += 1;
                }
                if end - body_start >= 20 {
                    out.push_str(MCP_EVENT_REDACTED_PLACEHOLDER);
                    i = end;
                    continue;
                }
            }
        }

        // 8. JWTs: `eyJ[A-Za-z0-9_-]{5,}.[A-Za-z0-9_-]{5,}.[A-Za-z0-9_-]{5,}`
        if (i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_')
            && text[i..].starts_with("eyJ")
        {
            let mut cur = i + 3;
            while cur < bytes.len() && is_base64url_char(bytes[cur]) {
                cur += 1;
            }
            let seg1_len = cur - (i + 3);
            if seg1_len >= 5 && cur < bytes.len() && bytes[cur] == b'.' {
                cur += 1;
                let seg2_start = cur;
                while cur < bytes.len() && is_base64url_char(bytes[cur]) {
                    cur += 1;
                }
                if cur - seg2_start >= 5 && cur < bytes.len() && bytes[cur] == b'.' {
                    cur += 1;
                    let seg3_start = cur;
                    while cur < bytes.len() && is_base64url_char(bytes[cur]) {
                        cur += 1;
                    }
                    if cur - seg3_start >= 5 {
                        out.push_str(MCP_EVENT_REDACTED_PLACEHOLDER);
                        i = cur;
                        continue;
                    }
                }
            }
        }

        let ch = text[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Scrubs credentials, PEM private keys, tokens, JWTs, and secret fields from arbitrary text
/// (`scrubSecretsFromText`).
pub fn scrub_secrets_from_text(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let step1 = replace_private_key_blocks(text);
    let step2 = scrub_auth_scheme_tokens(&step1);
    let step3 = scrub_json_quoted_secrets(&step2);
    let step4 = scrub_kv_secrets(&step3);
    let step5 = scrub_known_token_prefixes(&step4);
    scrub_url_credentials(&step5)
}

fn scrub_value(value: &Value, depth: usize, max_depth: usize) -> Value {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
        Value::String(s) => Value::String(truncate_string(
            &scrub_secrets_from_text(s),
            MAX_MCP_EVENT_DETAIL_STRING_LENGTH,
        )),
        Value::Array(items) => {
            if depth >= max_depth {
                return Value::String("[Truncated]".to_string());
            }
            Value::Array(
                items
                    .iter()
                    .take(MAX_SCRUB_ARRAY_ITEMS)
                    .map(|item| scrub_value(item, depth + 1, max_depth))
                    .collect(),
            )
        }
        Value::Object(map) => {
            if depth >= max_depth {
                return Value::String("[Truncated]".to_string());
            }
            let mut out = Map::new();
            for (k, v) in map {
                if is_sensitive_detail_key(k) {
                    out.insert(
                        k.clone(),
                        Value::String(MCP_EVENT_REDACTED_PLACEHOLDER.to_string()),
                    );
                } else {
                    out.insert(k.clone(), scrub_value(v, depth + 1, max_depth));
                }
            }
            Value::Object(out)
        }
    }
}

/// Recursively scrubs sensitive keys and string secrets from a details map (`scrubSecretsFromRecord`).
pub fn scrub_secrets_from_record(record: &Map<String, Value>) -> Map<String, Value> {
    match scrub_value(&Value::Object(record.clone()), 0, MAX_SCRUB_DEPTH) {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// Redacts a private-record event so only allowlisted structural metadata and a generic
/// summary leave the server (`redactPrivateRecordEvent`).
pub fn redact_private_record_event(event: &McpClosedLoopEvent) -> McpClosedLoopEvent {
    let mut safe_details = Map::new();
    safe_details.insert("redacted".to_string(), Value::Bool(true));

    for (key, value) in &event.details {
        if !PRIVATE_RECORD_ALLOWED_DETAIL_KEYS.contains(&key.as_str()) {
            continue;
        }
        match value {
            Value::String(text) => {
                safe_details.insert(
                    key.clone(),
                    Value::String(truncate_string(
                        &scrub_secrets_from_text(text),
                        MAX_IDENTIFIER_LENGTH,
                    )),
                );
            }
            Value::Number(_) | Value::Bool(_) => {
                safe_details.insert(key.clone(), value.clone());
            }
            _ => {}
        }
    }

    McpClosedLoopEvent {
        event_id: event.event_id.clone(),
        event_type: event.event_type,
        timestamp: event.timestamp.clone(),
        project_id: event.project_id.clone(),
        service_id: event.service_id.clone(),
        service_name: None,
        code_repository_id: event.code_repository_id.clone(),
        repository_full_name: None,
        pull_request_number: event.pull_request_number,
        pull_request_url: None,
        severity: event.severity,
        summary: event.event_type.private_record_summary().to_string(),
        details: safe_details,
        deep_link_url: scrub_secrets_from_text(&event.deep_link_url),
        is_private_record: true,
    }
}

fn cap_details_size(details: Map<String, Value>) -> Map<String, Value> {
    if serde_json::to_string(&details).is_ok_and(|s| s.len() <= MAX_MCP_EVENT_DETAILS_BYTES) {
        return details;
    }
    let mut trimmed = Map::new();
    let mut approx_bytes = 2usize;
    for (key, value) in details {
        let k_len = serde_json::to_string(&key).map_or(key.len() + 2, |s| s.len());
        let v_len = serde_json::to_string(&value).map_or(0, |s| s.len());
        let entry_size = k_len + v_len + 2;
        if approx_bytes + entry_size + 24 > MAX_MCP_EVENT_DETAILS_BYTES {
            trimmed.insert("truncated".to_string(), Value::Bool(true));
            break;
        }
        trimmed.insert(key, value);
        approx_bytes += entry_size;
    }
    trimmed
}

/// Sanitizes an event for SSE or outbound webhook delivery (`sanitizeEventForDelivery`):
/// 1. Applies private-record redaction if `is_private_record` is true.
/// 2. Scrubs credentials/secrets from every string and nested detail field.
/// 3. Bounds summary length and details payload size.
pub fn sanitize_event_for_delivery(event: &McpClosedLoopEvent) -> McpClosedLoopEvent {
    let base = if event.is_private_record {
        redact_private_record_event(event)
    } else {
        event.clone()
    };

    let scrubbed_summary = truncate_string(
        scrub_secrets_from_text(&base.summary).trim(),
        MAX_MCP_EVENT_SUMMARY_LENGTH,
    );
    let scrubbed_details = cap_details_size(scrub_secrets_from_record(&base.details));

    McpClosedLoopEvent {
        event_id: strip_control_chars(&base.event_id).trim().to_string(),
        event_type: base.event_type,
        timestamp: strip_control_chars(&base.timestamp).trim().to_string(),
        project_id: strip_control_chars(&base.project_id).trim().to_string(),
        service_id: base
            .service_id
            .as_deref()
            .map(|s| strip_control_chars(s).trim().to_string())
            .filter(|s| !s.is_empty()),
        service_name: if base.is_private_record {
            None
        } else {
            base.service_name
                .as_deref()
                .map(|s| truncate_string(scrub_secrets_from_text(s).trim(), 200))
                .filter(|s| !s.is_empty())
        },
        code_repository_id: base
            .code_repository_id
            .as_deref()
            .map(|s| strip_control_chars(s).trim().to_string())
            .filter(|s| !s.is_empty()),
        repository_full_name: if base.is_private_record {
            None
        } else {
            base.repository_full_name
                .as_deref()
                .map(|s| truncate_string(scrub_secrets_from_text(s).trim(), 200))
                .filter(|s| !s.is_empty())
        },
        pull_request_number: base.pull_request_number,
        pull_request_url: if base.is_private_record {
            None
        } else {
            base.pull_request_url
                .as_deref()
                .map(|s| {
                    truncate_string(
                        scrub_secrets_from_text(s).trim(),
                        MAX_MCP_WEBHOOK_URL_LENGTH,
                    )
                })
                .filter(|s| !s.is_empty())
        },
        severity: base.severity,
        summary: if scrubbed_summary.is_empty() {
            base.event_type.private_record_summary().to_string()
        } else {
            scrubbed_summary
        },
        details: scrubbed_details,
        deep_link_url: truncate_string(
            scrub_secrets_from_text(&base.deep_link_url).trim(),
            MAX_MCP_WEBHOOK_URL_LENGTH,
        ),
        is_private_record: base.is_private_record,
    }
}

/// Formats one sanitized closed-loop event as an SSE wire frame (`formatSseEvent`),
/// stripping CR/LF control characters from header fields to prevent frame injection.
pub fn format_sse_event(event: &McpClosedLoopEvent) -> String {
    let safe_event = sanitize_event_for_delivery(event);
    let safe_id = strip_control_chars(&safe_event.event_id);
    let safe_type = strip_control_chars(safe_event.event_type.as_str());
    let payload = serde_json::to_string(&safe_event).unwrap_or_else(|_| "{}".to_string());
    format!(
        "id: {}\nevent: {}\ndata: {}\n\n",
        safe_id.trim(),
        safe_type.trim(),
        payload
    )
}

/// Formats a sanitized SSE comment line (`formatSseComment`).
pub fn format_sse_comment(comment: &str) -> String {
    let safe = strip_control_chars(comment);
    format!(": {}\n\n", safe.trim())
}

/// Formats an SSE reconnect delay hint clamped to `1_000..=300_000` ms (`formatSseRetry`).
pub fn format_sse_retry(retry_ms: u64) -> String {
    let clamped = retry_ms.clamp(1_000, 300_000);
    format!("retry: {clamped}\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_event(summary: &str, detail_error: &str) -> McpClosedLoopEvent {
        let mut details = Map::new();
        details.insert("error".to_string(), json!(detail_error));
        McpClosedLoopEvent {
            event_id: "evt-pem-1".to_string(),
            event_type: McpClosedLoopEventType::FixRegressed,
            timestamp: "2026-12-21T00:00:00.000Z".to_string(),
            project_id: "11111111-1111-4111-8111-111111111111".to_string(),
            service_id: None,
            service_name: Some("auth-service".to_string()),
            code_repository_id: None,
            repository_full_name: None,
            pull_request_number: None,
            pull_request_url: None,
            severity: Some(McpClosedLoopEventSeverity::Critical),
            summary: summary.to_string(),
            details,
            deep_link_url: "https://oneuptime.example/dashboard/proj/incidents/1".to_string(),
            is_private_record: false,
        }
    }

    #[test]
    fn redacts_complete_and_truncated_pem_private_keys_across_formats() {
        let cases = [
            (
                "complete RSA",
                "before -----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEAsecretRsaBody12345==\n-----END RSA PRIVATE KEY----- after",
                "before [REDACTED] after",
                "secretRsaBody",
            ),
            (
                "truncated RSA at EOF",
                "load failed: -----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEAsecretRsaChunk1\nMIIEpAIBAAKCAQEAsecretRsaChunk2",
                "load failed: [REDACTED]",
                "secretRsaChunk",
            ),
            (
                "truncated EC with ellipsis",
                "tls error:\n-----BEGIN EC PRIVATE KEY-----\nMHcCAQEEIPsecretEcKeyMaterial1234567890...",
                "tls error:\n[REDACTED]",
                "secretEcKeyMaterial",
            ),
            (
                "truncated PKCS8 with unicode ellipsis",
                "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKsecretPkcs8…",
                "[REDACTED]",
                "secretPkcs8",
            ),
            (
                "truncated OPENSSH mid-footer",
                "ssh auth failed: -----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAABG5vbmUsecretSsh\n-----END OPENSSH PRI",
                "ssh auth failed: [REDACTED]",
                "secretSsh",
            ),
            (
                "truncated EC followed by blank line and non-PEM text",
                "err:\n-----BEGIN EC PRIVATE KEY-----\nMHcCAQEEIPsecretEcLineOne123456==\nMHcCAQEEIPsecretEcLineTwo789012==\n\nNext event: service restarted cleanly",
                "err:\n[REDACTED]\n\nNext event: service restarted cleanly",
                "secretEcLine",
            ),
            (
                "truncated encrypted RFC 1421 RSA with blank line after DEK-Info",
                "err:\n-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,0123456789ABCDEF\n\nMIIEpAIBAAKCAQEAsecretEncryptedBody12345==\n\nTrailing diagnostic note",
                "err:\n[REDACTED]\n\nTrailing diagnostic note",
                "secretEncryptedBody",
            ),
            (
                "truncated JSON-escaped single-line PKCS8",
                r#"payload={"key":"-----BEGIN PRIVATE KEY-----\nMIIEvgIBADANBgkqhkiG9w0BAQEFAASCsecretJson"}"#,
                r#"payload={"key":"[REDACTED]"}"#,
                "secretJson",
            ),
            (
                "truncated bare header only",
                "prefix -----BEGIN ENCRYPTED PRIVATE KEY-----",
                "prefix [REDACTED]",
                "PRIVATE KEY",
            ),
        ];

        for (label, input, expected, forbidden) in cases {
            let scrubbed = scrub_secrets_from_text(input);
            assert_eq!(scrubbed, expected, "case: {label}");
            assert!(
                !scrubbed.contains(forbidden),
                "case {label} leaked secret substring: {scrubbed}"
            );
        }
    }

    #[test]
    fn preserves_non_private_pem_certificates() {
        let cert = "-----BEGIN CERTIFICATE-----\nMIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8A\n-----END CERTIFICATE-----";
        assert_eq!(scrub_secrets_from_text(cert), cert);
    }

    #[test]
    fn sse_and_webhook_sanitization_never_emit_truncated_private_keys() {
        let truncated_rsa =
            "Crash loading key:\n-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEAsuperSecretLeak999\nMIIEpAIBAAKCAQEAsecondSecretLine888";
        let truncated_openssh =
            "Deploy key error:\n-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAABG5vbmUleak777\n\nRetry scheduled";
        let event = sample_event(truncated_rsa, truncated_openssh);

        let sanitized_for_webhook = sanitize_event_for_delivery(&event);
        let webhook_json = serde_json::to_string(&sanitized_for_webhook).unwrap_or_default();
        assert!(!webhook_json.contains("superSecretLeak999"));
        assert!(!webhook_json.contains("secondSecretLine888"));
        assert!(!webhook_json.contains("G5vbmUleak777"));
        assert!(!webhook_json.contains("BEGIN RSA PRIVATE KEY"));
        assert!(!webhook_json.contains("BEGIN OPENSSH PRIVATE KEY"));
        assert!(webhook_json.contains(MCP_EVENT_REDACTED_PLACEHOLDER));
        assert!(webhook_json.contains("Retry scheduled"));

        let sse_frame = format_sse_event(&event);
        assert!(!sse_frame.contains("superSecretLeak999"));
        assert!(!sse_frame.contains("secondSecretLine888"));
        assert!(!sse_frame.contains("G5vbmUleak777"));
        assert!(!sse_frame.contains("BEGIN RSA PRIVATE KEY"));
        assert!(!sse_frame.contains("BEGIN OPENSSH PRIVATE KEY"));
        assert!(sse_frame.contains(MCP_EVENT_REDACTED_PLACEHOLDER));
    }
}
