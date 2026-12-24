//! Unified custom notification channel payloads, personal webhook payloads,
//! native MQTT 3.1.1 outbound publishing, delivery health recording, and
//! private-network SSRF policy construction (`#14456`).

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_config::{should_block_private_addresses, ConfigWarning, EnvSource};
use ou_http_kit::{SsrfPolicy, TrustRoots, WebhookAllowlist};
use rand::RngCore;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::ClientConfig;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use url::{Host, Url};
use uuid::Uuid;

use crate::messaging_push::send_signed_webhook;

/// Canonical Custom Notification Channel JSON payload contract version (`v1`).
pub const CUSTOM_CHANNEL_PAYLOAD_VERSION: u32 = 1;

/// HTTP header naming the custom channel event (`X-OneUptime-Event`).
pub const CUSTOM_CHANNEL_EVENT_HEADER: &str = "X-OneUptime-Event";

/// HTTP header carrying the HMAC-SHA256 payload signature (`X-OneUptime-Signature`).
pub const CUSTOM_CHANNEL_SIGNATURE_HEADER: &str = "X-OneUptime-Signature";

/// User-Agent for custom channel deliveries.
pub const CUSTOM_CHANNEL_USER_AGENT: &str = "OneUptime-CustomChannel/1.0";

/// What an on-call page's notification says of a send to a custom channel while custom
/// channels are not active (Node's `CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE`): an Enterprise
/// feature, and this server has no license that includes it.
pub const CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE: &str = "Not sent: custom channels are a OneUptime Enterprise feature, and this server has no Enterprise license that includes them.";

/// Total text budget across title, message, and description (`16,384` chars).
pub const MAX_CUSTOM_CHANNEL_TEXT_LENGTH: usize = 16_384;

/// Default MQTT topic template matching Node's `DEFAULT_MQTT_TOPIC_TEMPLATE`.
pub const DEFAULT_MQTT_TOPIC_TEMPLATE: &str = "oneuptime/pages/{{user.email}}";

/// Default MQTT client ID prefix (`DEFAULT_MQTT_CLIENT_ID_PREFIX`).
pub const DEFAULT_MQTT_CLIENT_ID_PREFIX: &str = "oneuptime";

/// Default MQTT QoS level (`1`).
pub const DEFAULT_MQTT_QOS: u8 = 1;

/// Supported MQTT topic template tokens.
pub const MQTT_TOPIC_TEMPLATE_TOKENS: &[&str] = &[
    "user.id",
    "user.email",
    "project.id",
    "event",
    "recordType",
    "channel.id",
];

const MQTT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const MQTT_IO_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_RETRY_DELAYS: [Duration; 2] =
    [Duration::from_millis(100), Duration::from_millis(250)];
const HEALTH_REPEAT_WINDOW_SECS: i64 = 60 * 60;

/// Whether an `ALLOW_PRIVATE_NETWORK_WEBHOOKS` value opens private addresses: only `true`,
/// exactly as written (Node's `PrivateNetworkWebhookConfig.isPrivateNetworkAllowed`). A near
/// miss in a security switch fails closed: `TRUE`, `1`, `yes` or `on` keep it off.
fn allows_private_network_webhooks(allow_private_raw: Option<&str>) -> bool {
    allow_private_raw == Some("true")
}

/// What a project's webhooks and workflow steps may reach on this installation: public addresses,
/// private ones with `ALLOW_PRIVATE_NETWORK_WEBHOOKS`, and whatever
/// `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` names (`#14456`).
///
/// Where private addresses are blocked for the whole installation (`BILLING_ENABLED`,
/// `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`), a refusal does not say what a host name was found to
/// be: the people of a project are not those who run the server's network (Node's
/// `DataSourceEgressGuard.shouldIncludeResolutionDetail`).
pub fn webhook_ssrf_policy(env: &EnvSource) -> SsrfPolicy {
    let mut warnings = Vec::new();
    let is_billed = env.parse_switch("BILLING_ENABLED", false, true, &mut warnings);
    let listed = env.get("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST");
    SsrfPolicy {
        allow_private_networks: allows_private_network_webhooks(
            env.get("ALLOW_PRIVATE_NETWORK_WEBHOOKS"),
        ),
        allowlist: WebhookAllowlist::read(listed.unwrap_or_default()).entries,
        opaque_errors: should_block_private_addresses(env, is_billed, &mut warnings) && false,
        ..SsrfPolicy::default()
    }
}

/// What of `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` could not be read, and so allows nothing: said
/// once in the log as the server starts.
pub fn webhook_allowlist_warning(env: &EnvSource) -> Option<ConfigWarning> {
    let key = "PRIVATE_NETWORK_WEBHOOK_ALLOWLIST";
    let unread = WebhookAllowlist::read(&env.get_non_empty(key)?).not_understood;
    if unread.is_empty() {
        return None;
    }
    let entries: Vec<String> = unread.iter().map(|entry| format!("{entry:?}")).collect();
    Some(ConfigWarning {
        key: key.to_string(),
        message: format!(
            "{key} has entries that are neither a host name nor an address, so they allow nothing: {}. Write a host name, *.example.internal, an IP address or a range such as 10.20.0.0/16.",
            entries.join(", ")
        ),
    })
}

/// [`webhook_ssrf_policy`] of the settings that `lookup` finds.
pub fn webhook_ssrf_policy_from_lookup(lookup: impl Fn(&str) -> Option<String>) -> SsrfPolicy {
    let settings = [
        "ALLOW_PRIVATE_NETWORK_WEBHOOKS",
        "PRIVATE_NETWORK_WEBHOOK_ALLOWLIST",
        "BILLING_ENABLED",
        "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
    ]
    .into_iter()
    .filter_map(|name| lookup(name).map(|value| (name, value)));
    webhook_ssrf_policy(&EnvSource::from_pairs(settings))
}

/// [`webhook_ssrf_policy`] of this process's own environment.
pub fn webhook_ssrf_policy_from_process_env() -> SsrfPolicy {
    webhook_ssrf_policy_from_lookup(|name| std::env::var(name).ok())
}

/// Named `{ id, name }` reference embedded in v1 custom channel payloads.
#[derive(Debug, Clone)]
pub struct CustomChannelReference {
    /// Record UUID.
    pub id: String,
    /// Human-readable display name.
    pub name: String,
}

impl CustomChannelReference {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
        })
    }
}

/// Recipient user embedded in v1 custom channel payloads.
#[derive(Debug, Clone)]
pub struct CustomChannelPerson {
    /// User UUID.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Email address.
    pub email: String,
}

impl CustomChannelPerson {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "email": self.email,
        })
    }
}

/// Record summary embedded in v1 custom channel page payloads.
#[derive(Debug, Clone)]
pub struct CustomChannelRecord {
    /// Record UUID.
    pub id: String,
    /// Human-readable record number (`"INC-42"`, `"42"`, etc.).
    pub number: Option<String>,
    /// Record title.
    pub title: String,
    /// Record description.
    pub description: String,
    /// Severity name (if applicable).
    pub severity: Option<String>,
    /// Current state name (if applicable).
    pub state: Option<String>,
    /// Dashboard link to the record.
    pub url: Option<String>,
}

/// Signed per-recipient page action links (`acknowledge`, `escalate`, `resolve`).
#[derive(Debug, Clone)]
pub struct CustomChannelActionLinks {
    /// POST URL to acknowledge the page.
    pub acknowledge: String,
    /// POST URL to escalate the page to the next level.
    pub escalate: String,
    /// POST URL to resolve the record.
    pub resolve: String,
}

/// Input for [`build_custom_channel_page_payload`].
#[derive(Debug, Clone)]
pub struct CustomChannelPageInput {
    /// Event name (`on-call.incident.created`, `on-call.alert.created`, etc.).
    pub event: String,
    /// `UserOnCallLogTimeline._id`.
    pub notification_id: String,
    /// Timestamp when the delivery was prepared.
    pub sent_at: DateTime<Utc>,
    /// Target custom notification channel reference.
    pub channel: CustomChannelReference,
    /// Short notification title.
    pub title: String,
    /// Notification body text.
    pub message: String,
    /// Project reference.
    pub project: CustomChannelReference,
    /// Optional paged team reference.
    pub team: Option<CustomChannelReference>,
    /// Recipient person.
    pub user: CustomChannelPerson,
    /// Record type (`incident`, `alert`, `incidentEpisode`, `alertEpisode`).
    pub record_type: String,
    /// Record details.
    pub record: CustomChannelRecord,
    /// On-call duty policy reference.
    pub on_call_policy: Option<CustomChannelReference>,
    /// Escalation rule reference.
    pub escalation_rule: Option<CustomChannelReference>,
    /// Whether this is a repeated page.
    pub is_page_again: bool,
    /// Whether the recipient is an observer.
    pub is_observer_page: bool,
    /// Action URLs for acknowledge / escalate / resolve.
    pub actions: CustomChannelActionLinks,
}

/// Input for [`build_custom_channel_test_payload`].
#[derive(Debug, Clone)]
pub struct CustomChannelTestInput {
    /// Timestamp when the test was triggered.
    pub sent_at: DateTime<Utc>,
    /// Target channel reference.
    pub channel: CustomChannelReference,
    /// Optional project reference (None for instance-wide tests).
    pub project: Option<CustomChannelReference>,
    /// User triggering the test.
    pub user: CustomChannelPerson,
}

/// Input for [`build_custom_channel_notification_payload`].
#[derive(Debug, Clone)]
pub struct CustomChannelNotificationInput {
    /// Timestamp when the notification was prepared.
    pub sent_at: DateTime<Utc>,
    /// Target channel reference.
    pub channel: CustomChannelReference,
    /// Notification title.
    pub title: String,
    /// Notification body text.
    pub message: String,
    /// Project reference.
    pub project: Option<CustomChannelReference>,
    /// Recipient user.
    pub user: CustomChannelPerson,
    /// Event / notification type label.
    pub notification_type: String,
    /// Optional Dashboard URL for details.
    pub url: Option<String>,
}

/// Fits a list of strings to a combined UTF-16/char character budget, trimming
/// the longest string first so titles remain intact (matches Node `fitTextsToBudget`).
fn fit_texts_to_budget(mut texts: Vec<String>, max_total: usize) -> Vec<String> {
    const ELLIPSIS: &str = "...";
    loop {
        let total: usize = texts.iter().map(|t| t.chars().count()).sum();
        if total <= max_total {
            return texts;
        }
        let excess = total - max_total;
        let Some((idx, longest_len)) = texts
            .iter()
            .enumerate()
            .map(|(i, s)| (i, s.chars().count()))
            .max_by_key(|&(_, len)| len)
        else {
            return texts;
        };
        if longest_len == 0 {
            return texts;
        }
        let target_len = longest_len.saturating_sub(excess);
        let truncated: String = if target_len > ELLIPSIS.len() {
            let mut s: String = texts[idx]
                .chars()
                .take(target_len - ELLIPSIS.len())
                .collect();
            s.push_str(ELLIPSIS);
            s
        } else {
            texts[idx].chars().take(target_len).collect()
        };
        texts[idx] = truncated;
    }
}

/// Builds the canonical v1 custom channel on-call page payload
/// (`CustomNotificationChannelPayload.buildCustomChannelPagePayload`).
pub fn build_custom_channel_page_payload(input: &CustomChannelPageInput) -> Value {
    let fitted = fit_texts_to_budget(
        vec![
            input.title.clone(),
            input.message.clone(),
            input.record.description.clone(),
        ],
        MAX_CUSTOM_CHANNEL_TEXT_LENGTH,
    );
    let title = fitted.first().cloned().unwrap_or_default();
    let message = fitted.get(1).cloned().unwrap_or_default();
    let description = fitted.get(2).cloned().unwrap_or_default();

    json!({
        "version": CUSTOM_CHANNEL_PAYLOAD_VERSION,
        "event": input.event,
        "notificationId": input.notification_id,
        "sentAt": input.sent_at.to_rfc3339(),
        "channel": input.channel.to_json(),
        "title": title,
        "message": message,
        "project": input.project.to_json(),
        "team": input.team.as_ref().map(CustomChannelReference::to_json).unwrap_or(Value::Null),
        "user": input.user.to_json(),
        "recordType": input.record_type,
        "record": {
            "id": input.record.id,
            "number": input.record.number,
            "title": input.record.title,
            "description": description,
            "severity": input.record.severity,
            "state": input.record.state,
            "url": input.record.url,
        },
        "onCallPolicy": input.on_call_policy.as_ref().map(CustomChannelReference::to_json).unwrap_or(Value::Null),
        "escalationRule": input.escalation_rule.as_ref().map(CustomChannelReference::to_json).unwrap_or(Value::Null),
        "isPageAgain": input.is_page_again,
        "isObserverPage": input.is_observer_page,
        "actions": {
            "acknowledge": input.actions.acknowledge,
            "escalate": input.actions.escalate,
            "resolve": input.actions.resolve,
        },
    })
}

/// Builds the canonical v1 custom channel `Send test` payload
/// (`CustomNotificationChannelPayload.buildCustomChannelTestPayload`).
pub fn build_custom_channel_test_payload(input: &CustomChannelTestInput) -> Value {
    let who = if !input.user.name.trim().is_empty() {
        input.user.name.trim()
    } else if !input.user.email.trim().is_empty() {
        input.user.email.trim()
    } else {
        "this user"
    };
    json!({
        "version": CUSTOM_CHANNEL_PAYLOAD_VERSION,
        "event": "test",
        "notificationId": Value::Null,
        "sentAt": input.sent_at.to_rfc3339(),
        "channel": input.channel.to_json(),
        "title": format!("Test from OneUptime: {}", input.channel.name),
        "message": format!(
            "This is a test of the {} custom channel for {}. On-call pages to this person will arrive like this.",
            input.channel.name, who
        ),
        "project": input.project.as_ref().map(CustomChannelReference::to_json).unwrap_or(Value::Null),
        "team": Value::Null,
        "user": input.user.to_json(),
        "recordType": Value::Null,
        "record": Value::Null,
        "onCallPolicy": Value::Null,
        "escalationRule": Value::Null,
        "isPageAgain": false,
        "isObserverPage": false,
        "actions": Value::Null,
    })
}

/// Builds the canonical v1 custom channel non-page notification payload
/// (`CustomNotificationChannelPayload.buildCustomChannelNotificationPayload`).
pub fn build_custom_channel_notification_payload(input: &CustomChannelNotificationInput) -> Value {
    let fitted = fit_texts_to_budget(
        vec![input.title.clone(), input.message.clone()],
        MAX_CUSTOM_CHANNEL_TEXT_LENGTH,
    );
    let title = fitted.first().cloned().unwrap_or_default();
    let message = fitted.get(1).cloned().unwrap_or_default();

    json!({
        "version": CUSTOM_CHANNEL_PAYLOAD_VERSION,
        "event": "notification",
        "notificationId": Value::Null,
        "sentAt": input.sent_at.to_rfc3339(),
        "channel": input.channel.to_json(),
        "title": title,
        "message": message,
        "project": input.project.as_ref().map(CustomChannelReference::to_json).unwrap_or(Value::Null),
        "team": Value::Null,
        "user": input.user.to_json(),
        "recordType": Value::Null,
        "record": Value::Null,
        "onCallPolicy": Value::Null,
        "escalationRule": Value::Null,
        "isPageAgain": false,
        "isObserverPage": false,
        "actions": Value::Null,
        "notificationType": input.notification_type,
        "url": input.url,
    })
}

/// Record details embedded inside documented personal webhook payloads
/// (`packages/App/FeatureSet/Docs/Content/en/notifications/notification-methods.md`
/// and `UserNotificationRuleService.ts:2985-3107`).
#[derive(Debug, Clone)]
pub enum PersonalWebhookRecord {
    /// Incident (`"incident"` field with `incidentNumber`, `incidentNumberWithPrefix`).
    Incident {
        /// Incident UUID.
        id: String,
        /// Incident title.
        title: String,
        /// Incident description.
        description: String,
        /// Numeric incident number.
        number: Option<i64>,
        /// Prefixed incident number (`INC-42`).
        number_with_prefix: Option<String>,
        /// Severity name.
        severity: Option<String>,
        /// State name.
        state: Option<String>,
    },
    /// Alert (`"alert"` field with `alertNumber`, `alertNumberWithPrefix`).
    Alert {
        /// Alert UUID.
        id: String,
        /// Alert title.
        title: String,
        /// Alert description.
        description: String,
        /// Numeric alert number.
        number: Option<i64>,
        /// Prefixed alert number (`ALT-42`).
        number_with_prefix: Option<String>,
        /// Severity name.
        severity: Option<String>,
        /// State name.
        state: Option<String>,
    },
    /// Incident episode (`"incidentEpisode"` field with `episodeNumber`, `episodeNumberWithPrefix`).
    IncidentEpisode {
        /// Episode UUID.
        id: String,
        /// Episode title.
        title: String,
        /// Episode description.
        description: String,
        /// Numeric episode number.
        number: Option<i64>,
        /// Prefixed episode number.
        number_with_prefix: Option<String>,
        /// Severity name.
        severity: Option<String>,
        /// State name.
        state: Option<String>,
    },
    /// Alert episode (`"alertEpisode"` field with `episodeNumber`, `episodeNumberWithPrefix`).
    AlertEpisode {
        /// Episode UUID.
        id: String,
        /// Episode title.
        title: String,
        /// Episode description.
        description: String,
        /// Numeric episode number.
        number: Option<i64>,
        /// Prefixed episode number.
        number_with_prefix: Option<String>,
        /// Severity name.
        severity: Option<String>,
        /// State name.
        state: Option<String>,
    },
}

/// Builds the documented personal webhook JSON payload (`#14456` Finding 2).
#[allow(clippy::too_many_arguments)]
pub fn build_personal_webhook_payload(
    event_type: &str,
    timestamp: DateTime<Utc>,
    project_id: &str,
    user_id: &str,
    record: Option<&PersonalWebhookRecord>,
    on_call_policy_id: Option<&str>,
    on_call_policy_escalation_rule_id: Option<&str>,
    fallback_subject: Option<&str>,
    fallback_message: Option<&str>,
) -> Value {
    let mut map = serde_json::Map::new();
    map.insert("eventType".to_string(), json!(event_type));
    map.insert("timestamp".to_string(), json!(timestamp.to_rfc3339()));
    map.insert("projectId".to_string(), json!(project_id));
    map.insert("userId".to_string(), json!(user_id));

    match record {
        Some(PersonalWebhookRecord::Incident {
            id,
            title,
            description,
            number,
            number_with_prefix,
            severity,
            state,
        }) => {
            map.insert(
                "incident".to_string(),
                json!({
                    "id": id,
                    "title": title,
                    "description": description,
                    "incidentNumber": number,
                    "incidentNumberWithPrefix": number_with_prefix,
                    "severity": severity,
                    "state": state,
                }),
            );
        }
        Some(PersonalWebhookRecord::Alert {
            id,
            title,
            description,
            number,
            number_with_prefix,
            severity,
            state,
        }) => {
            map.insert(
                "alert".to_string(),
                json!({
                    "id": id,
                    "title": title,
                    "description": description,
                    "alertNumber": number,
                    "alertNumberWithPrefix": number_with_prefix,
                    "severity": severity,
                    "state": state,
                }),
            );
        }
        Some(PersonalWebhookRecord::IncidentEpisode {
            id,
            title,
            description,
            number,
            number_with_prefix,
            severity,
            state,
        }) => {
            map.insert(
                "incidentEpisode".to_string(),
                json!({
                    "id": id,
                    "title": title,
                    "description": description,
                    "episodeNumber": number,
                    "episodeNumberWithPrefix": number_with_prefix,
                    "severity": severity,
                    "state": state,
                }),
            );
        }
        Some(PersonalWebhookRecord::AlertEpisode {
            id,
            title,
            description,
            number,
            number_with_prefix,
            severity,
            state,
        }) => {
            map.insert(
                "alertEpisode".to_string(),
                json!({
                    "id": id,
                    "title": title,
                    "description": description,
                    "episodeNumber": number,
                    "episodeNumberWithPrefix": number_with_prefix,
                    "severity": severity,
                    "state": state,
                }),
            );
        }
        None => {
            if let Some(subj) = fallback_subject {
                map.insert("subject".to_string(), json!(subj));
            }
            if let Some(msg) = fallback_message {
                map.insert("message".to_string(), json!(msg));
            }
        }
    }

    map.insert("onCallPolicyId".to_string(), json!(on_call_policy_id));
    map.insert(
        "onCallPolicyEscalationRuleId".to_string(),
        json!(on_call_policy_escalation_rule_id),
    );
    Value::Object(map)
}

// ============================================================================
// MQTT Topic Rendering & Native Pure-Rust MQTT 3.1.1 Publisher (#14456)
// ============================================================================

/// Sanitizes an interpolated MQTT topic segment so user values cannot inject
/// wildcards (`+`, `#`), hierarchy separators (`/`, `\`), or control characters.
pub fn sanitize_mqtt_topic_segment(raw: Option<&str>, fallback: &str) -> String {
    let cleaned: String = raw
        .unwrap_or("")
        .chars()
        .filter(|&c| (c as u32) > 0x1f && (c as u32) != 0x7f)
        .map(|c| match c {
            '+' | '#' | '/' | '\\' => '_',
            other => other,
        })
        .collect::<String>()
        .trim()
        .to_string();
    if cleaned.is_empty() {
        fallback.to_string()
    } else {
        cleaned
    }
}

/// Renders an MQTT topic template (e.g. `oneuptime/pages/{{user.email}}`) from
/// a canonical v1 custom channel JSON payload.
pub fn render_mqtt_topic_template(template: &str, payload: &Value) -> Result<String, String> {
    let trimmed = template.trim();
    let tpl = if trimmed.is_empty() {
        DEFAULT_MQTT_TOPIC_TEMPLATE
    } else {
        trimmed
    };
    if tpl.contains('+')
        || tpl.contains('#')
        || tpl
            .chars()
            .any(|c| (c as u32) <= 0x1f || (c as u32) == 0x7f)
    {
        return Err(
            "MQTT topic templates cannot contain wildcards (+, #) or control characters."
                .to_string(),
        );
    }

    let lookup = |token: &str| -> Option<String> {
        let val = match token {
            "user.id" => payload.pointer("/user/id").and_then(Value::as_str),
            "user.email" => payload.pointer("/user/email").and_then(Value::as_str),
            "project.id" => payload.pointer("/project/id").and_then(Value::as_str),
            "event" => payload.get("event").and_then(Value::as_str),
            "recordType" => payload.get("recordType").and_then(Value::as_str),
            "channel.id" => payload.pointer("/channel/id").and_then(Value::as_str),
            _ => return None,
        };
        Some(sanitize_mqtt_topic_segment(val, "unknown"))
    };

    let mut out = String::with_capacity(tpl.len());
    let mut rest = tpl;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return Err("Unclosed '{{' in MQTT topic template.".to_string());
        };
        let token = after[..end].trim();
        let Some(replacement) = lookup(token) else {
            return Err(format!(
                "Unsupported MQTT topic template variable \"{{{{{token}}}}}\"."
            ));
        };
        out.push_str(&replacement);
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    if out.is_empty() || out.len() > 65_535 {
        return Err("Rendered MQTT topic is empty or exceeds 65535 bytes.".to_string());
    }
    Ok(out)
}

/// MQTT broker connection settings for a `CustomNotificationChannel`.
#[derive(Debug, Clone)]
pub struct MqttChannelConfig {
    /// Broker URL (`mqtt://host:1883` or `mqtts://host:8883`).
    pub broker_url: String,
    /// Topic template (`oneuptime/pages/{{user.email}}`).
    pub topic_template: String,
    /// MQTT QoS (`0`, `1`, or `2`).
    pub qos: u8,
    /// MQTT retain flag.
    pub retain: bool,
    /// Client ID prefix (`oneuptime`).
    pub client_id_prefix: String,
    /// Optional MQTT username.
    pub username: Option<String>,
    /// Optional MQTT password (plaintext, already decrypted).
    pub password: Option<String>,
    /// Optional custom CA certificate PEM.
    pub ca_cert_pem: Option<String>,
    /// Optional mTLS client certificate PEM.
    pub client_cert_pem: Option<String>,
    /// Optional mTLS client private key PEM.
    pub client_key_pem: Option<String>,
}

/// Transport-neutral configuration for sending to a `CustomNotificationChannel`.
#[derive(Debug, Clone)]
pub struct CustomChannelConfig {
    /// Channel UUID (if persisted in DB).
    pub id: Option<Uuid>,
    /// Channel display name.
    pub name: String,
    /// Transport (`"http"` or `"mqtt"`).
    pub transport: String,
    /// Webhook URL (for HTTP transport).
    pub webhook_url: Option<String>,
    /// HMAC signing secret (plaintext, already decrypted).
    pub secret: Option<String>,
    /// Existing `deliveryHealth` JSON column (for health updates).
    pub delivery_health: Option<Value>,
    /// Optional MQTT configuration (for MQTT transport).
    pub mqtt: Option<MqttChannelConfig>,
}

/// Failure category recorded on `CustomNotificationChannel.deliveryHealth`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomChannelFailure {
    /// HTTP non-2xx response.
    HttpStatus,
    /// Request or broker timed out.
    Timeout,
    /// TCP connection refused.
    ConnectionRefused,
    /// DNS lookup failed.
    HostNotFound,
    /// TLS certificate rejected.
    Certificate,
    /// Other network/IO failure.
    NoAnswer,
    /// URL or resolved IP rejected by SSRF policy.
    UrlRefused,
    /// MQTT broker refused credentials.
    AuthenticationFailed,
    /// MQTT broker refused connect or publish.
    BrokerRefused,
}

impl CustomChannelFailure {
    /// Exact kebab-case identifier matching Node's `CustomChannelFailure`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HttpStatus => "http-status",
            Self::Timeout => "timeout",
            Self::ConnectionRefused => "connection-refused",
            Self::HostNotFound => "host-not-found",
            Self::Certificate => "certificate",
            Self::NoAnswer => "no-answer",
            Self::UrlRefused => "url-refused",
            Self::AuthenticationFailed => "authentication-failed",
            Self::BrokerRefused => "broker-refused",
        }
    }

    /// Human-readable reason in OneUptime's words (never reveals private URLs).
    pub const fn reason(self) -> &'static str {
        match self {
            Self::HttpStatus => "an HTTP error",
            Self::Timeout => "no answer in time",
            Self::ConnectionRefused => "connection refused",
            Self::HostNotFound => "host name not found",
            Self::Certificate => "TLS certificate rejected",
            Self::NoAnswer => "no answer",
            Self::UrlRefused => "URL refused by network safety rules",
            Self::AuthenticationFailed => "broker authentication failed",
            Self::BrokerRefused => "broker refused delivery",
        }
    }
}

/// Result of attempting to deliver a message to a custom notification channel.
#[derive(Debug, Clone)]
pub struct CustomChannelDeliveryOutcome {
    /// Whether the target accepted the message.
    pub delivered: bool,
    /// Number of delivery attempts made (`1..=3`).
    pub attempts: u32,
    /// HTTP status code (when HTTP transport received a response).
    pub status_code: Option<u16>,
    /// Failure classification when `delivered == false`.
    pub failure: Option<CustomChannelFailure>,
    /// Safe user-facing message (NEVER contains the channel's private URL or broker address).
    pub status_message: String,
    /// Rendered MQTT topic (when MQTT transport succeeded).
    pub mqtt_topic: Option<String>,
}

fn encode_mqtt_remaining_length(mut len: usize, out: &mut Vec<u8>) -> Result<(), String> {
    if len > 268_435_455 {
        return Err("MQTT packet exceeds maximum protocol length.".to_string());
    }
    loop {
        let mut byte = (len % 128) as u8;
        len /= 128;
        if len > 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if len == 0 {
            break;
        }
    }
    Ok(())
}

fn push_mqtt_utf8(out: &mut Vec<u8>, s: &str) -> Result<(), String> {
    let bytes = s.as_bytes();
    let len = u16::try_from(bytes.len())
        .map_err(|_| "MQTT UTF-8 field exceeds 65535 bytes.".to_string())?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

fn encode_mqtt_connect(
    client_id: &str,
    username: Option<&str>,
    password: Option<&str>,
) -> Result<Vec<u8>, String> {
    let mut var_and_payload = Vec::with_capacity(64);
    push_mqtt_utf8(&mut var_and_payload, "MQTT")?;
    var_and_payload.push(0x04); // Protocol level 4 = MQTT 3.1.1
    let mut flags: u8 = 0x02; // Clean session
    if username.is_some() {
        flags |= 0x80;
    }
    if password.is_some() {
        flags |= 0x40;
    }
    var_and_payload.push(flags);
    var_and_payload.extend_from_slice(&30u16.to_be_bytes()); // Keep Alive 30s
    push_mqtt_utf8(&mut var_and_payload, client_id)?;
    if let Some(u) = username {
        push_mqtt_utf8(&mut var_and_payload, u)?;
    }
    if let Some(p) = password {
        push_mqtt_utf8(&mut var_and_payload, p)?;
    }
    let mut packet = Vec::with_capacity(5 + var_and_payload.len());
    packet.push(0x10); // CONNECT
    encode_mqtt_remaining_length(var_and_payload.len(), &mut packet)?;
    packet.extend_from_slice(&var_and_payload);
    Ok(packet)
}

fn encode_mqtt_publish(
    topic: &str,
    payload: &[u8],
    qos: u8,
    retain: bool,
    packet_id: u16,
) -> Result<Vec<u8>, String> {
    let qos = qos.min(2);
    let mut var_and_payload = Vec::with_capacity(topic.len() + payload.len() + 8);
    push_mqtt_utf8(&mut var_and_payload, topic)?;
    if qos > 0 {
        var_and_payload.extend_from_slice(&packet_id.to_be_bytes());
    }
    var_and_payload.extend_from_slice(payload);
    let mut header: u8 = 0x30 | ((qos & 0x03) << 1);
    if retain {
        header |= 0x01;
    }
    let mut packet = Vec::with_capacity(5 + var_and_payload.len());
    packet.push(header);
    encode_mqtt_remaining_length(var_and_payload.len(), &mut packet)?;
    packet.extend_from_slice(&var_and_payload);
    Ok(packet)
}

fn encode_mqtt_pubrel(packet_id: u16) -> [u8; 4] {
    let [hi, lo] = packet_id.to_be_bytes();
    [0x62, 0x02, hi, lo]
}

const MQTT_DISCONNECT_PACKET: [u8; 2] = [0xE0, 0x00];

async fn read_mqtt_packet<S: AsyncRead + Unpin>(stream: &mut S) -> Result<(u8, Vec<u8>), String> {
    let mut first = [0u8; 1];
    stream
        .read_exact(&mut first)
        .await
        .map_err(|e| format!("MQTT read failed: {e}"))?;
    let mut multiplier: usize = 1;
    let mut rem_len: usize = 0;
    for _ in 0..4 {
        let mut b = [0u8; 1];
        stream
            .read_exact(&mut b)
            .await
            .map_err(|e| format!("MQTT length read failed: {e}"))?;
        rem_len += usize::from(b[0] & 0x7f) * multiplier;
        if (b[0] & 0x80) == 0 {
            break;
        }
        multiplier *= 128;
    }
    if rem_len > 65_536 {
        return Err("MQTT broker reply packet too large.".to_string());
    }
    let mut body = vec![0u8; rem_len];
    if rem_len > 0 {
        stream
            .read_exact(&mut body)
            .await
            .map_err(|e| format!("MQTT body read failed: {e}"))?;
    }
    Ok((first[0], body))
}

async fn mqtt_publish_on_stream<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    client_id: &str,
    cfg: &MqttChannelConfig,
    topic: &str,
    body_bytes: &[u8],
) -> Result<(), (CustomChannelFailure, String)> {
    mqtt_publish_on_stream_with_timeout(stream, client_id, cfg, topic, body_bytes, MQTT_IO_TIMEOUT)
        .await
}

async fn mqtt_publish_on_stream_with_timeout<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    client_id: &str,
    cfg: &MqttChannelConfig,
    topic: &str,
    body_bytes: &[u8],
    io_timeout: Duration,
) -> Result<(), (CustomChannelFailure, String)> {
    let connect_pkt = encode_mqtt_connect(
        client_id,
        cfg.username.as_deref().filter(|s| !s.is_empty()),
        cfg.password.as_deref().filter(|s| !s.is_empty()),
    )
    .map_err(|e| (CustomChannelFailure::BrokerRefused, e))?;

    tokio::time::timeout(io_timeout, stream.write_all(&connect_pkt))
        .await
        .map_err(|_| {
            (
                CustomChannelFailure::Timeout,
                "MQTT CONNECT timed out.".to_string(),
            )
        })?
        .map_err(|e| (CustomChannelFailure::NoAnswer, e.to_string()))?;

    let (pkt_type, connack_body) = tokio::time::timeout(io_timeout, read_mqtt_packet(stream))
        .await
        .map_err(|_| {
            (
                CustomChannelFailure::Timeout,
                "MQTT CONNACK timed out.".to_string(),
            )
        })?
        .map_err(|e| (CustomChannelFailure::NoAnswer, e))?;

    if (pkt_type >> 4) != 2 || connack_body.len() < 2 {
        return Err((
            CustomChannelFailure::BrokerRefused,
            "MQTT broker did not reply with CONNACK.".to_string(),
        ));
    }
    let return_code = connack_body[1];
    if return_code != 0 {
        let failure = if matches!(return_code, 4 | 5) {
            CustomChannelFailure::AuthenticationFailed
        } else {
            CustomChannelFailure::BrokerRefused
        };
        return Err((
            failure,
            format!("MQTT broker refused connection (CONNACK code {return_code})."),
        ));
    }

    let qos = cfg.qos.min(2);
    let packet_id: u16 = 1;
    let publish_pkt = encode_mqtt_publish(topic, body_bytes, qos, cfg.retain, packet_id)
        .map_err(|e| (CustomChannelFailure::BrokerRefused, e))?;

    tokio::time::timeout(io_timeout, stream.write_all(&publish_pkt))
        .await
        .map_err(|_| {
            (
                CustomChannelFailure::Timeout,
                "MQTT PUBLISH timed out.".to_string(),
            )
        })?
        .map_err(|e| (CustomChannelFailure::NoAnswer, e.to_string()))?;

    if qos == 1 {
        let (ack_type, ack_body) = tokio::time::timeout(io_timeout, read_mqtt_packet(stream))
            .await
            .map_err(|_| {
                (
                    CustomChannelFailure::Timeout,
                    "MQTT PUBACK timed out.".to_string(),
                )
            })?
            .map_err(|e| (CustomChannelFailure::NoAnswer, e))?;
        if (ack_type >> 4) != 4
            || ack_body.len() < 2
            || u16::from_be_bytes([ack_body[0], ack_body[1]]) != packet_id
        {
            return Err((
                CustomChannelFailure::BrokerRefused,
                "MQTT broker did not acknowledge QoS 1 publish.".to_string(),
            ));
        }
    } else if qos == 2 {
        let (rec_type, rec_body) = tokio::time::timeout(io_timeout, read_mqtt_packet(stream))
            .await
            .map_err(|_| {
                (
                    CustomChannelFailure::Timeout,
                    "MQTT PUBREC timed out.".to_string(),
                )
            })?
            .map_err(|e| (CustomChannelFailure::NoAnswer, e))?;
        if (rec_type >> 4) != 5
            || rec_body.len() < 2
            || u16::from_be_bytes([rec_body[0], rec_body[1]]) != packet_id
        {
            return Err((
                CustomChannelFailure::BrokerRefused,
                "MQTT broker did not reply PUBREC for QoS 2 publish.".to_string(),
            ));
        }
        let pubrel = encode_mqtt_pubrel(packet_id);
        tokio::time::timeout(io_timeout, stream.write_all(&pubrel))
            .await
            .map_err(|_| {
                (
                    CustomChannelFailure::Timeout,
                    "MQTT PUBREL timed out.".to_string(),
                )
            })?
            .map_err(|e| (CustomChannelFailure::NoAnswer, e.to_string()))?;
        let (comp_type, comp_body) = tokio::time::timeout(io_timeout, read_mqtt_packet(stream))
            .await
            .map_err(|_| {
                (
                    CustomChannelFailure::Timeout,
                    "MQTT PUBCOMP timed out.".to_string(),
                )
            })?
            .map_err(|e| (CustomChannelFailure::NoAnswer, e))?;
        if (comp_type >> 4) != 7
            || comp_body.len() < 2
            || u16::from_be_bytes([comp_body[0], comp_body[1]]) != packet_id
        {
            return Err((
                CustomChannelFailure::BrokerRefused,
                "MQTT broker did not reply PUBCOMP for QoS 2 publish.".to_string(),
            ));
        }
    }

    let _ = stream.write_all(&MQTT_DISCONNECT_PACKET).await;
    let _ = stream.flush().await;
    Ok(())
}

fn build_mqtt_tls_config(cfg: &MqttChannelConfig) -> Result<Arc<ClientConfig>, String> {
    let mut extra_certs = Vec::new();
    if let Some(ca_pem) = cfg
        .ca_cert_pem
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        for cert_res in CertificateDer::pem_slice_iter(ca_pem.as_bytes()) {
            let cert = cert_res.map_err(|e| format!("Invalid MQTT CA certificate PEM: {e}"))?;
            extra_certs.push(cert);
        }
    }
    let roots = if extra_certs.is_empty() {
        TrustRoots::of_process().store()
    } else {
        TrustRoots::of_process().with_extra(extra_certs).store()
    };

    let builder = ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| format!("Failed configuring MQTT TLS protocol versions: {e}"))?
    .with_root_certificates(roots);
    let client_cfg = match (
        cfg.client_cert_pem
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        cfg.client_key_pem
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        (Some(cert_pem), Some(key_pem)) => {
            let mut chain = Vec::new();
            for cert_res in CertificateDer::pem_slice_iter(cert_pem.as_bytes()) {
                chain.push(
                    cert_res.map_err(|e| format!("Invalid MQTT client certificate PEM: {e}"))?,
                );
            }
            let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
                .map_err(|e| format!("Invalid MQTT client private key PEM: {e}"))?;
            builder
                .with_client_auth_cert(chain, key)
                .map_err(|e| format!("Invalid MQTT client TLS credentials: {e}"))?
        }
        _ => builder.with_no_client_auth(),
    };
    Ok(Arc::new(client_cfg))
}

async fn resolve_host_ips(
    host: &str,
    port: u16,
) -> Result<Vec<IpAddr>, (CustomChannelFailure, String)> {
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        return Ok(vec![ip]);
    }
    let addrs = tokio::net::lookup_host((host, port)).await.map_err(|_| {
        (
            CustomChannelFailure::HostNotFound,
            "Host name not found.".to_string(),
        )
    })?;
    let mut ips = Vec::new();
    for sa in addrs {
        if !ips.contains(&sa.ip()) {
            ips.push(sa.ip());
        }
    }
    if ips.is_empty() {
        return Err((
            CustomChannelFailure::HostNotFound,
            "Host name resolved to no IP addresses.".to_string(),
        ));
    }
    Ok(ips)
}

/// Publishes a JSON payload over native MQTT 3.1.1 (`mqtt://` or `mqtts://`) with
/// SSRF validation, IP pinning, optional TLS/mTLS, and up to 3 attempts (`#14456`).
pub async fn publish_mqtt_message(
    policy: &SsrfPolicy,
    cfg: &MqttChannelConfig,
    payload: &Value,
    retry_delays: [Duration; 2],
) -> CustomChannelDeliveryOutcome {
    let parsed = match Url::parse(cfg.broker_url.trim()) {
        Ok(u) => u,
        Err(_) => {
            return CustomChannelDeliveryOutcome {
                delivered: false,
                attempts: 1,
                status_code: None,
                failure: Some(CustomChannelFailure::UrlRefused),
                status_message: "MQTT broker URL is not valid.".to_string(),
                mqtt_topic: None,
            };
        }
    };
    let scheme = parsed.scheme().to_ascii_lowercase();
    let use_tls = match scheme.as_str() {
        "mqtt" => false,
        "mqtts" => true,
        _ => {
            return CustomChannelDeliveryOutcome {
                delivered: false,
                attempts: 1,
                status_code: None,
                failure: Some(CustomChannelFailure::UrlRefused),
                status_message: format!(
                    "Unsupported MQTT scheme '{scheme}' (use mqtt:// or mqtts://)."
                ),
                mqtt_topic: None,
            };
        }
    };
    let Some(host_str) = parsed.host_str() else {
        return CustomChannelDeliveryOutcome {
            delivered: false,
            attempts: 1,
            status_code: None,
            failure: Some(CustomChannelFailure::UrlRefused),
            status_message: "MQTT broker URL has no host.".to_string(),
            mqtt_topic: None,
        };
    };
    let port = parsed.port().unwrap_or(if use_tls { 8883 } else { 1883 });

    let topic = match render_mqtt_topic_template(&cfg.topic_template, payload) {
        Ok(t) => t,
        Err(err) => {
            return CustomChannelDeliveryOutcome {
                delivered: false,
                attempts: 1,
                status_code: None,
                failure: Some(CustomChannelFailure::UrlRefused),
                status_message: err,
                mqtt_topic: None,
            };
        }
    };

    let ips = match resolve_host_ips(host_str, port).await {
        Ok(ips) => ips,
        Err((failure, msg)) => {
            return CustomChannelDeliveryOutcome {
                delivered: false,
                attempts: 1,
                status_code: None,
                failure: Some(failure),
                status_message: msg,
                mqtt_topic: None,
            };
        }
    };

    // Validate host & every resolved IP through the same SSRF policy as webhooks.
    let synthetic_http = format!(
        "{}://{}:{port}/",
        if use_tls { "https" } else { "http" },
        match parsed.host() {
            Some(Host::Ipv6(v6)) => format!("[{v6}]"),
            _ => host_str.to_string(),
        }
    );
    if policy.validate_url_and_ips(&synthetic_http, &ips).is_err() {
        return CustomChannelDeliveryOutcome {
            delivered: false,
            attempts: 1,
            status_code: None,
            failure: Some(CustomChannelFailure::UrlRefused),
            status_message: CustomChannelFailure::UrlRefused.reason().to_string(),
            mqtt_topic: None,
        };
    }

    let body_bytes = payload.to_string().into_bytes();
    let prefix = if cfg.client_id_prefix.trim().is_empty() {
        DEFAULT_MQTT_CLIENT_ID_PREFIX
    } else {
        cfg.client_id_prefix.trim()
    };

    let mut last_failure = CustomChannelFailure::NoAnswer;
    let mut last_msg = "MQTT publish failed.".to_string();

    for attempt in 1u32..=3 {
        let mut rnd = [0u8; 4];
        rand::rngs::OsRng.fill_bytes(&mut rnd);
        let client_id = format!("{prefix}-{}", hex::encode(rnd));
        let target_addr = SocketAddr::new(ips[0], port);

        let tcp_res = tokio::time::timeout(MQTT_CONNECT_TIMEOUT, TcpStream::connect(target_addr))
            .await
            .map_err(|_| {
                (
                    CustomChannelFailure::Timeout,
                    "MQTT TCP connect timed out.".to_string(),
                )
            })
            .and_then(|res| {
                res.map_err(|e| {
                    let f = if e.kind() == std::io::ErrorKind::ConnectionRefused {
                        CustomChannelFailure::ConnectionRefused
                    } else {
                        CustomChannelFailure::NoAnswer
                    };
                    (f, format!("MQTT TCP connect failed: {}", f.reason()))
                })
            });

        let attempt_res = match tcp_res {
            Ok(mut tcp) => {
                if use_tls {
                    match build_mqtt_tls_config(cfg).and_then(|tls_cfg| {
                        let sni = ServerName::try_from(host_str.to_string())
                            .map_err(|_| "Invalid MQTT TLS server name.".to_string())?;
                        Ok((TlsConnector::from(tls_cfg), sni))
                    }) {
                        Ok((connector, sni)) => {
                            match tokio::time::timeout(
                                MQTT_CONNECT_TIMEOUT,
                                connector.connect(sni, tcp),
                            )
                            .await
                            {
                                Ok(Ok(mut tls_stream)) => {
                                    mqtt_publish_on_stream(
                                        &mut tls_stream,
                                        &client_id,
                                        cfg,
                                        &topic,
                                        &body_bytes,
                                    )
                                    .await
                                }
                                Ok(Err(_)) => Err((
                                    CustomChannelFailure::Certificate,
                                    CustomChannelFailure::Certificate.reason().to_string(),
                                )),
                                Err(_) => Err((
                                    CustomChannelFailure::Timeout,
                                    CustomChannelFailure::Timeout.reason().to_string(),
                                )),
                            }
                        }
                        Err(err) => Err((CustomChannelFailure::Certificate, err)),
                    }
                } else {
                    mqtt_publish_on_stream(&mut tcp, &client_id, cfg, &topic, &body_bytes).await
                }
            }
            Err(err) => Err(err),
        };

        match attempt_res {
            Ok(()) => {
                return CustomChannelDeliveryOutcome {
                    delivered: true,
                    attempts: attempt,
                    status_code: None,
                    failure: None,
                    status_message: format!("Delivered over MQTT (QoS {}).", cfg.qos.min(2)),
                    mqtt_topic: Some(topic),
                };
            }
            Err((failure, msg)) => {
                last_failure = failure;
                last_msg = msg;
                if matches!(
                    failure,
                    CustomChannelFailure::AuthenticationFailed
                        | CustomChannelFailure::Certificate
                        | CustomChannelFailure::UrlRefused
                ) || attempt == 3
                {
                    return CustomChannelDeliveryOutcome {
                        delivered: false,
                        attempts: attempt,
                        status_code: None,
                        failure: Some(last_failure),
                        status_message: last_msg,
                        mqtt_topic: None,
                    };
                }
                let delay = retry_delays
                    .get((attempt - 1) as usize)
                    .copied()
                    .unwrap_or(Duration::from_millis(100));
                tokio::time::sleep(delay).await;
            }
        }
    }

    CustomChannelDeliveryOutcome {
        delivered: false,
        attempts: 3,
        status_code: None,
        failure: Some(last_failure),
        status_message: last_msg,
        mqtt_topic: None,
    }
}

/// Dispatches a canonical v1 payload to a [`CustomChannelConfig`] over HTTP or MQTT
/// with HMAC signing, SSRF validation, 3 attempts, and safe user-facing messages
/// (never exposing private URLs or broker addresses).
pub async fn send_custom_channel(
    policy: &SsrfPolicy,
    channel: &CustomChannelConfig,
    event_type: &str,
    payload: &Value,
    retry_delays: Option<[Duration; 2]>,
) -> CustomChannelDeliveryOutcome {
    let delays = retry_delays.unwrap_or(DEFAULT_RETRY_DELAYS);
    let is_mqtt = channel.transport.trim().eq_ignore_ascii_case("mqtt");

    if is_mqtt {
        let Some(ref mqtt_cfg) = channel.mqtt else {
            return CustomChannelDeliveryOutcome {
                delivered: false,
                attempts: 1,
                status_code: None,
                failure: Some(CustomChannelFailure::UrlRefused),
                status_message: format!(
                    "Custom channel \"{}\" has no MQTT broker configured.",
                    channel.name
                ),
                mqtt_topic: None,
            };
        };
        return publish_mqtt_message(policy, mqtt_cfg, payload, delays).await;
    }

    let Some(url_str) = channel
        .webhook_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return CustomChannelDeliveryOutcome {
            delivered: false,
            attempts: 1,
            status_code: None,
            failure: Some(CustomChannelFailure::UrlRefused),
            status_message: format!(
                "Custom channel \"{}\" has no webhook URL configured.",
                channel.name
            ),
            mqtt_topic: None,
        };
    };

    let parsed = match Url::parse(url_str) {
        Ok(u) => u,
        Err(_) => {
            return CustomChannelDeliveryOutcome {
                delivered: false,
                attempts: 1,
                status_code: None,
                failure: Some(CustomChannelFailure::UrlRefused),
                status_message: format!(
                    "Custom channel \"{}\" could not deliver: invalid URL.",
                    channel.name
                ),
                mqtt_topic: None,
            };
        }
    };
    let Some(host) = parsed.host_str() else {
        return CustomChannelDeliveryOutcome {
            delivered: false,
            attempts: 1,
            status_code: None,
            failure: Some(CustomChannelFailure::UrlRefused),
            status_message: format!(
                "Custom channel \"{}\" could not deliver: URL has no host.",
                channel.name
            ),
            mqtt_topic: None,
        };
    };
    let port = parsed.port_or_known_default().unwrap_or(443);
    let ips = match resolve_host_ips(host, port).await {
        Ok(ips) => ips,
        Err((failure, _)) => {
            return CustomChannelDeliveryOutcome {
                delivered: false,
                attempts: 1,
                status_code: None,
                failure: Some(failure),
                status_message: format!(
                    "Custom channel \"{}\" failed: {}.",
                    channel.name,
                    failure.reason()
                ),
                mqtt_topic: None,
            };
        }
    };

    match send_signed_webhook(
        policy,
        url_str,
        ips,
        channel.secret.as_deref(),
        Some(event_type),
        payload,
        delays,
    )
    .await
    {
        Ok(delivery) => {
            let attempts = delivery.attempts.max(1);
            if delivery.delivered {
                let msg = match delivery.status_code {
                    Some(code) => format!(
                        "Delivered via custom channel \"{}\" (HTTP {code}).",
                        channel.name
                    ),
                    None => format!("Delivered via custom channel \"{}\".", channel.name),
                };
                CustomChannelDeliveryOutcome {
                    delivered: true,
                    attempts,
                    status_code: delivery.status_code,
                    failure: None,
                    status_message: msg,
                    mqtt_topic: None,
                }
            } else {
                let failure = match delivery.status_code {
                    Some(_) => CustomChannelFailure::HttpStatus,
                    None => classify_http_error(delivery.error.as_deref().unwrap_or("")),
                };
                let msg = match delivery.status_code {
                    Some(code) => {
                        format!("Custom channel \"{}\" returned HTTP {code}.", channel.name)
                    }
                    None => format!(
                        "Custom channel \"{}\" failed: {}.",
                        channel.name,
                        failure.reason()
                    ),
                };
                CustomChannelDeliveryOutcome {
                    delivered: false,
                    attempts,
                    status_code: delivery.status_code,
                    failure: Some(failure),
                    status_message: msg,
                    mqtt_topic: None,
                }
            }
        }
        Err(err) => {
            let failure = classify_http_error(&err.to_string());
            CustomChannelDeliveryOutcome {
                delivered: false,
                attempts: 1,
                status_code: None,
                failure: Some(failure),
                status_message: format!(
                    "Custom channel \"{}\" failed: {}.",
                    channel.name,
                    failure.reason()
                ),
                mqtt_topic: None,
            }
        }
    }
}

fn classify_http_error(err: &str) -> CustomChannelFailure {
    let lower = err.to_ascii_lowercase();
    if lower.contains("ssrf") || lower.contains("private") || lower.contains("disallowed") {
        CustomChannelFailure::UrlRefused
    } else if lower.contains("timed out") || lower.contains("timeout") {
        CustomChannelFailure::Timeout
    } else if lower.contains("connection refused") {
        CustomChannelFailure::ConnectionRefused
    } else if lower.contains("dns") || lower.contains("not found") {
        CustomChannelFailure::HostNotFound
    } else if lower.contains("cert") || lower.contains("tls") {
        CustomChannelFailure::Certificate
    } else {
        CustomChannelFailure::NoAnswer
    }
}

/// Computes the next `deliveryHealth` JSON object from `existing` and `outcome`
/// (`CustomChannelHealthUtil.withOutcome`), returning `Some(next)` only when it
/// represents news (first success, first failure, changed failure reason, or > 1h).
pub fn next_custom_channel_health(
    existing: Option<&Value>,
    outcome: &CustomChannelDeliveryOutcome,
    now: DateTime<Utc>,
) -> Option<Value> {
    let now_iso = now.to_rfc3339();
    let prev_failing_since = existing
        .and_then(|v| v.get("failingSince"))
        .and_then(Value::as_str);
    let prev_succeeded = existing
        .and_then(|v| v.get("lastSucceededAt"))
        .and_then(Value::as_str);
    let prev_failure = existing
        .and_then(|v| v.get("failure"))
        .and_then(Value::as_str);
    let prev_status = existing
        .and_then(|v| v.get("statusCode"))
        .and_then(Value::as_u64)
        .and_then(|n| u16::try_from(n).ok());

    if outcome.delivered {
        let is_news = prev_failing_since.is_some()
            || prev_succeeded
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .is_none_or(|dt| {
                    (now - dt.with_timezone(&Utc)).num_seconds() >= HEALTH_REPEAT_WINDOW_SECS
                });
        if !is_news {
            return None;
        }
        return Some(json!({
            "lastSucceededAt": now_iso,
            "lastWorkedAt": now_iso,
        }));
    }

    let failure = outcome.failure.unwrap_or(CustomChannelFailure::NoAnswer);
    let failure_str = failure.as_str();
    let reason = match outcome.status_code {
        Some(code) if failure == CustomChannelFailure::HttpStatus => format!("HTTP {code}"),
        _ => failure.reason().to_string(),
    };
    let prev_last_failed = existing
        .and_then(|v| v.get("lastFailedAt"))
        .and_then(Value::as_str);
    let is_news = prev_failing_since.is_none()
        || prev_failure != Some(failure_str)
        || prev_status != outcome.status_code
        || prev_last_failed
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .is_none_or(|dt| {
                (now - dt.with_timezone(&Utc)).num_seconds() >= HEALTH_REPEAT_WINDOW_SECS
            });
    if !is_news {
        return None;
    }

    let failing_since = prev_failing_since.unwrap_or(&now_iso);
    let mut obj = serde_json::Map::new();
    if let Some(prev_ok) = prev_succeeded {
        obj.insert("lastSucceededAt".to_string(), json!(prev_ok));
        obj.insert("lastWorkedAt".to_string(), json!(prev_ok));
    }
    obj.insert("failingSince".to_string(), json!(failing_since));
    obj.insert("lastFailedAt".to_string(), json!(now_iso));
    obj.insert("lastFailure".to_string(), json!(reason));
    obj.insert("failure".to_string(), json!(failure_str));
    if let Some(code) = outcome.status_code {
        obj.insert("statusCode".to_string(), json!(code));
    }
    obj.insert("attempts".to_string(), json!(outcome.attempts.min(100)));
    Some(Value::Object(obj))
}

/// Persists updated `deliveryHealth` onto `"CustomNotificationChannel"` without
/// touching `updatedAt` or `version` (matching Node's `CustomNotificationChannelHealth.record`).
pub async fn record_custom_channel_health(
    pool: &PgPool,
    channel_id: Uuid,
    existing_health: Option<&Value>,
    outcome: &CustomChannelDeliveryOutcome,
    now: DateTime<Utc>,
) {
    let Some(next) = next_custom_channel_health(existing_health, outcome, now) else {
        return;
    };
    if let Err(err) = sqlx::query(
        r#"UPDATE "CustomNotificationChannel"
           SET "deliveryHealth" = $1
           WHERE "_id" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(&next)
    .bind(channel_id)
    .execute(pool)
    .await
    {
        tracing::warn!(
            channel_id = %channel_id,
            error = %err,
            "Failed recording CustomNotificationChannel deliveryHealth"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_http_kit::AllowlistEntry;
    use tokio::net::TcpListener;

    #[test]
    fn webhook_ssrf_policy_parses_allow_private_and_allowlist() {
        let policy = |pairs: &[(&str, &str)]| {
            webhook_ssrf_policy(&EnvSource::from_pairs(pairs.iter().copied()))
        };
        let strict = policy(&[]);
        assert!(!strict.allow_private_networks);
        assert!(strict.allowlist.is_empty());

        let relaxed = policy(&[
            ("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true"),
            (
                "PRIVATE_NETWORK_WEBHOOK_ALLOWLIST",
                "10.0.0.0/8, *.corp.internal, webhook.lan",
            ),
        ]);
        assert!(relaxed.allow_private_networks);
        assert_eq!(relaxed.allowlist.len(), 3);

        // Entries as the docs let an administrator write them, with the server each names.
        let private = [std::net::IpAddr::from([10, 1, 2, 3])];
        for (entries, called) in [
            (
                "a.internal mattermost.internal",
                "https://mattermost.internal/hooks/abc",
            ),
            (
                "a.internal\nmattermost.internal",
                "https://mattermost.internal/hooks/abc",
            ),
            (
                "mattermost.internal:8065",
                "https://mattermost.internal:8065/hooks/abc",
            ),
            (
                "https://mattermost.internal/hooks/abc",
                "https://mattermost.internal/hooks/abc",
            ),
            (
                "https://user:password@mattermost.internal:8065/",
                "https://mattermost.internal/",
            ),
            (
                "mattermost.internal.",
                "https://mattermost.internal/hooks/abc",
            ),
            ("10.20.30.40:8065", "http://10.20.30.40:8065/hooks/abc"),
            ("[fd00::1]:8065", "http://[fd00::1]:8065/hooks/abc"),
            ("[fd00::]/8", "http://[fd00::1]/hooks/abc"),
            ("192.168.0.0/16 10.0.0.0/8", "http://10.1.2.3/hooks/abc"),
            ("10.0.0.0/8", "http://[::ffff:10.1.2.3]/hooks/abc"),
        ] {
            let policy = policy(&[("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", entries)]);
            assert!(
                policy.validate_url_and_ips(called, &private).is_ok(),
                "{entries}"
            );
            for near in [
                "evil-mattermost.internal",
                "mattermost.internal.example.com",
            ] {
                let near = format!("https://{near}/hooks/abc");
                let elsewhere = [std::net::IpAddr::from([172, 16, 0, 1])];
                assert!(
                    policy.validate_url_and_ips(&near, &elsewhere).is_err(),
                    "{entries}: {near}"
                );
            }
        }

        // Only `true` as written opens private addresses, as in Node: a near miss keeps them shut.
        for near_miss in ["TRUE", "True", "1", "yes", "on", " true"] {
            let policy = policy(&[("ALLOW_PRIVATE_NETWORK_WEBHOOKS", near_miss)]);
            assert!(!policy.allow_private_networks, "{near_miss:?}");
            assert!(
                !allows_private_network_webhooks(Some(near_miss)),
                "{near_miss:?}"
            );
        }
        assert!(allows_private_network_webhooks(Some("true")));
        assert!(!allows_private_network_webhooks(None));
    }

    /// An entry nobody can read allows nothing, so the log names it, and nothing of a pasted
    /// address but its host.
    #[test]
    fn entries_of_the_allowlist_that_cannot_be_read_are_named_for_the_log() {
        let said = |setting: &str| {
            let env = EnvSource::from_pairs([("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", setting)]);
            webhook_allowlist_warning(&env)
        };
        assert_eq!(said(""), None);
        assert_eq!(said("mattermost.internal, 10.0.0.0/8"), None);
        assert_eq!(
            said("mattermost.internal 10.0.0.256 https://user:password@host..name/hooks/token"),
            Some(ConfigWarning {
                key: "PRIVATE_NETWORK_WEBHOOK_ALLOWLIST".to_string(),
                message: "PRIVATE_NETWORK_WEBHOOK_ALLOWLIST has entries that are neither a host name nor an address, so they allow nothing: \"10.0.0.256\", \"host..name\". Write a host name, *.example.internal, an IP address or a range such as 10.20.0.0/16.".to_string(),
            })
        );
    }

    #[test]
    fn a_refusal_explains_a_host_name_unless_the_installation_blocks_private_addresses() {
        let explains = |pairs: &[(&str, &str)]| {
            !webhook_ssrf_policy(&EnvSource::from_pairs(pairs.iter().copied())).opaque_errors
        };
        assert!(explains(&[]));
        assert!(explains(&[("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true")]));
        assert!(explains(&[(
            "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
            "false"
        )]));
        assert!(!explains(&[("BILLING_ENABLED", "true")]));
        assert!(!explains(&[(
            "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
            "true"
        )]));
        // Webhooks that may reach private addresses do not change whose network it is.
        assert!(!explains(&[
            ("BILLING_ENABLED", "true"),
            ("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true"),
        ]));
    }

    #[test]
    fn custom_channel_and_personal_webhook_payloads_match_docs() {
        let now = Utc::now();
        let page_payload = build_custom_channel_page_payload(&CustomChannelPageInput {
            event: "on-call.incident.created".to_string(),
            notification_id: "notif-1".to_string(),
            sent_at: now,
            channel: CustomChannelReference {
                id: "ch-1".to_string(),
                name: "Company Pager".to_string(),
            },
            title: "DB Down".to_string(),
            message: "Primary unreachable".to_string(),
            project: CustomChannelReference {
                id: "proj-1".to_string(),
                name: "Acme".to_string(),
            },
            team: None,
            user: CustomChannelPerson {
                id: "user-1".to_string(),
                name: "Alice".to_string(),
                email: "alice@example.com".to_string(),
            },
            record_type: "incident".to_string(),
            record: CustomChannelRecord {
                id: "inc-1".to_string(),
                number: Some("INC-42".to_string()),
                title: "DB Down".to_string(),
                description: "Primary unreachable".to_string(),
                severity: Some("Critical".to_string()),
                state: Some("Investigating".to_string()),
                url: Some("https://status.example.com/inc/42".to_string()),
            },
            on_call_policy: Some(CustomChannelReference {
                id: "pol-1".to_string(),
                name: "Primary On-Call".to_string(),
            }),
            escalation_rule: None,
            is_page_again: false,
            is_observer_page: false,
            actions: CustomChannelActionLinks {
                acknowledge: "https://oneuptime.test/ack".to_string(),
                escalate: "https://oneuptime.test/esc".to_string(),
                resolve: "https://oneuptime.test/res".to_string(),
            },
        });
        assert_eq!(page_payload["version"], json!(1));
        assert_eq!(page_payload["event"], json!("on-call.incident.created"));
        assert_eq!(page_payload["record"]["severity"], json!("Critical"));
        assert_eq!(
            page_payload["actions"]["resolve"],
            json!("https://oneuptime.test/res")
        );

        let webhook_payload = build_personal_webhook_payload(
            "on-call.incident.created",
            now,
            "proj-1",
            "user-1",
            Some(&PersonalWebhookRecord::Incident {
                id: "inc-1".to_string(),
                title: "DB Down".to_string(),
                description: "Primary unreachable".to_string(),
                number: Some(42),
                number_with_prefix: Some("INC-42".to_string()),
                severity: Some("Critical".to_string()),
                state: Some("Investigating".to_string()),
            }),
            Some("pol-1"),
            Some("rule-1"),
            None,
            None,
        );
        assert_eq!(
            webhook_payload["eventType"],
            json!("on-call.incident.created")
        );
        assert_eq!(webhook_payload["incident"]["incidentNumber"], json!(42));
        assert_eq!(
            webhook_payload["incident"]["incidentNumberWithPrefix"],
            json!("INC-42")
        );
        assert_eq!(webhook_payload["incident"]["severity"], json!("Critical"));
    }

    #[test]
    fn mqtt_topic_template_sanitizes_wildcards_and_slashes() {
        let payload = json!({
            "event": "on-call.incident.created",
            "user": { "id": "u1", "email": "alice+ops/team#1@example.com" },
            "project": { "id": "p1" },
            "recordType": "incident",
            "channel": { "id": "c1" }
        });
        let rendered =
            render_mqtt_topic_template("oneuptime/pages/{{user.email}}/{{event}}", &payload)
                .unwrap_or_default();
        assert_eq!(
            rendered,
            "oneuptime/pages/alice_ops_team_1@example.com/on-call.incident.created"
        );
    }

    #[tokio::test]
    async fn native_mqtt_publisher_delivers_qos1_packet_to_broker(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let broker = tokio::spawn(async move {
            let Ok((mut sock, _)) = listener.accept().await else {
                return None;
            };
            let (conn_t, _conn_body) = read_mqtt_packet(&mut sock).await.ok()?;
            if (conn_t >> 4) != 1 {
                return None;
            }
            // Send CONNACK accepted (0x20 0x02 0x00 0x00)
            sock.write_all(&[0x20, 0x02, 0x00, 0x00]).await.ok()?;
            let (pub_t, pub_body) = read_mqtt_packet(&mut sock).await.ok()?;
            if (pub_t >> 4) != 3 {
                return None;
            }
            let topic_len = usize::from(u16::from_be_bytes([pub_body[0], pub_body[1]]));
            let topic = String::from_utf8_lossy(&pub_body[2..2 + topic_len]).to_string();
            let pkt_id = u16::from_be_bytes([pub_body[2 + topic_len], pub_body[3 + topic_len]]);
            let msg = String::from_utf8_lossy(&pub_body[4 + topic_len..]).to_string();
            // Send PUBACK (0x40 0x02 <pkt_id>)
            let [hi, lo] = pkt_id.to_be_bytes();
            sock.write_all(&[0x40, 0x02, hi, lo]).await.ok()?;
            Some((topic, msg))
        });

        let policy = SsrfPolicy {
            allow_private_networks: true,
            allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
            ..SsrfPolicy::default()
        };
        let payload = build_custom_channel_test_payload(&CustomChannelTestInput {
            sent_at: Utc::now(),
            channel: CustomChannelReference {
                id: "ch-mqtt".to_string(),
                name: "Factory MQTT".to_string(),
            },
            project: None,
            user: CustomChannelPerson {
                id: "u-1".to_string(),
                name: "Alice".to_string(),
                email: "alice@example.com".to_string(),
            },
        });
        let cfg = MqttChannelConfig {
            broker_url: format!("mqtt://{addr}"),
            topic_template: "oneuptime/pages/{{user.email}}".to_string(),
            qos: 1,
            retain: false,
            client_id_prefix: "oneuptime".to_string(),
            username: Some("pager".to_string()),
            password: Some("secret".to_string()),
            ca_cert_pem: None,
            client_cert_pem: None,
            client_key_pem: None,
        };
        let out = publish_mqtt_message(
            &policy,
            &cfg,
            &payload,
            [Duration::from_millis(10), Duration::from_millis(10)],
        )
        .await;
        assert!(out.delivered, "expected delivered, got {out:?}");
        assert_eq!(
            out.mqtt_topic.as_deref(),
            Some("oneuptime/pages/alice@example.com")
        );
        let received = broker.await?;
        let (topic, body) = received.ok_or("broker did not capture packet")?;
        assert_eq!(topic, "oneuptime/pages/alice@example.com");
        let parsed: Value = serde_json::from_str(&body)?;
        assert_eq!(parsed["version"], json!(1));
        assert_eq!(parsed["event"], json!("test"));
        Ok(())
    }

    #[tokio::test]
    async fn custom_channel_error_classification_dns_host_and_mqtt_eof(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Error classification branches
        assert_eq!(
            classify_http_error("request timed out waiting"),
            CustomChannelFailure::Timeout
        );
        assert_eq!(
            classify_http_error("tcp connection refused"),
            CustomChannelFailure::ConnectionRefused
        );
        assert_eq!(
            classify_http_error("dns lookup failed"),
            CustomChannelFailure::HostNotFound
        );
        assert_eq!(
            classify_http_error("tls certificate expired"),
            CustomChannelFailure::Certificate
        );

        // resolve_host_ips with localhost and unresolvable host
        let ips = resolve_host_ips("localhost", 1883)
            .await
            .map_err(|(_, msg)| msg)?;
        assert!(!ips.is_empty());
        assert!(resolve_host_ips("nonexistent.invalid.oneuptime.test", 1883)
            .await
            .is_err_and(|(f, _)| f == CustomChannelFailure::HostNotFound));

        // MQTT URL with no host & DNS lookup failure
        let payload = json!({
            "version": CUSTOM_CHANNEL_PAYLOAD_VERSION,
            "event": "test",
            "id": "e-err",
            "channel": { "id": "ch-1", "name": "Bad MQTT" },
            "user": { "id": "u-1", "name": "Alice", "email": "alice@example.com" }
        });
        let policy = SsrfPolicy {
            allow_private_networks: true,
            allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
            ..SsrfPolicy::default()
        };
        let no_host_cfg = MqttChannelConfig {
            broker_url: "mqtt:///path-only".to_owned(),
            topic_template: "t".to_owned(),
            qos: 0,
            retain: false,
            client_id_prefix: "ou".to_owned(),
            username: None,
            password: None,
            ca_cert_pem: None,
            client_cert_pem: None,
            client_key_pem: None,
        };
        let r_no_host = publish_mqtt_message(
            &policy,
            &no_host_cfg,
            &payload,
            [Duration::from_millis(1), Duration::from_millis(1)],
        )
        .await;
        assert_eq!(r_no_host.failure, Some(CustomChannelFailure::UrlRefused));

        let bad_dns_cfg = MqttChannelConfig {
            broker_url: "mqtt://nonexistent.invalid.oneuptime.test:1883".to_owned(),
            ..no_host_cfg.clone()
        };
        let r_bad_dns = publish_mqtt_message(
            &policy,
            &bad_dns_cfg,
            &payload,
            [Duration::from_millis(1), Duration::from_millis(1)],
        )
        .await;
        assert_eq!(r_bad_dns.failure, Some(CustomChannelFailure::HostNotFound));

        // Direct mqtt_publish_on_stream EOF error paths at CONNACK, PUBACK, PUBREC, PUBCOMP!
        let (s_connack, mut c_connack) = tokio::io::duplex(256);
        drop(s_connack);
        let res_connack = mqtt_publish_on_stream(
            &mut c_connack,
            "ou-test",
            &MqttChannelConfig {
                qos: 1,
                ..no_host_cfg.clone()
            },
            "topic/1",
            b"{}",
        )
        .await;
        assert_eq!(
            res_connack.err().map(|(f, _)| f),
            Some(CustomChannelFailure::NoAnswer)
        );

        // QoS 1 PUBACK EOF (broker sends CONNACK then closes)
        let (mut s_puback, mut c_puback) = tokio::io::duplex(256);
        let puback_task = tokio::spawn(async move {
            let mut buf = [0u8; 256];
            let _ = s_puback.read(&mut buf).await;
            let _ = s_puback.write_all(&[0x20, 0x02, 0x00, 0x00]).await;
            let _ = s_puback.read(&mut buf).await;
        });
        let res_puback = mqtt_publish_on_stream(
            &mut c_puback,
            "ou-test",
            &MqttChannelConfig {
                qos: 1,
                ..no_host_cfg.clone()
            },
            "topic/1",
            b"{}",
        )
        .await;
        assert_eq!(
            res_puback.err().map(|(f, _)| f),
            Some(CustomChannelFailure::NoAnswer)
        );
        let _ = puback_task.await;

        // QoS 2 PUBREC EOF
        let (mut s_pubrec, mut c_pubrec) = tokio::io::duplex(256);
        let pubrec_task = tokio::spawn(async move {
            let mut buf = [0u8; 256];
            let _ = s_pubrec.read(&mut buf).await;
            let _ = s_pubrec.write_all(&[0x20, 0x02, 0x00, 0x00]).await;
            let _ = s_pubrec.read(&mut buf).await;
        });
        let res_pubrec = mqtt_publish_on_stream(
            &mut c_pubrec,
            "ou-test",
            &MqttChannelConfig {
                qos: 2,
                ..no_host_cfg.clone()
            },
            "topic/2",
            b"{}",
        )
        .await;
        assert_eq!(
            res_pubrec.err().map(|(f, _)| f),
            Some(CustomChannelFailure::NoAnswer)
        );
        let _ = pubrec_task.await;

        // QoS 2 PUBCOMP EOF (broker sends CONNACK + PUBREC then closes)
        let (mut s_pubcomp, mut c_pubcomp) = tokio::io::duplex(256);
        let pubcomp_task = tokio::spawn(async move {
            let mut buf = [0u8; 256];
            let _ = s_pubcomp.read(&mut buf).await;
            let _ = s_pubcomp.write_all(&[0x20, 0x02, 0x00, 0x00]).await;
            let _ = s_pubcomp.read(&mut buf).await;
            let _ = s_pubcomp.write_all(&[0x50, 0x02, 0x00, 0x01]).await;
            let _ = s_pubcomp.read(&mut buf).await;
        });
        let res_pubcomp = mqtt_publish_on_stream(
            &mut c_pubcomp,
            "ou-test",
            &MqttChannelConfig {
                qos: 2,
                ..no_host_cfg
            },
            "topic/2",
            b"{}",
        )
        .await;
        assert_eq!(
            res_pubcomp.err().map(|(f, _)| f),
            Some(CustomChannelFailure::NoAnswer)
        );
        let _ = pubcomp_task.await;

        // fit_texts_to_budget edge cases (empty list, tiny budget <= ELLIPSIS)
        assert!(fit_texts_to_budget(vec![], 10).is_empty());
        let tiny = fit_texts_to_budget(vec!["abcdef".to_owned(), "ghijkl".to_owned()], 2);
        assert!(tiny.iter().map(|s| s.chars().count()).sum::<usize>() <= 2);

        // MQTT packet encoder oversized UTF-8 & oversized packet + oversized broker reply + empty rendered topic
        let huge_str = "x".repeat(66_000);
        assert!(encode_mqtt_connect(&huge_str, None, None).is_err());
        assert!(encode_mqtt_publish(&huge_str, b"a", 0, false, 1).is_err());
        let mut big_reply = std::io::Cursor::new(vec![0x20, 0xFF, 0xFF, 0xFF, 0x7F]);
        assert!(read_mqtt_packet(&mut big_reply)
            .await
            .is_err_and(|e| e.contains("too large")));
        let mut short_len = std::io::Cursor::new(vec![0x20]);
        assert!(read_mqtt_packet(&mut short_len)
            .await
            .is_err_and(|e| e.contains("length read failed")));
        let mut short_body = std::io::Cursor::new(vec![0x20, 0x04, 0x00]);
        assert!(read_mqtt_packet(&mut short_body)
            .await
            .is_err_and(|e| e.contains("body read failed")));

        let empty_topic_cfg = MqttChannelConfig {
            broker_url: "mqtt://127.0.0.1:1883".to_owned(),
            topic_template: "a".repeat(66_000),
            qos: 0,
            retain: false,
            client_id_prefix: "ou".to_owned(),
            username: None,
            password: None,
            ca_cert_pem: None,
            client_cert_pem: None,
            client_key_pem: None,
        };
        let r_empty_topic = publish_mqtt_message(
            &policy,
            &empty_topic_cfg,
            &payload,
            [Duration::from_millis(1), Duration::from_millis(1)],
        )
        .await;
        assert_eq!(
            r_empty_topic.failure,
            Some(CustomChannelFailure::UrlRefused)
        );

        // Webhook URL with no host & unresolvable DNS host -> send_custom_channel
        let ch_no_host = CustomChannelConfig {
            id: Some(Uuid::new_v4()),
            name: "NoHost".to_owned(),
            transport: "http".to_owned(),
            webhook_url: Some("mailto:user@example.com".to_owned()),
            secret: None,
            delivery_health: None,
            mqtt: None,
        };
        let d_no_host = send_custom_channel(
            &policy,
            &ch_no_host,
            "test",
            &payload,
            Some([Duration::from_millis(1), Duration::from_millis(1)]),
        )
        .await;
        assert_eq!(d_no_host.failure, Some(CustomChannelFailure::UrlRefused));
        assert!(d_no_host.status_message.contains("URL has no host"));

        let ch_bad_dns = CustomChannelConfig {
            webhook_url: Some("https://nonexistent.invalid.oneuptime.test/hook".to_owned()),
            ..ch_no_host
        };
        let d_bad_dns = send_custom_channel(
            &policy,
            &ch_bad_dns,
            "test",
            &payload,
            Some([Duration::from_millis(1), Duration::from_millis(1)]),
        )
        .await;
        assert_eq!(d_bad_dns.failure, Some(CustomChannelFailure::HostNotFound));

        // MQTT retry exhaustion across 3 attempts against closed port
        let dead_l = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let dead_port = dead_l.local_addr()?.port();
        drop(dead_l);
        let dead_cfg = MqttChannelConfig {
            broker_url: format!("mqtt://127.0.0.1:{dead_port}"),
            topic_template: "alerts/test".to_owned(),
            ..empty_topic_cfg
        };
        let exhausted = publish_mqtt_message(
            &policy,
            &dead_cfg,
            &payload,
            [Duration::from_millis(1), Duration::from_millis(1)],
        )
        .await;
        assert!(!exhausted.delivered);
        assert_eq!(exhausted.attempts, 3);

        // Invalid client TLS credentials in build_mqtt_tls_config
        let bad_tls_cfg = MqttChannelConfig {
            broker_url: "mqtts://127.0.0.1:8883".to_owned(),
            client_cert_pem: Some(
                "-----BEGIN CERTIFICATE-----\nINVALID\n-----END CERTIFICATE-----".to_owned(),
            ),
            client_key_pem: Some(
                "-----BEGIN PRIVATE KEY-----\nINVALID\n-----END PRIVATE KEY-----".to_owned(),
            ),
            ..dead_cfg
        };
        assert!(build_mqtt_tls_config(&bad_tls_cfg).is_err());

        Ok(())
    }

    #[tokio::test]
    async fn mqtt_publish_on_stream_timeouts_cover_all_qos_phases() {
        let fast = Duration::from_millis(15);
        let base_cfg = MqttChannelConfig {
            broker_url: "mqtt://127.0.0.1:1883".to_owned(),
            topic_template: "t".to_owned(),
            qos: 0,
            retain: false,
            client_id_prefix: "ou".to_owned(),
            username: None,
            password: None,
            ca_cert_pem: None,
            client_cert_pem: None,
            client_key_pem: None,
        };

        // 1. CONNACK timeout (server reads nothing / stays silent)
        let (_s1, mut c1) = tokio::io::duplex(256);
        let r1 =
            mqtt_publish_on_stream_with_timeout(&mut c1, "ou-1", &base_cfg, "t", b"{}", fast).await;
        assert_eq!(
            r1.err(),
            Some((
                CustomChannelFailure::Timeout,
                "MQTT CONNACK timed out.".to_owned()
            ))
        );

        // 2. QoS 1 PUBACK timeout (server sends CONNACK, then goes silent)
        let (mut s2, mut c2) = tokio::io::duplex(256);
        let t2 = tokio::spawn(async move {
            let mut buf = [0u8; 256];
            let _ = s2.read(&mut buf).await;
            let _ = s2.write_all(&[0x20, 0x02, 0x00, 0x00]).await;
            let _ = s2.read(&mut buf).await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let r2 = mqtt_publish_on_stream_with_timeout(
            &mut c2,
            "ou-2",
            &MqttChannelConfig {
                qos: 1,
                ..base_cfg.clone()
            },
            "t",
            b"{}",
            fast,
        )
        .await;
        assert_eq!(
            r2.err(),
            Some((
                CustomChannelFailure::Timeout,
                "MQTT PUBACK timed out.".to_owned()
            ))
        );
        t2.abort();

        // 3. QoS 2 PUBREC timeout
        let (mut s3, mut c3) = tokio::io::duplex(256);
        let t3 = tokio::spawn(async move {
            let mut buf = [0u8; 256];
            let _ = s3.read(&mut buf).await;
            let _ = s3.write_all(&[0x20, 0x02, 0x00, 0x00]).await;
            let _ = s3.read(&mut buf).await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let r3 = mqtt_publish_on_stream_with_timeout(
            &mut c3,
            "ou-3",
            &MqttChannelConfig {
                qos: 2,
                ..base_cfg.clone()
            },
            "t",
            b"{}",
            fast,
        )
        .await;
        assert_eq!(
            r3.err(),
            Some((
                CustomChannelFailure::Timeout,
                "MQTT PUBREC timed out.".to_owned()
            ))
        );
        t3.abort();

        // 4. QoS 2 PUBCOMP timeout
        let (mut s4, mut c4) = tokio::io::duplex(256);
        let t4 = tokio::spawn(async move {
            let mut buf = [0u8; 256];
            let _ = s4.read(&mut buf).await;
            let _ = s4.write_all(&[0x20, 0x02, 0x00, 0x00]).await;
            let _ = s4.read(&mut buf).await;
            let _ = s4.write_all(&[0x50, 0x02, 0x00, 0x01]).await;
            let _ = s4.read(&mut buf).await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let r4 = mqtt_publish_on_stream_with_timeout(
            &mut c4,
            "ou-4",
            &MqttChannelConfig {
                qos: 2,
                ..base_cfg.clone()
            },
            "t",
            b"{}",
            fast,
        )
        .await;
        assert_eq!(
            r4.err(),
            Some((
                CustomChannelFailure::Timeout,
                "MQTT PUBCOMP timed out.".to_owned()
            ))
        );
        t4.abort();

        // 5. CONNECT write timeout (tiny duplex buffer filled up so write blocks!)
        let (_s5, mut c5) = tokio::io::duplex(4);
        let r5 = mqtt_publish_on_stream_with_timeout(
            &mut c5,
            "ou-5-long-client",
            &base_cfg,
            "t",
            b"{}",
            fast,
        )
        .await;
        assert_eq!(
            r5.err(),
            Some((
                CustomChannelFailure::Timeout,
                "MQTT CONNECT timed out.".to_owned()
            ))
        );

        // 6. PUBLISH write timeout (tiny buffer after CONNACK)
        let (mut s6, mut c6) = tokio::io::duplex(64);
        let t6 = tokio::spawn(async move {
            let mut buf = [0u8; 64];
            let _ = s6.read(&mut buf).await;
            let _ = s6.write_all(&[0x20, 0x02, 0x00, 0x00]).await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let big_body = vec![b'a'; 1024];
        let r6 =
            mqtt_publish_on_stream_with_timeout(&mut c6, "ou-6", &base_cfg, "t", &big_body, fast)
                .await;
        assert_eq!(
            r6.err(),
            Some((
                CustomChannelFailure::Timeout,
                "MQTT PUBLISH timed out.".to_owned()
            ))
        );
        t6.abort();

        // 7. QoS 2 PUBREL write timeout (fill the tiny 1-byte duplex channel right after broker sends PUBREC)
        let (mut s7, mut c7) = tokio::io::duplex(2);
        let t7 = tokio::spawn(async move {
            // Drain CONNECT
            let mut tmp = [0u8; 64];
            let mut got = 0usize;
            while got < 14 {
                if let Ok(n) = s7.read(&mut tmp).await {
                    if n == 0 {
                        break;
                    }
                    got += n;
                } else {
                    break;
                }
            }
            let _ = s7.write_all(&[0x20, 0x02, 0x00, 0x00]).await;
            // Drain PUBLISH QoS 2 (fixed header + topic "t" + pkt id + "{}" = 9 bytes)
            got = 0;
            while got < 9 {
                if let Ok(n) = s7.read(&mut tmp).await {
                    if n == 0 {
                        break;
                    }
                    got += n;
                } else {
                    break;
                }
            }
            // Send PUBREC (4 bytes) and stop reading so 4-byte PUBREL blocks on 2-byte duplex!
            let _ = s7.write_all(&[0x50, 0x02, 0x00, 0x01]).await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let r7 = mqtt_publish_on_stream_with_timeout(
            &mut c7,
            "ou",
            &MqttChannelConfig { qos: 2, ..base_cfg },
            "t",
            b"{}",
            fast,
        )
        .await;
        assert_eq!(
            r7.err(),
            Some((
                CustomChannelFailure::Timeout,
                "MQTT PUBREL timed out.".to_owned()
            ))
        );
        t7.abort();
    }
}
