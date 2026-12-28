//! Unified custom notification channel payloads, personal webhook payloads,
//! sending over HTTP and MQTT, delivery health recording, and private-network
//! SSRF policy construction (`#14456`).

mod mqtt;

use std::fmt;
use std::net::IpAddr;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use ou_config::{should_block_private_addresses, ConfigWarning, EnvSource};
use ou_http_kit::{SsrfPolicy, WebhookAllowlist};
use ou_markdown::fit::{fit_texts_to_budget, utf16_len, TRUNCATED_TEXT_NOTE};
use ou_runtime::job_places::WaitsOutside;
use serde_json::{json, Value};
use sqlx::PgPool;
use url::Url;
use uuid::Uuid;

use crate::another_try::AnotherTry;
use crate::messaging_push::{
    send_to_custom_channel, CheckedWebhookDelivery, MessagingError, OWN_SERVICE_RETRY_DELAYS,
};
use crate::no_answer::WhyNoAnswer;

/// Canonical Custom Notification Channel JSON payload contract version (`v1`).
pub const CUSTOM_CHANNEL_PAYLOAD_VERSION: u32 = 1;

/// HTTP header, or MQTT 5.0 user property, naming the custom channel event (`X-OneUptime-Event`).
pub const CUSTOM_CHANNEL_EVENT_HEADER: &str = "X-OneUptime-Event";

/// HTTP header, or MQTT 5.0 user property, carrying the HMAC-SHA256 payload signature
/// (`X-OneUptime-Signature`).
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

const HEALTH_REPEAT_WINDOW_SECS: i64 = 60 * 60;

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
        // Only `true`, exactly as written: a near miss in a security switch keeps it off.
        allow_private_networks: env.is_switch_on("ALLOW_PRIVATE_NETWORK_WEBHOOKS"),
        allowlist: WebhookAllowlist::read(listed.unwrap_or_default()).entries,
        opaque_errors: should_block_private_addresses(env, is_billed, &mut warnings),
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

/// Record summary embedded in v1 custom channel page payloads. What a record does not have is an
/// empty text there: the docs promise services a text in each of its fields.
#[derive(Debug, Clone)]
pub struct CustomChannelRecord {
    /// Record UUID.
    pub id: String,
    /// Human-readable record number (`"INC-42"`, or `"#42"` where the project has no prefix).
    pub number: String,
    /// Record title.
    pub title: String,
    /// Record description.
    pub description: String,
    /// Severity name.
    pub severity: String,
    /// Current state name.
    pub state: String,
    /// Dashboard link to the record.
    pub url: String,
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

/// `texts`, together no longer than a request carries ([`MAX_CUSTOM_CHANNEL_TEXT_LENGTH`]): the
/// longest are cut, and end with where to read the rest.
fn fitted(texts: &[&str]) -> impl Iterator<Item = String> {
    let texts: Vec<String> = texts.iter().map(|text| (*text).to_string()).collect();
    fit_texts_to_budget(
        &texts,
        MAX_CUSTOM_CHANNEL_TEXT_LENGTH,
        |text, _| utf16_len(text),
        |_| TRUNCATED_TEXT_NOTE,
    )
    .into_iter()
}

/// A moment as a payload has it: "2026-10-27T03:14:15.000Z".
fn moment(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Builds the canonical v1 custom channel on-call page payload
/// (`CustomNotificationChannelPayload.buildCustomChannelPagePayload`).
pub fn build_custom_channel_page_payload(input: &CustomChannelPageInput) -> Value {
    let mut texts = fitted(&[&input.title, &input.message, &input.record.description]);
    let mut next = || texts.next().unwrap_or_default();
    let (title, message, description) = (next(), next(), next());

    json!({
        "version": CUSTOM_CHANNEL_PAYLOAD_VERSION,
        "event": input.event,
        "notificationId": input.notification_id,
        "sentAt": moment(input.sent_at),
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
        "sentAt": moment(input.sent_at),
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
    let mut texts = fitted(&[&input.title, &input.message]);
    let mut next = || texts.next().unwrap_or_default();
    let (title, message) = (next(), next());

    json!({
        "version": CUSTOM_CHANNEL_PAYLOAD_VERSION,
        "event": "notification",
        "notificationId": Value::Null,
        "sentAt": moment(input.sent_at),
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
        // Where its value is, and what the topic says without one: a test and a notice that is no
        // page are about no record, and may be of no project (Node's `renderMqttTopicTemplate`).
        let (place, without) = match token {
            "user.id" => ("/user/id", "unknown"),
            "user.email" => ("/user/email", "unknown"),
            "channel.id" => ("/channel/id", "unknown"),
            "project.id" => ("/project/id", "none"),
            "recordType" => ("/recordType", "none"),
            "event" => ("/event", "event"),
            _ => return None,
        };
        let value = payload.pointer(place).and_then(Value::as_str);
        Some(sanitize_mqtt_topic_segment(value, without))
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
#[derive(Clone)]
pub struct MqttChannelConfig {
    /// Broker URL (`mqtt://host:1883`, `mqtts://host:8883`, `ws://host/mqtt` or
    /// `wss://host/mqtt`).
    pub broker_url: String,
    /// Topic template (`oneuptime/pages/{{user.email}}`).
    pub topic_template: String,
    /// MQTT QoS (`0`, `1`, or `2`).
    pub qos: u8,
    /// MQTT retain flag.
    pub retain: bool,
    /// Client ID prefix (`oneuptime`).
    pub client_id_prefix: String,
    /// Optional MQTT username. Without one, the broker URL's is used.
    pub username: Option<String>,
    /// Optional MQTT password (plaintext, already decrypted). Without one, the broker URL's is
    /// used.
    pub password: Option<String>,
    /// Optional custom CA certificate PEM.
    pub ca_cert_pem: Option<String>,
    /// Optional mTLS client certificate PEM.
    pub client_cert_pem: Option<String>,
    /// Optional mTLS client private key PEM.
    pub client_key_pem: Option<String>,
}

impl fmt::Debug for MqttChannelConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let broker_url = match Url::parse(self.broker_url.trim()) {
            Ok(mut parsed) if !parsed.username().is_empty() || parsed.password().is_some() => {
                let _ = parsed.set_username("");
                let _ = parsed.set_password(None);
                parsed.to_string()
            }
            Ok(parsed) => parsed.to_string(),
            Err(_) => "[REDACTED]".to_owned(),
        };
        f.debug_struct("MqttChannelConfig")
            .field("broker_url", &broker_url)
            .field("topic_template", &self.topic_template)
            .field("qos", &self.qos)
            .field("retain", &self.retain)
            .field("client_id_prefix", &self.client_id_prefix)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "[REDACTED]"))
            .field("has_ca_cert_pem", &self.ca_cert_pem.is_some())
            .field("has_client_cert_pem", &self.client_cert_pem.is_some())
            .field(
                "client_key_pem",
                &self.client_key_pem.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

/// Transport-neutral configuration for sending to a `CustomNotificationChannel`.
#[derive(Clone)]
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

impl fmt::Debug for CustomChannelConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CustomChannelConfig")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("transport", &self.transport)
            .field(
                "webhook_url",
                &self.webhook_url.as_ref().map(|_| "[REDACTED]"),
            )
            .field("secret", &self.secret.as_ref().map(|_| "[REDACTED]"))
            .field("delivery_health", &self.delivery_health)
            .field("mqtt", &self.mqtt)
            .finish()
    }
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
    /// What the health of a channel says of one that gave no answer.
    const fn of(why: &WhyNoAnswer) -> Self {
        match why {
            WhyNoAnswer::NameNotFound | WhyNoAnswer::NameNotLookedUp => Self::HostNotFound,
            WhyNoAnswer::ConnectionRefused => Self::ConnectionRefused,
            WhyNoAnswer::Certificate(_) => Self::Certificate,
            WhyNoAnswer::NotInTime => Self::Timeout,
            WhyNoAnswer::NotARequest
            | WhyNoAnswer::ProxyLogin
            | WhyNoAnswer::ProxyNotReached
            | WhyNoAnswer::ProxyRefused(_)
            | WhyNoAnswer::NotConnected
            | WhyNoAnswer::BrokenOff => Self::NoAnswer,
        }
    }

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

    /// Whether another try may end otherwise. An HTTP status and a broker's code say more.
    const fn another_try(self) -> AnotherTry {
        match self {
            Self::UrlRefused | Self::AuthenticationFailed => AnotherTry::Never,
            Self::Timeout | Self::NoAnswer => AnotherTry::Seldom,
            Self::HttpStatus
            | Self::ConnectionRefused
            | Self::HostNotFound
            | Self::Certificate
            | Self::BrokerRefused => AnotherTry::Soon,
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
    /// Whether what was not delivered is worth another try.
    pub another_try: AnotherTry,
}

impl CustomChannelDeliveryOutcome {
    /// Nobody took it, for the reason `failure`, which `status_message` says.
    fn not_delivered(failure: CustomChannelFailure, status_message: String) -> Self {
        Self {
            delivered: false,
            attempts: 1,
            status_code: None,
            failure: Some(failure),
            status_message,
            mqtt_topic: None,
            another_try: failure.another_try(),
        }
    }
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

/// The same, looked up again after each of `delays` while the name is not found: a service that
/// runs in a container has none while it is down.
async fn find_host_ips(
    host: &str,
    port: u16,
    delays: [Duration; 2],
) -> Result<Vec<IpAddr>, (CustomChannelFailure, String)> {
    for delay in delays {
        if let Ok(ips) = resolve_host_ips(host, port).await {
            return Ok(ips);
        }
        tokio::time::sleep(delay).await;
    }
    resolve_host_ips(host, port).await
}

/// Dispatches a canonical v1 payload to a [`CustomChannelConfig`] over HTTP or MQTT
/// with HMAC signing, SSRF validation, 3 attempts, and safe user-facing messages
/// (never exposing private URLs or broker addresses). Only a test names `retry_delays`:
/// they are [`OWN_SERVICE_RETRY_DELAYS`].
pub async fn send_custom_channel(
    policy: &SsrfPolicy,
    channel: &CustomChannelConfig,
    event_type: &str,
    payload: &Value,
    retry_delays: Option<[Duration; 2]>,
) -> CustomChannelDeliveryOutcome {
    let delays = retry_delays.unwrap_or(OWN_SERVICE_RETRY_DELAYS);
    let is_mqtt = channel.transport.trim().eq_ignore_ascii_case("mqtt");

    if is_mqtt {
        let Some(ref mqtt_cfg) = channel.mqtt else {
            return CustomChannelDeliveryOutcome::not_delivered(
                CustomChannelFailure::UrlRefused,
                format!(
                    "Custom channel \"{}\" has no MQTT broker configured.",
                    channel.name
                ),
            );
        };
        let secret = channel.secret.as_deref();
        return mqtt::publish(policy, mqtt_cfg, secret, event_type, payload, delays)
            .outside()
            .await;
    }

    let Some(url_str) = channel
        .webhook_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return CustomChannelDeliveryOutcome::not_delivered(
            CustomChannelFailure::UrlRefused,
            format!(
                "Custom channel \"{}\" has no webhook URL configured.",
                channel.name
            ),
        );
    };

    let parsed = match Url::parse(url_str) {
        Ok(u) => u,
        Err(_) => {
            return CustomChannelDeliveryOutcome::not_delivered(
                CustomChannelFailure::UrlRefused,
                format!(
                    "Custom channel \"{}\" could not deliver: invalid URL.",
                    channel.name
                ),
            );
        }
    };
    let Some(host) = parsed.host_str() else {
        return CustomChannelDeliveryOutcome::not_delivered(
            CustomChannelFailure::UrlRefused,
            format!(
                "Custom channel \"{}\" could not deliver: URL has no host.",
                channel.name
            ),
        );
    };
    let port = parsed.port_or_known_default().unwrap_or(443);
    let ips = match find_host_ips(host, port, delays).outside().await {
        Ok(ips) => ips,
        Err((failure, _)) => {
            return CustomChannelDeliveryOutcome::not_delivered(
                failure,
                format!(
                    "Custom channel \"{}\" failed: {}.",
                    channel.name,
                    failure.reason()
                ),
            );
        }
    };

    match send_to_custom_channel(
        policy,
        url_str,
        ips,
        channel.secret.as_deref(),
        event_type,
        payload,
        delays,
    )
    .await
    {
        Ok(CheckedWebhookDelivery {
            delivery,
            no_answer,
        }) => {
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
                    another_try: AnotherTry::Never,
                }
            } else {
                let failure = no_answer
                    .as_ref()
                    .map_or(CustomChannelFailure::HttpStatus, CustomChannelFailure::of);
                let another_try = match (delivery.status_code, &no_answer) {
                    (Some(code), _) => AnotherTry::after_status(code),
                    (None, Some(why)) if !why.may_have_been_taken() => AnotherTry::Soon,
                    (None, _) => failure.another_try(),
                };
                let msg = match (delivery.status_code, no_answer) {
                    (Some(code), _) => {
                        format!("Custom channel \"{}\" returned HTTP {code}.", channel.name)
                    }
                    // Nothing but the words tell these apart, such as what the proxy refused.
                    (None, Some(why)) if failure == CustomChannelFailure::NoAnswer => {
                        format!("Custom channel \"{}\" failed: {why}.", channel.name)
                    }
                    (None, _) => format!(
                        "Custom channel \"{}\" failed: {}.",
                        channel.name,
                        failure.reason()
                    ),
                };
                CustomChannelDeliveryOutcome {
                    attempts,
                    status_code: delivery.status_code,
                    another_try,
                    ..CustomChannelDeliveryOutcome::not_delivered(failure, msg)
                }
            }
        }
        Err(err) => {
            let failure = match err {
                MessagingError::SsrfBlocked(_) => CustomChannelFailure::UrlRefused,
                _ => CustomChannelFailure::NoAnswer,
            };
            CustomChannelDeliveryOutcome::not_delivered(
                failure,
                format!(
                    "Custom channel \"{}\" failed: {}.",
                    channel.name,
                    failure.reason()
                ),
            )
        }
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
        }
        assert!(policy(&[("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true")]).allow_private_networks);
        assert!(!policy(&[]).allow_private_networks);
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

    const DOCS: &str = include_str!(
        "../../../../packages/App/FeatureSet/Docs/Content/en/self-hosted/custom-notification-channels.md"
    );

    /// The request that the docs show under `title`, and when it was sent.
    fn documented(title: &str) -> Result<(Value, DateTime<Utc>), Box<dyn std::error::Error>> {
        let (shown, _) = DOCS
            .split_once(&format!("```json title=\"{title}\"\n"))
            .and_then(|(_, rest)| rest.split_once("```"))
            .ok_or("the docs do not show it")?;
        let shown: Value = serde_json::from_str(shown)?;
        let sent_at = shown["sentAt"].as_str().ok_or("no time")?.parse()?;
        Ok((shown, sent_at))
    }

    fn text(shown: &Value, field: &str) -> String {
        shown[field].as_str().unwrap_or_default().to_string()
    }

    fn named(shown: &Value) -> CustomChannelReference {
        CustomChannelReference {
            id: text(shown, "id"),
            name: text(shown, "name"),
        }
    }

    fn person(shown: &Value) -> CustomChannelPerson {
        CustomChannelPerson {
            id: text(shown, "id"),
            name: text(shown, "name"),
            email: text(shown, "email"),
        }
    }

    /// The page that the docs show.
    fn page_of(shown: &Value, sent_at: DateTime<Utc>) -> CustomChannelPageInput {
        let (record, actions) = (&shown["record"], &shown["actions"]);
        CustomChannelPageInput {
            event: text(shown, "event"),
            notification_id: text(shown, "notificationId"),
            sent_at,
            channel: named(&shown["channel"]),
            title: text(shown, "title"),
            message: text(shown, "message"),
            project: named(&shown["project"]),
            team: Some(named(&shown["team"])),
            user: person(&shown["user"]),
            record_type: text(shown, "recordType"),
            record: CustomChannelRecord {
                id: text(record, "id"),
                number: text(record, "number"),
                title: text(record, "title"),
                description: text(record, "description"),
                severity: text(record, "severity"),
                state: text(record, "state"),
                url: text(record, "url"),
            },
            on_call_policy: Some(named(&shown["onCallPolicy"])),
            escalation_rule: Some(named(&shown["escalationRule"])),
            is_page_again: false,
            is_observer_page: false,
            actions: CustomChannelActionLinks {
                acknowledge: text(actions, "acknowledge"),
                escalate: text(actions, "escalate"),
                resolve: text(actions, "resolve"),
            },
        }
    }

    #[test]
    fn a_service_is_sent_what_the_docs_show() -> Result<(), Box<dyn std::error::Error>> {
        let (page, sent_at) = documented("An incident page")?;
        let input = page_of(&page, sent_at);
        assert_eq!(build_custom_channel_page_payload(&input), page);

        let (notification, sent_at) = documented("A notification")?;
        let sent = build_custom_channel_notification_payload(&CustomChannelNotificationInput {
            sent_at,
            channel: named(&notification["channel"]),
            title: text(&notification, "title"),
            message: text(&notification, "message"),
            project: Some(named(&notification["project"])),
            user: person(&notification["user"]),
            notification_type: text(&notification, "notificationType"),
            url: Some(text(&notification, "url")),
        });
        assert_eq!(sent, notification);

        // A test has the fields of a page, and no record to act on.
        let mut test = page.clone();
        for field in [
            "notificationId",
            "team",
            "recordType",
            "record",
            "onCallPolicy",
            "escalationRule",
            "actions",
        ] {
            test[field] = Value::Null;
        }
        test["event"] = json!("test");
        test["title"] = json!("Test from OneUptime: CorpoApp");
        test["message"] = json!("This is a test of the CorpoApp custom channel for Jane Tan. On-call pages to this person will arrive like this.");
        let sent = build_custom_channel_test_payload(&CustomChannelTestInput {
            sent_at: input.sent_at,
            channel: input.channel,
            project: Some(input.project),
            user: input.user,
        });
        assert_eq!(sent, test);
        Ok(())
    }

    #[test]
    fn what_a_page_does_not_have_is_empty() -> Result<(), Box<dyn std::error::Error>> {
        let (mut page, sent_at) = documented("An incident page")?;
        let input = page_of(&page, sent_at);
        let sent = build_custom_channel_page_payload(&CustomChannelPageInput {
            team: None,
            on_call_policy: None,
            escalation_rule: None,
            record: CustomChannelRecord {
                number: String::new(),
                description: String::new(),
                severity: String::new(),
                state: String::new(),
                ..input.record.clone()
            },
            is_page_again: true,
            is_observer_page: true,
            ..input
        });
        for nobody in ["team", "onCallPolicy", "escalationRule"] {
            page[nobody] = Value::Null;
        }
        for no_text in ["number", "description", "severity", "state"] {
            page["record"][no_text] = json!("");
        }
        page["isPageAgain"] = json!(true);
        page["isObserverPage"] = json!(true);
        assert_eq!(sent, page);
        Ok(())
    }

    #[test]
    fn a_long_description_is_cut_and_says_so() -> Result<(), Box<dyn std::error::Error>> {
        let (page, sent_at) = documented("An incident page")?;
        let sent = |title: &str, message: &str, description: &str| {
            let input = page_of(&page, sent_at);
            let payload = build_custom_channel_page_payload(&CustomChannelPageInput {
                title: title.to_string(),
                message: message.to_string(),
                record: CustomChannelRecord {
                    description: description.to_string(),
                    ..input.record.clone()
                },
                ..input
            });
            let description = text(&payload["record"], "description");
            [
                text(&payload, "title"),
                text(&payload, "message"),
                description,
            ]
        };
        let length = |texts: &[String; 3]| texts.iter().map(|text| utf16_len(text)).sum::<usize>();
        let (title, message) = (text(&page, "title"), text(&page, "message"));
        let note = "… (truncated — see OneUptime for the full text)";
        assert!(DOCS.contains(&format!("is cut and ends with \"{note}\"")));

        let whole = "x".repeat(1_000);
        assert_eq!(sent(&title, &message, &whole)[2], whole);
        for one in ["log line\n", "🚨"] {
            let long = one.repeat(200_000);
            let texts = sent(&title, &message, &long);
            assert_eq!(texts[..2], [title.clone(), message.clone()]);
            assert!(length(&texts) <= MAX_CUSTOM_CHANNEL_TEXT_LENGTH);
            let kept = texts[2].strip_suffix(note).ok_or("it does not say so")?;
            assert!(kept.len() > 1_000 && long.starts_with(kept), "{one}");
        }
        let long = ["t", "m", "d"].map(|letter| letter.repeat(40_000));
        assert!(length(&sent(&long[0], &long[1], &long[2])) <= MAX_CUSTOM_CHANNEL_TEXT_LENGTH);
        Ok(())
    }

    /// An app that waits for them at the broker knows them by this topic (#17988).
    #[test]
    fn a_message_of_no_project_and_no_record_goes_to_the_topic_that_says_none(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let named = |id: &str| CustomChannelReference {
            id: id.to_owned(),
            name: "Acme".to_owned(),
        };
        let jane = CustomChannelPerson {
            id: "u1".to_owned(),
            name: "Jane".to_owned(),
            email: "jane@example.com".to_owned(),
        };
        let test = build_custom_channel_test_payload(&CustomChannelTestInput {
            sent_at: Utc::now(),
            channel: named("c1"),
            project: None,
            user: jane.clone(),
        });
        let notice = build_custom_channel_notification_payload(&CustomChannelNotificationInput {
            sent_at: Utc::now(),
            channel: named("c1"),
            title: "You are on call".to_owned(),
            message: "Until tomorrow".to_owned(),
            project: Some(named("p1")),
            user: jane,
            notification_type: "on-call".to_owned(),
            url: None,
        });
        let topic = |template: &str, sent: &Value| render_mqtt_topic_template(template, sent);
        let template = "alerts/{{event}}/{{project.id}}/{{recordType}}/{{user.email}}";
        assert_eq!(
            topic(template, &test)?,
            "alerts/test/none/none/jane@example.com"
        );
        assert_eq!(
            topic(template, &notice)?,
            "alerts/notification/p1/none/jane@example.com"
        );
        let nobody = "{{user.id}}/{{user.email}}/{{channel.id}}/{{event}}";
        assert_eq!(topic(nobody, &json!({}))?, "unknown/unknown/unknown/event");
        Ok(())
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

    /// The health of a channel keeps the failure, and the page is sent again as it says.
    #[test]
    fn each_reason_why_nobody_answered_is_a_failure_of_its_own() {
        use crate::messaging_push::CertificateRefusal;
        use CustomChannelFailure as Failure;
        for (why, failure, may_have_been_taken) in [
            (WhyNoAnswer::NameNotFound, Failure::HostNotFound, false),
            (WhyNoAnswer::NameNotLookedUp, Failure::HostNotFound, false),
            (
                WhyNoAnswer::ConnectionRefused,
                Failure::ConnectionRefused,
                false,
            ),
            (
                WhyNoAnswer::Certificate(CertificateRefusal::Expired),
                Failure::Certificate,
                false,
            ),
            (WhyNoAnswer::ProxyLogin, Failure::NoAnswer, false),
            (WhyNoAnswer::ProxyNotReached, Failure::NoAnswer, false),
            (WhyNoAnswer::ProxyRefused(None), Failure::NoAnswer, false),
            (WhyNoAnswer::NotConnected, Failure::NoAnswer, false),
            (WhyNoAnswer::NotInTime, Failure::Timeout, true),
            (WhyNoAnswer::BrokenOff, Failure::NoAnswer, true),
        ] {
            assert_eq!(Failure::of(&why), failure, "{why}");
            assert_eq!(why.may_have_been_taken(), may_have_been_taken, "{why}");
        }
    }

    #[tokio::test]
    async fn host_names_are_looked_up_and_texts_fitted() -> Result<(), Box<dyn std::error::Error>> {
        // resolve_host_ips with localhost and unresolvable host
        let ips = resolve_host_ips("localhost", 1883)
            .await
            .map_err(|(_, msg)| msg)?;
        assert!(!ips.is_empty());
        assert!(resolve_host_ips("nonexistent.invalid.oneuptime.test", 1883)
            .await
            .is_err_and(|(f, _)| f == CustomChannelFailure::HostNotFound));

        // Webhook URL with no host & unresolvable DNS host -> send_custom_channel
        let payload = json!({ "version": CUSTOM_CHANNEL_PAYLOAD_VERSION, "event": "test" });
        let policy = SsrfPolicy::default();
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

        Ok(())
    }
}

#[cfg(test)]
mod debug_redaction_tests {
    use super::{CustomChannelConfig, MqttChannelConfig};

    #[test]
    fn custom_channel_and_mqtt_configs_redact_secrets_in_debug() {
        let mqtt = MqttChannelConfig {
            broker_url: "mqtts://ops:url-secret-21433@broker.example.com:8883".to_owned(),
            topic_template: "oneuptime/pages".to_owned(),
            qos: 1,
            retain: false,
            client_id_prefix: "oneuptime".to_owned(),
            username: Some("ops".to_owned()),
            password: Some("mqtt-field-pass-21433".to_owned()),
            ca_cert_pem: None,
            client_cert_pem: None,
            client_key_pem: Some("-----BEGIN PRIVATE KEY-----\nMQTT_KEY_21433".to_owned()),
        };
        let cfg = CustomChannelConfig {
            id: None,
            name: "Ops".to_owned(),
            transport: "mqtt".to_owned(),
            webhook_url: Some("https://hooks.example.com/secret-token-21433".to_owned()),
            secret: Some("hmac-secret-21433".to_owned()),
            delivery_health: None,
            mqtt: Some(mqtt),
        };
        let rendered = format!("{cfg:?}");
        assert!(rendered.contains("[REDACTED]"));
        assert!(!rendered.contains("url-secret-21433"));
        assert!(!rendered.contains("mqtt-field-pass-21433"));
        assert!(!rendered.contains("MQTT_KEY_21433"));
        assert!(!rendered.contains("secret-token-21433"));
        assert!(!rendered.contains("hmac-secret-21433"));
    }
}
