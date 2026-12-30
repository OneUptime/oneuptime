//! Cloud connection streaming (`#14158`), Cloud Resource added metrics (`#14159`),
//! connection/credential hooks, and caller-scoped cloud RBAC (`#13942`).

pub(super) use crate::live_clients::normalize_device_management_provider;
pub(super) use crate::DomainError;
pub(super) use async_trait::async_trait;
pub(super) use chrono::{DateTime, SecondsFormat, Utc};
pub(super) use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
pub(super) use ou_http_kit::ssrf::{
    classify_ip, is_forbidden_hostname, is_private_hostname, AddressTier,
};
pub(super) use ou_model_hooks::WebhookAddresses;
pub(super) use rand::RngCore;
pub(super) use serde::{Deserialize, Serialize};
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::PgPool;
pub(super) use std::collections::{BTreeMap, HashSet};
pub(super) use std::net::IpAddr;
pub(super) use std::sync::Arc;
pub(super) use url::Url;
pub(super) use uuid::Uuid;

mod added_metrics;
pub(crate) mod cloud_settings;
mod connection_hooks;
pub(crate) mod connection_settings;
#[cfg(test)]
mod tests;

pub use added_metrics::*;
pub use connection_hooks::*;

/// Registers the connection, secret-merging, credential, notification-settings, and custom
/// notification channel model hooks (`#14467` Findings 3, 4, 6, 7) into `registry`, using
/// `webhook_addresses` for `ProjectCallSMSConfig` outbound target validation.
pub fn register_connection_and_credential_hooks_with_webhooks(
    registry: &mut PgHookRegistry,
    webhook_addresses: WebhookAddresses,
) -> Result<(), HookRegistryError> {
    registry.register_additional("CloudConnection", Arc::new(CloudConnectionHooks))?;
    registry.register_additional(
        "NetworkControllerConnection",
        Arc::new(NetworkControllerConnectionHooks),
    )?;
    registry.register_additional(
        "DeviceManagementConnection",
        Arc::new(DeviceManagementConnectionHooks),
    )?;
    registry.register_additional("AuditLogExport", Arc::new(AuditLogExportHooks))?;
    registry.register_additional("VideoCallConnection", Arc::new(VideoCallConnectionHooks))?;
    crate::notification_settings::register_notification_setting_hooks_with_webhooks(
        registry,
        webhook_addresses,
    )?;
    crate::custom_channels::register_custom_channel_hooks(registry)?;
    Ok(())
}

/// Registers the connection, secret-merging, credential, notification-settings, and custom
/// notification channel model hooks (`#14467` Findings 3, 4, 6, 7) into `registry`.
pub fn register_connection_and_credential_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    register_connection_and_credential_hooks_with_webhooks(registry, WebhookAddresses::default())
}

/// How long a replaced stream key keeps working (24 hours, Node's `CLOUD_STREAM_PREVIOUS_KEY_GRACE_MS`).
pub const CLOUD_STREAM_PREVIOUS_KEY_GRACE_MS: i64 = 24 * 60 * 60 * 1000;

/// Maximum replaced stream keys kept working concurrently (`CLOUD_STREAM_MAX_PREVIOUS_KEYS`).
pub const CLOUD_STREAM_MAX_PREVIOUS_KEYS: usize = 3;

/// Prefix of a GCP Pub/Sub push service account ID (`CLOUD_STREAM_PUSH_SERVICE_ACCOUNT_PREFIX`).
pub const CLOUD_STREAM_PUSH_SERVICE_ACCOUNT_PREFIX: &str = "oneuptime-push";

/// Maximum added metrics applying to a single cloud resource (`CLOUD_MAX_ADDED_METRICS_PER_RESOURCE`).
pub const CLOUD_MAX_ADDED_METRICS_PER_RESOURCE: usize = 10;

/// Maximum added metrics stored on a single cloud connection (`CLOUD_MAX_ADDED_METRICS_PER_CONNECTION`).
pub const CLOUD_MAX_ADDED_METRICS_PER_CONNECTION: usize = 50;

/// The values of its dimension a split addition is read for, at most, per resource each read
/// (#9808): Azure Monitor's own default for a split read (`top`), the busiest first; on AWS each
/// value is a metric read, and on Google Cloud a time series, so this bounds what a split costs
/// and stores (`CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES`).
pub const CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES: usize = 10;

/// Exact Node refusal when a non-Azure connection calls `start-streaming`.
pub const AZURE_ONLY_STREAMING_MESSAGE: &str =
    "Only Azure connections are read from their event hubs.";

/// Exact Node refusal when `hostSubscriptionId` is missing or not a UUID.
pub const HOST_SUBSCRIPTION_REQUIRED_MESSAGE: &str =
    "Give the subscription the event hubs are in, as its ID.";

/// Exact Node refusal when a GCP connection lacks a valid `config.keyProjectId`.
pub const GCP_MISSING_KEY_PROJECT_MESSAGE: &str =
    "This connection does not say which project its service account is from. Save the connection again with its key to stream.";

/// Exact Node refusal when a caller cannot read the cloud resource (missing or blocked by labels).
pub const CLOUD_RESOURCE_NOT_FOUND_MESSAGE: &str =
    "This cloud resource was not found in the project.";

/// Exact Node refusal when an added metric hits the 10-per-resource cap.
pub const ADDED_METRIC_RESOURCE_FULL: &str =
    "This resource already has 10 added metrics read for it. Remove one to add another.";

/// Exact Node refusal when an added metric hits the 50-per-connection cap.
pub const ADDED_METRIC_CONNECTION_FULL: &str =
    "This cloud connection already reads 50 added metrics. Remove one to add another.";

/// Exact Node refusal when an added metric is already read for this resource.
pub const ADDED_METRIC_ALREADY_READ: &str =
    "Its cloud connection already reads this metric for this resource.";

/// Exact Node refusal when an added metric's fields are invalid.
pub const ADDED_METRIC_INVALID: &str =
    "This metric cannot be added: its cloud did not list it for this resource.";

/// Exact Node refusal when `splitBy` is invalid.
pub const ADDED_METRIC_INVALID_SPLIT: &str =
    "This metric cannot be split that way: its cloud did not list that dimension for it. Pick one of the dimensions listed.";

/// Exact Node refusal when `keep-for` targets a non-type-wide metric.
pub const KEEP_FOR_NOT_TYPE_WIDE: &str =
    "This metric is not added for every resource of its type, so there is nothing to keep it for. Remove it instead.";

/// Exact Node refusal when `keep-for` names no resources.
pub const KEEP_FOR_NONE: &str = "Pick the resources to keep this metric for: none were named.";

/// Exact Node refusal when `keep-for` names a resource not of the connection/type.
pub const KEEP_FOR_OTHER_RESOURCE: &str =
    "This metric can be kept only for resources of its type that this cloud connection reads. Open the list again and pick from it.";

/// Exact Node refusal when a `keep-for` target resource lacks provider identifiers.
pub const KEEP_FOR_UNKNOWN_RESOURCE: &str =
    "One of those resources is not known well enough yet to read this metric for it alone: what its cloud knows it by arrives with its next metrics. Keep the metric for every resource for now.";

/// Exact Node refusal when `keep-for` would exceed the 50-per-connection cap.
pub const KEEP_FOR_CONNECTION_FULL: &str =
    "Kept for each of those resources on its own, this cloud connection would read more than 50 added metrics. Remove another added metric first, or keep this one for every resource.";

const AWS_ADDED_METRIC_STATISTICS: &[&str] = &["Average", "Sum", "Maximum", "Minimum"];
const AZURE_ADDED_METRIC_AGGREGATIONS: &[&str] =
    &["Average", "Total", "Maximum", "Minimum", "Count"];
const AZURE_ADDED_METRIC_GRAINS: &[&str] = &["PT1M", "PT5M", "PT15M", "PT30M", "PT1H"];
const GCP_ADDED_METRIC_ALIGNERS: &[&str] = &[
    "ALIGN_MEAN",
    "ALIGN_MAX",
    "ALIGN_RATE",
    "ALIGN_PERCENTILE_95",
    "ALIGN_FRACTION_TRUE",
];
const GCP_SPLIT_ALIGNERS: &[&str] = &["ALIGN_RATE", "ALIGN_MEAN"];

const MAX_NAME_LENGTH: usize = 256;
const MAX_FIELD_LENGTH: usize = 512;

/// Normalizes a cloud provider string to `"aws"`, `"azure"`, or `"gcp"`.
pub fn normalize_cloud_provider(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "aws" | "amazon" => Some("aws"),
        "azure" => Some("azure"),
        "gcp" | "google" | "google_cloud" | "googlecloud" => Some("gcp"),
        _ => None,
    }
}

/// Formats epoch milliseconds as RFC 3339 with millisecond precision (`Z`).
pub fn iso_millis(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Generates a new plaintext stream key `oucs_<connectionId_lower>_<64hex>` and its plain SHA-256 hex digest (`#14158`).
pub fn generate_cloud_stream_key(connection_id: &str) -> (String, String) {
    let mut secret = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut secret);
    let key = format!(
        "oucs_{}_{}",
        connection_id.trim().to_ascii_lowercase(),
        hex::encode(secret)
    );
    let hash = sha256_hex(&key);
    (key, hash)
}

/// Plain lowercase hex SHA-256 of `input`.
pub fn sha256_hex(input: &str) -> String {
    ou_crypto::sha256_hex(input.as_bytes())
}

pub(crate) fn is_lower_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_domain_name(value: &str, min_labels: usize) -> bool {
    if value.is_empty() || value.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = value.split('.').collect();
    if labels.len() < min_labels {
        return false;
    }
    for label in labels {
        if label.is_empty() || label.len() > 63 {
            return false;
        }
        if label.starts_with('-') || label.ends_with('-') {
            return false;
        }
        if !label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return false;
        }
    }
    true
}

/// Matches Node's `isGcpProjectId` (`Types/CloudConnection/CloudStream.ts`).
pub fn is_gcp_project_id(value: &str) -> bool {
    let (domain, id) = match value.rfind(':') {
        Some(colon) => (&value[..colon], &value[colon + 1..]),
        None => ("", value),
    };
    if !domain.is_empty() && !is_domain_name(domain, 2) {
        return false;
    }
    if value.contains(':') && domain.is_empty() {
        return false;
    }
    if id.len() < 6 || id.len() > 30 || id.ends_with('-') {
        return false;
    }
    let bytes = id.as_bytes();
    if !bytes.first().is_some_and(u8::is_ascii_lowercase) {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// First 8 lowercase hex characters of `connection_id` (`getCloudStreamSuffix`).
pub fn get_cloud_stream_suffix(connection_id: &str) -> String {
    connection_id
        .bytes()
        .map(|b| b.to_ascii_lowercase())
        .filter(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
        .take(8)
        .map(char::from)
        .collect()
}

/// Derives Node's exact GCP Pub/Sub push service account email (`getCloudStreamPushServiceAccountEmail`).
pub fn get_cloud_stream_push_service_account_email(
    connection_id: &str,
    project_id: &str,
) -> Option<String> {
    let pid = project_id.trim().to_ascii_lowercase();
    let suffix = get_cloud_stream_suffix(connection_id);
    if !is_gcp_project_id(&pid) || suffix.len() != 8 {
        return None;
    }
    let sa_domain = match pid.rfind(':') {
        Some(colon) => format!("{}.{}", &pid[colon + 1..], &pid[..colon]),
        None => pid,
    };
    Some(format!(
        "{CLOUD_STREAM_PUSH_SERVICE_ACCOUNT_PREFIX}-{suffix}@{sa_domain}.iam.gserviceaccount.com"
    ))
}

/// Extracts and validates the GCP push service account email from `CloudConnection.config`.
pub fn extract_gcp_push_service_account(
    connection_id: &str,
    config: Option<&Value>,
) -> Result<String, DomainError> {
    let project_id = config
        .and_then(|v| v.get("keyProjectId"))
        .and_then(Value::as_str)
        .unwrap_or("");
    get_cloud_stream_push_service_account_email(connection_id, project_id)
        .ok_or_else(|| DomainError::BadData(GCP_MISSING_KEY_PROJECT_MESSAGE.to_string()))
}

/// Outcome of rotating a cloud connection's stream key (`#14158`).
#[derive(Debug, Clone)]
pub struct StreamKeyRotationOutcome {
    pub created_at: String,
    pub previous_key_works_until: Option<String>,
    pub push_service_account: Option<String>,
}

/// Rotates `CloudConnection.streamKeyHashes` matching Node's `rotateCloudStreamKeyHashes` (`#14158`).
pub fn rotate_cloud_stream_key_hashes(
    existing: Option<&Value>,
    new_hash: &str,
    now_ms: i64,
    push_service_account: Option<&str>,
) -> (Value, StreamKeyRotationOutcome) {
    let created_at = iso_millis(now_ms);
    let expires_at = iso_millis(now_ms + CLOUD_STREAM_PREVIOUS_KEY_GRACE_MS);

    let mut previous: Vec<Value> = Vec::new();
    if let Some(obj) = existing.and_then(Value::as_object) {
        if let Some(cur_hash) = obj
            .get("current")
            .and_then(|c| c.get("hash"))
            .and_then(Value::as_str)
            .filter(|h| is_lower_sha256_hex(h))
        {
            previous.push(json!({ "hash": cur_hash, "expiresAt": expires_at }));
        }
        if let Some(prev_arr) = obj.get("previous").and_then(Value::as_array) {
            for item in prev_arr {
                if previous.len() >= CLOUD_STREAM_MAX_PREVIOUS_KEYS {
                    break;
                }
                let Some(h) = item
                    .get("hash")
                    .and_then(Value::as_str)
                    .filter(|h| is_lower_sha256_hex(h))
                else {
                    continue;
                };
                let Some(exp_str) = item.get("expiresAt").and_then(Value::as_str) else {
                    continue;
                };
                let Ok(exp_dt) = DateTime::parse_from_rfc3339(exp_str) else {
                    continue;
                };
                if exp_dt.timestamp_millis() <= now_ms {
                    continue;
                }
                if previous
                    .iter()
                    .any(|p| p.get("hash").and_then(Value::as_str) == Some(h))
                {
                    continue;
                }
                previous.push(json!({ "hash": h, "expiresAt": exp_str }));
            }
        }
    }

    let previous_key_works_until = previous
        .first()
        .and_then(|p| p.get("expiresAt"))
        .and_then(Value::as_str)
        .map(str::to_string);

    let mut out = Map::new();
    out.insert(
        "current".to_string(),
        json!({ "hash": new_hash, "createdAt": created_at }),
    );
    if !previous.is_empty() {
        out.insert("previous".to_string(), Value::Array(previous));
    }
    if let Some(sa) = push_service_account {
        out.insert(
            "pushServiceAccount".to_string(),
            Value::String(sa.to_string()),
        );
    }

    (
        Value::Object(out),
        StreamKeyRotationOutcome {
            created_at,
            previous_key_works_until,
            push_service_account: push_service_account.map(str::to_string),
        },
    )
}

/// Builds Azure `streamState`, preserving `offsets` when `hostSubscriptionId` is unchanged (`#14158`).
pub fn build_azure_stream_state(
    existing: Option<&Value>,
    raw_host_subscription_id: &str,
) -> Result<Value, DomainError> {
    let trimmed = raw_host_subscription_id.trim();
    let parsed = Uuid::parse_str(trimmed)
        .map_err(|_| DomainError::BadData(HOST_SUBSCRIPTION_REQUIRED_MESSAGE.to_string()))?;
    let sub_id = parsed.to_string();

    let preserved_offsets = existing
        .and_then(Value::as_object)
        .filter(|obj| {
            obj.get("hostSubscriptionId")
                .and_then(Value::as_str)
                .is_some_and(|prev| prev.trim().eq_ignore_ascii_case(&sub_id))
        })
        .and_then(|obj| obj.get("offsets"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    Ok(json!({
        "hostSubscriptionId": sub_id,
        "offsets": Value::Object(preserved_offsets),
    }))
}

#[cfg(test)]
mod mod_helpers_coverage_push_tests {
    use super::*;

    #[test]
    fn cloud_parity_mod_helpers_cover_domain_gcp_rotation_and_azure_stream_edges(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(normalize_cloud_provider("Amazon"), Some("aws"));
        assert_eq!(normalize_cloud_provider("GoogleCloud"), Some("gcp"));
        assert_eq!(normalize_cloud_provider("azure"), Some("azure"));
        assert_eq!(normalize_cloud_provider("oracle"), None);

        // is_domain_name & is_gcp_project_id edge cases
        assert!(!is_domain_name("", 2));
        assert!(!is_domain_name(&"a".repeat(254), 1));
        assert!(!is_domain_name("singlelabel", 2));
        assert!(!is_domain_name("bad..domain", 2));
        assert!(!is_domain_name(&format!("{}.com", "a".repeat(64)), 2));
        assert!(!is_domain_name("-bad.com", 2));
        assert!(!is_domain_name("bad-.com", 2));
        assert!(!is_domain_name("BAD.com", 2));
        assert!(is_domain_name("acme.example.com", 2));

        assert!(!is_gcp_project_id(":my-project"));
        assert!(!is_gcp_project_id("single:my-project"));
        assert!(!is_gcp_project_id("short"));
        assert!(!is_gcp_project_id("1starts-with-digit"));
        assert!(!is_gcp_project_id("ends-with-dash-"));
        assert!(!is_gcp_project_id("has_underscore"));
        assert!(is_gcp_project_id("example.com:my-project-1"));

        let sa = get_cloud_stream_push_service_account_email(
            "12345678-aaaa-bbbb-cccc-1234567890ab",
            "example.com:my-project-1",
        );
        assert_eq!(
            sa.as_deref(),
            Some("oneuptime-push-12345678@my-project-1.example.com.iam.gserviceaccount.com")
        );
        assert!(get_cloud_stream_push_service_account_email("short", "my-project-1").is_none());
        assert!(extract_gcp_push_service_account("12345678-aaaa", None).is_err());

        // rotate_cloud_stream_key_hashes: expired, duplicate, malformed, max cap, push SA
        let (k1, h1) = generate_cloud_stream_key("ABCDEF12-3456");
        assert!(k1.starts_with("oucs_abcdef12-3456_"));
        let h2 = sha256_hex("key2");
        let h3 = sha256_hex("key3");
        let h4 = sha256_hex("key4");
        let now_ms = 1_800_000_000_000i64;
        let future = iso_millis(now_ms + 3_600_000);
        let past = iso_millis(now_ms - 1_000);
        let existing = json!({
            "current": { "hash": h1 },
            "previous": [
                { "hash": "not-hex", "expiresAt": future },
                { "hash": h2 },
                { "hash": h2, "expiresAt": "not-a-date" },
                { "hash": h2, "expiresAt": past },
                { "hash": h1, "expiresAt": future },
                { "hash": h2, "expiresAt": future },
                { "hash": h3, "expiresAt": future },
                { "hash": h4, "expiresAt": future }
            ]
        });
        let (rotated, outcome) =
            rotate_cloud_stream_key_hashes(Some(&existing), &h4, now_ms, Some("sa@p.iam"));
        assert_eq!(outcome.push_service_account.as_deref(), Some("sa@p.iam"));
        assert!(outcome.previous_key_works_until.is_some());
        assert_eq!(
            rotated["previous"].as_array().map(Vec::len),
            Some(CLOUD_STREAM_MAX_PREVIOUS_KEYS)
        );

        // build_azure_stream_state preserves offsets when subscription matches case-insensitively, drops otherwise
        let sub = Uuid::new_v4().to_string();
        assert!(build_azure_stream_state(None, "not-a-uuid").is_err());
        let kept = build_azure_stream_state(
            Some(&json!({"hostSubscriptionId": sub.to_uppercase(), "offsets": {"ns1": {"0": 7}}})),
            &sub,
        )?;
        assert_eq!(kept["offsets"]["ns1"]["0"], 7);
        let reset = build_azure_stream_state(
            Some(
                &json!({"hostSubscriptionId": Uuid::new_v4().to_string(), "offsets": {"ns1": {"0": 7}}}),
            ),
            &sub,
        )?;
        assert_eq!(reset["offsets"], json!({}));
        Ok(())
    }
}
