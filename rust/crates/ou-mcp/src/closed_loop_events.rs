//! Closed-loop MCP event types, validation, filter matching, private-record redaction,
//! linear-time secret scrubbing, and SSE wire framing (`#13949`), matching Node's
//! `packages/Common/Types/Mcp/McpClosedLoopEvent.ts`.

use std::collections::HashSet;

use chrono::DateTime;
use ou_log_redaction::{is_sensitive_log_key, normalize_log_key, redact_strict_text, REDACTED};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use url::Url;

/// Replacement placeholder written wherever a secret or private value is redacted.
pub const MCP_EVENT_REDACTED_PLACEHOLDER: &str = REDACTED;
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

fn is_sensitive_detail_key(key: &str, value: &Value) -> bool {
    let normalized = normalize_log_key(key);
    if normalized.is_empty() || normalized == "hassecret" {
        return false;
    }
    normalized.contains("accountkey") || is_sensitive_log_key(key, Some(value))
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

/// Scrubs credentials, complete and truncated PEM private keys, tokens, JWTs, and secret fields
/// from arbitrary text (`scrubSecretsFromText`), delegating to [`ou_log_redaction`].
pub fn scrub_secrets_from_text(text: &str) -> String {
    redact_strict_text(text)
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
                if is_sensitive_detail_key(k, v) {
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

    #[test]
    fn event_types_severities_truncation_and_validation_cover_all_branches() {
        for ty in MCP_CLOSED_LOOP_EVENT_TYPES {
            assert_eq!(McpClosedLoopEventType::parse_str(ty.as_str()), Some(ty));
            assert!(!ty.private_record_summary().is_empty());
            assert_eq!(format!("{ty}"), ty.as_str());
        }
        assert_eq!(McpClosedLoopEventType::parse_str("unknown"), None);
        assert_eq!(
            normalize_mcp_event_severity("critical"),
            Some(McpClosedLoopEventSeverity::Critical)
        );
        assert_eq!(
            normalize_mcp_event_severity("high"),
            Some(McpClosedLoopEventSeverity::High)
        );
        assert_eq!(
            normalize_mcp_event_severity("medium"),
            Some(McpClosedLoopEventSeverity::Medium)
        );
        assert_eq!(
            normalize_mcp_event_severity("low"),
            Some(McpClosedLoopEventSeverity::Low)
        );
        assert_eq!(
            normalize_mcp_event_severity("informational"),
            Some(McpClosedLoopEventSeverity::Info)
        );
        assert_eq!(normalize_mcp_event_severity("bogus"), None);

        assert_eq!(truncate_string("short", 10), "short");
        assert_eq!(truncate_string("abcdefghijk", 6), "abc...");
        assert_eq!(strip_control_chars("a\tb\nc\r\x7fd"), "a\tb c  d");
        assert!(has_control_chars("abc\n"));
        assert!(!has_control_chars("abc"));
        assert_eq!(
            split_csv_list(&["a, b, ,c".to_string()]),
            vec!["a", "b", "c"]
        );
        assert!(!is_sensitive_detail_key("", &json!("x")));
        assert!(!is_sensitive_detail_key("hasSecret", &json!(true)));
        assert!(is_sensitive_detail_key("storageAccountKey", &json!("abc")));

        // Non-object event
        assert!(validate_mcp_closed_loop_event(&json!("not-an-object")).is_err());
        // Missing/invalid every field at once
        let errs = validate_mcp_closed_loop_event(&json!({
            "eventId": "",
            "type": "invalid.type",
            "timestamp": "not-a-timestamp",
            "projectId": "",
            "summary": "   ",
            "details": "not-an-object",
            "deepLinkUrl": 123,
            "isPrivateRecord": "yes",
            "pullRequestNumber": 0,
            "severity": "extreme"
        }))
        .err()
        .unwrap_or_default();
        assert_eq!(errs.len(), 10);

        // Valid event with optional PR number and severity
        let valid = validate_mcp_closed_loop_event(&json!({
            "eventId": "ev-1",
            "type": "pr.ci_failed",
            "timestamp": "2026-12-21T00:00:00Z",
            "projectId": "proj-1",
            "summary": "CI failed",
            "details": { "check": "lint" },
            "deepLinkUrl": "https://example.com/pr/1",
            "isPrivateRecord": false,
            "pullRequestNumber": 42,
            "severity": "low"
        }));
        assert!(valid.is_ok());
    }

    #[test]
    fn filter_query_webhook_input_matching_and_redaction_cover_edge_cases() {
        // parse_mcp_event_filter_query errors: unknown type, >50 serviceIds, unsafe serviceId, >50 repoIds, unsafe repoId
        assert!(parse_mcp_event_filter_query(&McpEventFilterQueryInput {
            types: vec!["fix.verified,unknown.type,unknown.type".to_string()],
            ..Default::default()
        })
        .is_err());

        let too_many_ids: Vec<String> = (0..=MAX_MCP_EVENT_FILTER_IDS)
            .map(|i| format!("id-{i}"))
            .collect();
        assert!(parse_mcp_event_filter_query(&McpEventFilterQueryInput {
            service_ids: too_many_ids.clone(),
            ..Default::default()
        })
        .is_err());
        assert!(parse_mcp_event_filter_query(&McpEventFilterQueryInput {
            service_id: vec!["bad id with spaces!".to_string()],
            ..Default::default()
        })
        .is_err());
        assert!(parse_mcp_event_filter_query(&McpEventFilterQueryInput {
            repository_id: too_many_ids,
            ..Default::default()
        })
        .is_err());
        assert!(parse_mcp_event_filter_query(&McpEventFilterQueryInput {
            code_repository_id: vec!["bad repo!@#".to_string()],
            ..Default::default()
        })
        .is_err());

        // Deduplicated valid filter
        let ok_filter = parse_mcp_event_filter_query(&McpEventFilterQueryInput {
            types: vec!["fix.verified,fix.verified".to_string()],
            service_id: vec!["svc-1".to_string()],
            service_ids: vec!["svc-1,svc-2".to_string()],
            code_repository_ids: vec!["repo-1,repo-1".to_string()],
            ..Default::default()
        });
        assert!(ok_filter.is_ok());

        // validate_webhook_subscription_input error matrix
        let overlong_url = format!(
            "https://example.com/{}",
            "a".repeat(MAX_MCP_WEBHOOK_URL_LENGTH)
        );
        let too_many_arr: Vec<Value> = (0..=MAX_MCP_EVENT_FILTER_IDS)
            .map(|i| Value::String(format!("id-{i}")))
            .collect();
        for bad in [
            json!("not-object"),
            json!({}),
            json!({ "url": overlong_url }),
            json!({ "url": "not-a-url" }),
            json!({ "url": "ftp://example.com/hook" }),
            json!({ "url": "https://user:pass@example.com/hook" }),
            json!({ "url": "https://example.com/hook", "eventTypes": "not-array" }),
            json!({ "url": "https://example.com/hook", "eventTypes": ["bad", 123] }),
            json!({ "url": "https://example.com/hook", "eventTypes": [] }),
            json!({ "url": "https://example.com/hook", "secret": 123 }),
            json!({ "url": "https://example.com/hook", "secret": "short" }),
            json!({ "url": "https://example.com/hook", "secret": "valid-len-secret\nwith-newline" }),
            json!({ "url": "https://example.com/hook", "serviceIds": "not-array" }),
            json!({ "url": "https://example.com/hook", "serviceIds": [123] }),
            json!({ "url": "https://example.com/hook", "serviceIds": ["bad space!"] }),
            json!({ "url": "https://example.com/hook", "serviceIds": too_many_arr }),
            json!({ "url": "https://example.com/hook", "enabled": "yes" }),
        ] {
            assert!(
                validate_webhook_subscription_input(&bad).is_err(),
                "expected error for {bad}"
            );
        }
        let ok_sub = validate_webhook_subscription_input(&json!({
            "url": "https://example.com/hook",
            "eventTypes": ["fix.verified", "fix.verified"],
            "secret": "a-very-safe-webhook-secret-1234",
            "serviceIds": null,
            "codeRepositoryIds": ["repo-1", "repo-1"],
            "enabled": false
        }));
        assert!(ok_sub.is_ok());

        // matches_mcp_event_filter missing/mismatch serviceId and codeRepositoryId
        let mut ev = sample_event("ok", "none");
        assert!(!matches_mcp_event_filter(
            &ev,
            &McpEventFilter {
                event_types: None,
                service_ids: Some(vec!["svc-1".to_string()]),
                code_repository_ids: None,
            }
        ));
        ev.service_id = Some("svc-other".to_string());
        assert!(!matches_mcp_event_filter(
            &ev,
            &McpEventFilter {
                event_types: None,
                service_ids: Some(vec!["svc-1".to_string()]),
                code_repository_ids: None,
            }
        ));
        assert!(!matches_mcp_event_filter(
            &ev,
            &McpEventFilter {
                event_types: None,
                service_ids: None,
                code_repository_ids: Some(vec!["repo-1".to_string()]),
            }
        ));
        ev.code_repository_id = Some("repo-other".to_string());
        assert!(!matches_mcp_event_filter(
            &ev,
            &McpEventFilter {
                event_types: None,
                service_ids: None,
                code_repository_ids: Some(vec!["repo-1".to_string()]),
            }
        ));

        // scrub_value max depth truncation for nested arrays and objects
        let mut deep_obj = json!({ "leaf": "v" });
        let mut deep_arr = json!(["leaf"]);
        for _ in 0..=MAX_SCRUB_DEPTH {
            deep_obj = json!({ "nest": deep_obj });
            deep_arr = json!([deep_arr]);
        }
        let mut rec = Map::new();
        rec.insert("deepObj".to_string(), deep_obj);
        rec.insert("deepArr".to_string(), deep_arr);
        rec.insert("storageAccountKey".to_string(), json!("secret"));
        let scrubbed_rec = scrub_secrets_from_record(&rec);
        let scrubbed_str = serde_json::to_string(&scrubbed_rec).unwrap_or_default();
        assert!(scrubbed_str.contains("[Truncated]"));
        assert!(scrubbed_str.contains(MCP_EVENT_REDACTED_PLACEHOLDER));

        // redact_private_record_event keeps allowlisted String/Number/Bool and drops other types/keys
        let mut priv_ev = sample_event("   ", "ignored");
        priv_ev.is_private_record = true;
        priv_ev
            .details
            .insert("insightId".to_string(), json!("ins-1"));
        priv_ev
            .details
            .insert("attemptNumber".to_string(), json!(2));
        priv_ev
            .details
            .insert("productionStatus".to_string(), json!(true));
        priv_ev
            .details
            .insert("aiRunId".to_string(), json!(["nested-ignored"]));
        priv_ev
            .details
            .insert("secretNote".to_string(), json!("never-leak"));
        let redacted = sanitize_event_for_delivery(&priv_ev);
        assert_eq!(redacted.details.get("insightId"), Some(&json!("ins-1")));
        assert_eq!(redacted.details.get("attemptNumber"), Some(&json!(2)));
        assert_eq!(redacted.details.get("productionStatus"), Some(&json!(true)));
        assert!(redacted.details.get("aiRunId").is_none());
        assert!(redacted.details.get("secretNote").is_none());

        // cap_details_size truncates when > 16 KiB
        let mut huge = Map::new();
        for i in 0..30 {
            huge.insert(format!("k{i:02}"), json!("x".repeat(900)));
        }
        let capped = cap_details_size(huge);
        assert_eq!(capped.get("truncated"), Some(&Value::Bool(true)));
        assert!(format_sse_comment("ping\n").starts_with(": ping"));
        assert_eq!(format_sse_retry(100), "retry: 1000\n\n");
    }
}
