//! Amazon SNS and Azure Event Grid subscription confirmation recognition
//! (`IncomingRequestSubscriptionConfirmation.ts`, issue #7723).
//!
//! Incoming Request monitors redact stored request copies via
//! [`crate::evidence_redaction`], which would otherwise mask `Token` fields and
//! `token=` URL query parameters in Amazon SNS and Azure Event Grid confirmation
//! payloads. This module validates the exact service-specific host, path, and
//! query structure so only genuine confirmation links and tokens are preserved
//! unredacted in reader copies.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use url::Url;

/// Replacement marker written by credential redaction (`MASKED_VALUE`).
pub const MASKED_VALUE: &str = "[REDACTED]";

/// Amazon SNS confirmation tokens are valid for two days.
pub const SNS_CONFIRMATION_VALID_FOR_MS: i64 = 2 * 24 * 60 * 60 * 1000;

/// Azure Event Grid validation URLs are valid for 10 minutes.
pub const EVENT_GRID_VALIDATION_VALID_FOR_MS: i64 = 10 * 60 * 1000;

const SNS_SUBSCRIPTION_CONFIRMATION: &str = "SubscriptionConfirmation";
const SNS_UNSUBSCRIBE_CONFIRMATION: &str = "UnsubscribeConfirmation";
const SNS_CONFIRM_ACTION: &str = "ConfirmSubscription";
const SNS_SUBSCRIBE_URL_PARAMETERS: [&str; 3] = ["Action", "TopicArn", "Token"];

const EVENT_GRID_VALIDATION_EVENT_TYPE: &str = "Microsoft.EventGrid.SubscriptionValidationEvent";
const EVENT_GRID_TOKEN_PARAMETER: &str = "token";

/// Maximum confirmation URL length accepted (anything longer is rejected).
const MAX_URL_LENGTH: usize = 4096;
/// Maximum token length accepted (`TOKEN_TEXT`).
const MAX_TOKEN_LENGTH: usize = 4096;

/// Cloud provider that sent the subscription confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubscriptionConfirmationProvider {
    #[serde(rename = "Amazon SNS")]
    AmazonSns,
    #[serde(rename = "Azure Event Grid")]
    AzureEventGrid,
}

/// Action performed when opening the confirmation URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubscriptionConfirmationAction {
    /// Amazon SNS `SubscriptionConfirmation`: confirms a new subscription.
    ConfirmSubscription,
    /// Amazon SNS `UnsubscribeConfirmation`: restores a deleted subscription.
    RestoreSubscription,
    /// Azure Event Grid `SubscriptionValidationEvent`.
    ValidateSubscription,
}

/// Recognized subscription confirmation metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncomingRequestSubscriptionConfirmation {
    pub provider: SubscriptionConfirmationProvider,
    pub action: SubscriptionConfirmationAction,
    /// Confirmation link to open, or `None` when its token was already masked.
    pub url: Option<String>,
    /// Topic identifier reported by the service (SNS Topic ARN or Event Grid topic).
    pub topic: Option<String>,
    /// When the service sent the confirmation, when provided.
    pub sent_at: Option<DateTime<Utc>>,
    /// When the link expires (`sent_at` plus the provider's validity window).
    pub expires_at: Option<DateTime<Utc>>,
}

/// Path element locating a preserved confirmation field inside `requestBody`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmationPathStep {
    Key(&'static str),
    Index(usize),
}

/// Field inside `requestBody` preserved unredacted in stored reader copies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionConfirmationField {
    pub path: Vec<ConfirmationPathStep>,
    pub value: String,
}

struct Recognized {
    confirmation: IncomingRequestSubscriptionConfirmation,
    fields: Vec<SubscriptionConfirmationField>,
}

/// Recognizes an Amazon SNS or Azure Event Grid subscription confirmation from
/// a parsed `requestBody` JSON value (`IncomingRequestSubscriptionConfirmationUtil.find`).
#[cfg(any(test, feature = "testkit"))]
pub fn find(request_body: &Value) -> Option<IncomingRequestSubscriptionConfirmation> {
    recognize(request_body).map(|r| r.confirmation)
}

/// Returns the confirmation fields to preserve unredacted in a stored copy of
/// `requestBody` (`IncomingRequestSubscriptionConfirmationUtil.getFieldsToKeep`).
///
/// Returns an empty list if `requestBody` is not a genuine confirmation or if
/// its link's token was already masked before reaching redaction.
pub fn get_fields_to_keep(request_body: &Value) -> Vec<SubscriptionConfirmationField> {
    match recognize(request_body) {
        Some(recognized) if recognized.confirmation.url.is_some() => recognized.fields,
        _ => Vec::new(),
    }
}

/// Returns whether a recognized confirmation link has expired at `now`
/// (`IncomingRequestSubscriptionConfirmationUtil.hasExpired`).
#[cfg(any(test, feature = "testkit"))]
pub fn has_expired(
    confirmation: &IncomingRequestSubscriptionConfirmation,
    now: DateTime<Utc>,
) -> bool {
    confirmation
        .expires_at
        .is_some_and(|expires_at| now.timestamp_millis() >= expires_at.timestamp_millis())
}

/// Restores `fields` onto a redacted `requestBody` copy without inserting paths
/// that do not already exist in `redacted` (`MonitorRecordEvidence.keepSubscriptionConfirmation`).
pub fn apply_fields_to_keep(redacted: &Value, fields: &[SubscriptionConfirmationField]) -> Value {
    let mut result = redacted.clone();
    for field in fields {
        result = with_value_at(&result, &field.path, &field.value);
    }
    result
}

fn with_value_at(value: &Value, path: &[ConfirmationPathStep], replacement: &str) -> Value {
    let Some((step, rest)) = path.split_first() else {
        return Value::String(replacement.to_string());
    };
    match step {
        ConfirmationPathStep::Index(idx) => {
            let Value::Array(items) = value else {
                return value.clone();
            };
            if *idx >= items.len() {
                return value.clone();
            }
            let mut copy = items.clone();
            copy[*idx] = with_value_at(&items[*idx], rest, replacement);
            Value::Array(copy)
        }
        ConfirmationPathStep::Key(key) => {
            let Value::Object(map) = value else {
                return value.clone();
            };
            let Some(child) = map.get(*key) else {
                return value.clone();
            };
            let mut copy = map.clone();
            copy.insert((*key).to_string(), with_value_at(child, rest, replacement));
            Value::Object(copy)
        }
    }
}

fn recognize(request_body: &Value) -> Option<Recognized> {
    match request_body {
        Value::Object(map) => recognize_sns(map),
        Value::Array(items) => recognize_event_grid(items),
        _ => None,
    }
}

fn recognize_sns(body: &Map<String, Value>) -> Option<Recognized> {
    let msg_type = body.get("Type").and_then(Value::as_str)?;
    if msg_type != SNS_SUBSCRIPTION_CONFIRMATION && msg_type != SNS_UNSUBSCRIBE_CONFIRMATION {
        return None;
    }

    let subscribe_url = body.get("SubscribeURL").and_then(Value::as_str)?;
    let url = parse_url(subscribe_url)?;

    if !is_plain_https_url(&url)
        || url.port().is_some()
        || !is_valid_sns_host(url.host_str()?)
        || url.path() != "/"
    {
        return None;
    }

    let param_count = url.query_pairs().count();
    if param_count != SNS_SUBSCRIBE_URL_PARAMETERS.len() {
        return None;
    }
    for name in SNS_SUBSCRIBE_URL_PARAMETERS {
        single_parameter(&url, name)?;
    }

    let action = single_parameter(&url, "Action")?;
    let topic_arn = single_parameter(&url, "TopicArn")?;
    let url_token = single_parameter(&url, "Token")?;

    if action != SNS_CONFIRM_ACTION || !is_valid_sns_topic_arn(&topic_arn) || url_token.is_empty() {
        return None;
    }

    if let Some(body_topic_arn) = body.get("TopicArn") {
        if body_topic_arn.as_str() != Some(topic_arn.as_str()) {
            return None;
        }
    }

    let body_token = match body.get("Token") {
        None => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => return None,
    };

    let is_link_masked = is_masked(&url_token);
    if !is_link_masked {
        if !is_valid_token_text(&url_token) {
            return None;
        }
        if let Some(bt) = body_token {
            if !is_masked(bt) && bt != url_token && bt.replace('+', " ") != url_token {
                return None;
            }
        }
    }

    let sent_at = body.get("Timestamp").and_then(parse_iso_date);
    let expires_at =
        sent_at.map(|ts| ts + ChronoDuration::milliseconds(SNS_CONFIRMATION_VALID_FOR_MS));

    let mut fields = vec![SubscriptionConfirmationField {
        path: vec![ConfirmationPathStep::Key("SubscribeURL")],
        value: subscribe_url.to_string(),
    }];
    if let Some(bt) = body_token {
        fields.push(SubscriptionConfirmationField {
            path: vec![ConfirmationPathStep::Key("Token")],
            value: bt.to_string(),
        });
    }

    Some(Recognized {
        confirmation: IncomingRequestSubscriptionConfirmation {
            provider: SubscriptionConfirmationProvider::AmazonSns,
            action: if msg_type == SNS_SUBSCRIPTION_CONFIRMATION {
                SubscriptionConfirmationAction::ConfirmSubscription
            } else {
                SubscriptionConfirmationAction::RestoreSubscription
            },
            url: (!is_link_masked).then(|| url.to_string()),
            topic: Some(topic_arn),
            sent_at,
            expires_at,
        },
        fields,
    })
}

fn recognize_event_grid(body: &[Value]) -> Option<Recognized> {
    let event = body.first()?.as_object()?;
    if event.get("eventType").and_then(Value::as_str) != Some(EVENT_GRID_VALIDATION_EVENT_TYPE) {
        return None;
    }

    let data = event.get("data").and_then(Value::as_object)?;
    let validation_url = data.get("validationUrl").and_then(Value::as_str)?;
    let url = parse_url(validation_url)?;

    if !is_plain_https_url(&url)
        || !is_valid_event_grid_host(url.host_str()?)
        || !is_valid_event_grid_path(url.path())
    {
        return None;
    }

    let token = single_parameter(&url, EVENT_GRID_TOKEN_PARAMETER)?;
    if token.is_empty() {
        return None;
    }

    let is_link_masked = is_masked(&token);
    if !is_link_masked && !is_valid_token_text(&token) {
        return None;
    }

    let topic = event
        .get("topic")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let sent_at = event.get("eventTime").and_then(parse_iso_date);
    let expires_at =
        sent_at.map(|ts| ts + ChronoDuration::milliseconds(EVENT_GRID_VALIDATION_VALID_FOR_MS));

    let mut fields = vec![SubscriptionConfirmationField {
        path: vec![
            ConfirmationPathStep::Index(0),
            ConfirmationPathStep::Key("data"),
            ConfirmationPathStep::Key("validationUrl"),
        ],
        value: validation_url.to_string(),
    }];

    if let Some(code) = data.get("validationCode").and_then(Value::as_str) {
        fields.push(SubscriptionConfirmationField {
            path: vec![
                ConfirmationPathStep::Index(0),
                ConfirmationPathStep::Key("data"),
                ConfirmationPathStep::Key("validationCode"),
            ],
            value: code.to_string(),
        });
    }

    Some(Recognized {
        confirmation: IncomingRequestSubscriptionConfirmation {
            provider: SubscriptionConfirmationProvider::AzureEventGrid,
            action: SubscriptionConfirmationAction::ValidateSubscription,
            url: (!is_link_masked).then(|| url.to_string()),
            topic,
            sent_at,
            expires_at,
        },
        fields,
    })
}

fn parse_url(text: &str) -> Option<Url> {
    if text.is_empty() || text.len() > MAX_URL_LENGTH {
        return None;
    }
    Url::parse(text).ok()
}

fn is_plain_https_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

fn single_parameter(url: &Url, name: &str) -> Option<String> {
    let mut found: Option<String> = None;
    for (k, v) in url.query_pairs() {
        if k == name {
            if found.is_some() {
                return None;
            }
            found = Some(v.into_owned());
        }
    }
    found
}

fn is_masked(text: &str) -> bool {
    text.contains(MASKED_VALUE)
}

fn is_valid_token_text(text: &str) -> bool {
    let len = text.chars().count();
    (1..=MAX_TOKEN_LENGTH).contains(&len) && !text.bytes().any(|b| b <= 0x1f || b == 0x7f)
}

fn parse_iso_date(value: &Value) -> Option<DateTime<Utc>> {
    let s = value.as_str().filter(|s| !s.is_empty())?;
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn is_lower_alnum_dash(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// `^sns\.[a-z0-9-]+\.amazonaws\.com(?:\.cn)?$`
fn is_valid_sns_host(host: &str) -> bool {
    let Some(rest) = host.strip_prefix("sns.") else {
        return false;
    };
    let Some(region) = rest
        .strip_suffix(".amazonaws.com.cn")
        .or_else(|| rest.strip_suffix(".amazonaws.com"))
    else {
        return false;
    };
    is_lower_alnum_dash(region)
}

/// `^arn:aws[a-z-]*:sns:[a-z0-9-]+:\d{12}:[A-Za-z0-9_.-]{1,256}$`
fn is_valid_sns_topic_arn(arn: &str) -> bool {
    let parts: Vec<&str> = arn.split(':').collect();
    if parts.len() != 6 || parts[0] != "arn" || parts[2] != "sns" {
        return false;
    }
    let Some(partition_rest) = parts[1].strip_prefix("aws") else {
        return false;
    };
    if !partition_rest
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b == b'-')
    {
        return false;
    }
    if !is_lower_alnum_dash(parts[3]) {
        return false;
    }
    if parts[4].len() != 12 || !parts[4].bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let topic = parts[5];
    (1..=256).contains(&topic.len())
        && topic
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// `^[a-z0-9-]+\.eventgrid\.(?:azure\.net|azure\.us|chinacloudapi\.cn)$`
fn is_valid_event_grid_host(host: &str) -> bool {
    let Some(prefix) = host
        .strip_suffix(".eventgrid.azure.net")
        .or_else(|| host.strip_suffix(".eventgrid.azure.us"))
        .or_else(|| host.strip_suffix(".eventgrid.chinacloudapi.cn"))
    else {
        return false;
    };
    is_lower_alnum_dash(prefix)
}

/// `^/eventsubscriptions/[^/]+/validate$` (case-insensitive)
fn is_valid_event_grid_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let Some(middle) = lower
        .strip_prefix("/eventsubscriptions/")
        .and_then(|s| s.strip_suffix("/validate"))
    else {
        return false;
    };
    !middle.is_empty() && !middle.contains('/')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn recognizes_valid_amazon_sns_subscription_confirmation() {
        let subscribe_url = "https://sns.us-west-2.amazonaws.com/?Action=ConfirmSubscription&TopicArn=arn:aws:sns:us-west-2:123456789012:MyTopic&Token=2336412f37fb687f5d51e6e241d09c805a5a57b30d712f794cc5f6a988666d92";
        let body = json!({
            "Type": "SubscriptionConfirmation",
            "MessageId": "165545c9-2a5c-472c-8df2-7ff2be2b3b1b",
            "Token": "2336412f37fb687f5d51e6e241d09c805a5a57b30d712f794cc5f6a988666d92",
            "TopicArn": "arn:aws:sns:us-west-2:123456789012:MyTopic",
            "SubscribeURL": subscribe_url,
            "Timestamp": "2026-05-01T10:00:00.000Z",
            "Signature": "secret-sig-value"
        });
        let found = find(&body);
        assert!(found.is_some());
        if let Some(conf) = found {
            assert_eq!(conf.provider, SubscriptionConfirmationProvider::AmazonSns);
            assert_eq!(
                conf.action,
                SubscriptionConfirmationAction::ConfirmSubscription
            );
            assert_eq!(conf.url.as_deref(), Some(subscribe_url));
            assert_eq!(
                conf.topic.as_deref(),
                Some("arn:aws:sns:us-west-2:123456789012:MyTopic")
            );
            assert!(conf.sent_at.is_some());
            assert!(conf.expires_at.is_some());
        }
        let fields = get_fields_to_keep(&body);
        assert_eq!(fields.len(), 2);
    }

    #[test]
    fn rejects_spoofed_sns_host_or_extra_query_param() {
        let spoofed_host = json!({
            "Type": "SubscriptionConfirmation",
            "Token": "abc123",
            "TopicArn": "arn:aws:sns:us-west-2:123456789012:MyTopic",
            "SubscribeURL": "https://sns.us-west-2.amazonaws.com.evil.example/?Action=ConfirmSubscription&TopicArn=arn:aws:sns:us-west-2:123456789012:MyTopic&Token=abc123"
        });
        assert!(find(&spoofed_host).is_none());
        assert!(get_fields_to_keep(&spoofed_host).is_empty());

        let extra_param = json!({
            "Type": "SubscriptionConfirmation",
            "Token": "abc123",
            "TopicArn": "arn:aws:sns:us-west-2:123456789012:MyTopic",
            "SubscribeURL": "https://sns.us-west-2.amazonaws.com/?Action=ConfirmSubscription&TopicArn=arn:aws:sns:us-west-2:123456789012:MyTopic&Token=abc123&Extra=1"
        });
        assert!(find(&extra_param).is_none());
    }

    #[test]
    fn recognizes_valid_azure_event_grid_validation() {
        let validation_url = "https://rp-eastus2.eventgrid.azure.net:553/eventsubscriptions/mysub/validate?id=1234&t=2026-05-01T10:00:00Z&apiVersion=2018-05-01-preview&token=evg-token-999";
        let body = json!([{
            "id": "2d1781af-3a4c-4d7c-bd0c-e34b19da4e66",
            "topic": "/subscriptions/sub1/resourceGroups/rg1",
            "eventType": "Microsoft.EventGrid.SubscriptionValidationEvent",
            "eventTime": "2026-05-01T10:00:00.000Z",
            "data": {
                "validationCode": "512d38b6-c7b8-40c8-89fe-f46f9e9622b6",
                "validationUrl": validation_url
            }
        }]);
        let found = find(&body);
        assert!(found.is_some());
        if let Some(conf) = found {
            assert_eq!(
                conf.provider,
                SubscriptionConfirmationProvider::AzureEventGrid
            );
            assert_eq!(
                conf.action,
                SubscriptionConfirmationAction::ValidateSubscription
            );
            assert_eq!(conf.url.as_deref(), Some(validation_url));
        }
        let fields = get_fields_to_keep(&body);
        assert_eq!(fields.len(), 2);
    }

    #[test]
    fn rejects_spoofed_event_grid_url() {
        let body = json!([{
            "eventType": "Microsoft.EventGrid.SubscriptionValidationEvent",
            "data": {
                "validationCode": "code-1",
                "validationUrl": "https://evil.example.com/eventsubscriptions/mysub/validate?token=abc"
            }
        }]);
        assert!(find(&body).is_none());
        assert!(get_fields_to_keep(&body).is_empty());
    }

    #[test]
    fn restores_only_existing_confirmation_fields() {
        let original = json!({
            "Type": "SubscriptionConfirmation",
            "Token": "real-sns-token",
            "TopicArn": "arn:aws:sns:us-west-2:123456789012:MyTopic",
            "SubscribeURL": "https://sns.us-west-2.amazonaws.com/?Action=ConfirmSubscription&TopicArn=arn:aws:sns:us-west-2:123456789012:MyTopic&Token=real-sns-token",
            "Signature": "real-sig"
        });
        let redacted = json!({
            "Type": "SubscriptionConfirmation",
            "Token": "[REDACTED]",
            "TopicArn": "arn:aws:sns:us-west-2:123456789012:MyTopic",
            "SubscribeURL": "https://sns.us-west-2.amazonaws.com/?Action=ConfirmSubscription&TopicArn=arn:aws:sns:us-west-2:123456789012:MyTopic&Token=[REDACTED]",
            "Signature": "[REDACTED]"
        });
        let fields = get_fields_to_keep(&original);
        let kept = apply_fields_to_keep(&redacted, &fields);
        assert_eq!(kept["Token"], "real-sns-token");
        assert_eq!(kept["SubscribeURL"], original["SubscribeURL"]);
        assert_eq!(kept["Signature"], "[REDACTED]");
    }
}
