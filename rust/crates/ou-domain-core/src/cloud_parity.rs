//! Exact Node parity helpers for Cloud Connection streaming (`#14158`),
//! Cloud Resource added metrics (`#14159`), and caller-scoped cloud RBAC (`#13942`).

use crate::DomainError;
use chrono::{DateTime, SecondsFormat, Utc};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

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

/// Exact Node refusal when a non-AWS/GCP connection asks for a stream key.
pub const STREAMS_WITHOUT_A_KEY_MESSAGE: &str =
    "Only AWS, Azure and Google Cloud connections stream, and only AWS and Google Cloud with a stream key.";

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
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    hex::encode(hasher.finalize())
}

fn is_lower_sha256_hex(value: &str) -> bool {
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

// ============================================================================
// Cloud Added Metrics (`#14159`)
// ============================================================================

/// A CloudWatch dimension attached to an AWS added metric.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudAddedMetricDimension {
    pub name: String,
    pub value: String,
}

/// Node's exact `CloudAddedMetric` stored in `CloudConnection.addedMetrics.metrics[]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudAddedMetric {
    pub key: String,
    pub provider: String,
    pub scope: String,
    pub resource_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloud_resource_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub azure_resource_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<Vec<CloudAddedMetricDimension>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_labels: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    pub name: String,
    pub aggregation: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grain: Option<String>,
    pub unit: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_label_keys: Option<Vec<String>>,
    pub added_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_by_user_id: Option<String>,
}

/// Sibling `CloudResource` metadata used for per-resource caps and `keep-for` conversion.
#[derive(Debug, Clone)]
pub struct CloudResourceSibling {
    pub id: String,
    pub account_id: Option<String>,
    pub region: Option<String>,
    pub provider_resource_id: Option<String>,
    pub telemetry_attributes: Option<Value>,
}

/// Resolved cloud resource + connection context read under caller RBAC (`#14159`, `#13942`).
#[derive(Debug, Clone)]
pub struct CloudResourceMetricsContext {
    pub resource_id: String,
    pub project_id: String,
    pub name: String,
    pub provider: String,
    pub resource_type: String,
    pub account_id: Option<String>,
    pub region: Option<String>,
    pub provider_resource_id: Option<String>,
    pub telemetry_attributes: Option<Value>,
    pub connection_id: Option<String>,
    pub read_interval_in_minutes: u32,
    pub added_metrics: Vec<CloudAddedMetric>,
    pub sibling_resources: Vec<CloudResourceSibling>,
}

/// Input to add a metric to a cloud resource or its resource type.
#[derive(Debug, Clone)]
pub struct AddCloudMetricInput {
    pub name: String,
    pub scope: String,
    pub namespace: Option<String>,
    pub aggregation: Option<String>,
    pub split_by: Option<String>,
    pub grain: Option<String>,
    pub unit: Option<String>,
    pub user_id: Option<String>,
    pub now_ms: i64,
}

/// Computes Node's canonical `getCloudAddedMetricKey`.
pub fn get_cloud_added_metric_key(
    scope: &str,
    resource_type: &str,
    cloud_resource_id: Option<&str>,
    namespace: Option<&str>,
    name: &str,
) -> String {
    let rid = if scope == "resource" {
        cloud_resource_id.unwrap_or("").trim().to_ascii_lowercase()
    } else {
        String::new()
    };
    format!(
        "{}|{}|{}|{}|{}",
        scope.trim().to_ascii_lowercase(),
        resource_type.trim().to_ascii_lowercase(),
        rid,
        namespace.unwrap_or("").trim().to_ascii_lowercase(),
        name.trim().to_ascii_lowercase(),
    )
}

fn is_gcp_metric_type(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'.' | b'_' | b'/' | b'-'))
}

fn is_gcp_resource_type(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'.')
}

fn is_gcp_label_key(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

fn is_gcp_filter_label(key: &str, value: &str) -> bool {
    is_gcp_label_key(key) && !value.contains('"') && !value.contains('\\')
}

/// Validates a `splitBy` dimension name for a given cloud provider (`isCloudAddedMetricSplit`).
pub fn is_cloud_added_metric_split(provider: &str, split_by: &str) -> bool {
    match provider {
        "azure" => {
            !split_by.is_empty()
                && split_by.len() <= 64
                && split_by.as_bytes()[0].is_ascii_alphabetic()
                && split_by.bytes().all(|b| b.is_ascii_alphanumeric())
        }
        "aws" => {
            !split_by.is_empty()
                && split_by.len() <= 255
                && split_by.trim() == split_by
                && split_by.chars().all(|c| (c as u32) >= 32)
        }
        "gcp" => is_gcp_label_key(split_by),
        _ => false,
    }
}

/// Default aggregation/statistic/aligner for a cloud provider and metric name.
pub fn default_aggregation_for_provider(provider: &str, name: &str) -> &'static str {
    match provider {
        "aws" => {
            let lower = name.trim().to_ascii_lowercase();
            let is_count_like = lower.ends_with("count")
                || lower.ends_with("bytes")
                || lower.ends_with("errors")
                || lower.ends_with("error")
                || lower.ends_with("requests")
                || lower.ends_with("packets")
                || lower.ends_with("in")
                || lower.ends_with("out")
                || lower.ends_with("ops")
                || lower.ends_with("invocations");
            if is_count_like && !lower.contains("utilization") && !lower.contains("percent") {
                "Sum"
            } else {
                "Average"
            }
        }
        "azure" => "Average",
        "gcp" => "ALIGN_MEAN",
        _ => "Average",
    }
}

/// Default CloudWatch namespace derived from an AWS resource type.
pub fn default_aws_namespace_for_type(resource_type: &str) -> String {
    let trimmed = resource_type.trim();
    if let Some(rest) = trimmed.strip_prefix("AWS::") {
        if let Some(service) = rest.split("::").next().filter(|s| !s.is_empty()) {
            return format!("AWS/{service}");
        }
    }
    "AWS/EC2".to_string()
}

/// Defensively reads stored `CloudConnection.addedMetrics` JSON (`readCloudAddedMetrics`).
pub fn read_cloud_added_metrics(value: Option<&Value>) -> Vec<CloudAddedMetric> {
    let Some(raw) = value else {
        return Vec::new();
    };
    let list = if let Some(obj) = raw.as_object() {
        obj.get("metrics").and_then(Value::as_array)
    } else {
        raw.as_array()
    };
    let Some(arr) = list else {
        return Vec::new();
    };

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in arr.iter().take(CLOUD_MAX_ADDED_METRICS_PER_CONNECTION) {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(provider_raw) = obj.get("provider").and_then(Value::as_str) else {
            continue;
        };
        let Some(provider) = normalize_cloud_provider(provider_raw) else {
            continue;
        };
        let scope = match obj.get("scope").and_then(Value::as_str) {
            Some("resource") => "resource",
            Some("type") => "type",
            _ => continue,
        };
        let Some(name) = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let resource_type = obj
            .get("resourceType")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let cloud_resource_id = obj
            .get("cloudResourceId")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        if scope == "resource" && cloud_resource_id.is_none() {
            continue;
        }
        let namespace = obj
            .get("namespace")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let aggregation = obj
            .get("aggregation")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default_aggregation_for_provider(provider, name))
            .to_string();
        let unit = obj
            .get("unit")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let added_at = obj
            .get("addedAt")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("")
            .to_string();
        let split_by = obj
            .get("splitBy")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && is_cloud_added_metric_split(provider, s))
            .map(str::to_string);
        let grain = obj
            .get("grain")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let azure_resource_id = obj
            .get("azureResourceId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let account_id = obj
            .get("accountId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let region = obj
            .get("region")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let added_by_user_id = obj
            .get("addedByUserId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let dimensions = obj
            .get("dimensions")
            .and_then(Value::as_array)
            .map(|dims| {
                dims.iter()
                    .take(30)
                    .filter_map(|d| {
                        let dobj = d.as_object()?;
                        let dn = dobj
                            .get("name")
                            .and_then(Value::as_str)?
                            .trim()
                            .chars()
                            .take(MAX_FIELD_LENGTH)
                            .collect::<String>();
                        if dn.is_empty() {
                            return None;
                        }
                        let dv = dobj
                            .get("value")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .chars()
                            .take(MAX_FIELD_LENGTH)
                            .collect::<String>();
                        Some(CloudAddedMetricDimension {
                            name: dn,
                            value: dv,
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .filter(|d| !d.is_empty());
        let resource_labels = obj
            .get("resourceLabels")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .take(30)
                    .filter_map(|(k, v)| {
                        let vs = v.as_str()?;
                        if k.is_empty() {
                            return None;
                        }
                        Some((
                            k.clone(),
                            vs.chars().take(MAX_FIELD_LENGTH).collect::<String>(),
                        ))
                    })
                    .collect::<BTreeMap<_, _>>()
            })
            .filter(|m| !m.is_empty());
        let resource_label_keys = obj
            .get("resourceLabelKeys")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .take(30)
                    .filter_map(Value::as_str)
                    .filter(|k| is_gcp_label_key(k))
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .filter(|v| !v.is_empty());

        let key = get_cloud_added_metric_key(
            scope,
            &resource_type,
            cloud_resource_id.as_deref(),
            namespace.as_deref(),
            name,
        );
        if seen.insert(key.clone()) {
            out.push(CloudAddedMetric {
                key,
                provider: provider.to_string(),
                scope: scope.to_string(),
                resource_type,
                cloud_resource_id,
                azure_resource_id,
                account_id,
                region,
                dimensions,
                resource_labels,
                namespace,
                name: name.to_string(),
                aggregation,
                grain,
                unit,
                split_by,
                resource_label_keys,
                added_at,
                added_by_user_id,
            });
        }
    }
    out
}

/// Serializes added metrics into `{ "metrics": [...] }` for `CloudConnection.addedMetrics`.
pub fn to_stored_cloud_added_metrics(metrics: &[CloudAddedMetric]) -> Value {
    json!({ "metrics": metrics })
}

/// Returns all additions applying to one resource (its type's and its own), preserving order.
pub fn get_cloud_added_metrics_of_resource(
    added: &[CloudAddedMetric],
    resource_type: &str,
    cloud_resource_id: &str,
) -> Vec<CloudAddedMetric> {
    let rtype = resource_type.trim().to_ascii_lowercase();
    let rid = cloud_resource_id.trim().to_ascii_lowercase();
    added
        .iter()
        .filter(|m| {
            m.resource_type.trim().eq_ignore_ascii_case(&rtype)
                && (m.scope == "type"
                    || (!rid.is_empty()
                        && m.cloud_resource_id
                            .as_deref()
                            .is_some_and(|c| c.trim().eq_ignore_ascii_case(&rid))))
        })
        .cloned()
        .collect()
}

/// Returns type-wide additions for `resource_type`.
pub fn get_cloud_added_metrics_of_type(
    added: &[CloudAddedMetric],
    resource_type: &str,
) -> Vec<CloudAddedMetric> {
    let rtype = resource_type.trim().to_ascii_lowercase();
    added
        .iter()
        .filter(|m| m.scope == "type" && m.resource_type.trim().eq_ignore_ascii_case(&rtype))
        .cloned()
        .collect()
}

fn is_same_added_metric(a: &CloudAddedMetric, b: &CloudAddedMetric) -> bool {
    a.resource_type
        .trim()
        .eq_ignore_ascii_case(b.resource_type.trim())
        && a.namespace
            .as_deref()
            .unwrap_or("")
            .trim()
            .eq_ignore_ascii_case(b.namespace.as_deref().unwrap_or("").trim())
        && a.name.trim().eq_ignore_ascii_case(b.name.trim())
}

/// Validates a `CloudAddedMetric` matching Node's `validateCloudAddedMetric`.
pub fn validate_cloud_added_metric(metric: &CloudAddedMetric) -> Result<(), DomainError> {
    if metric.name.is_empty() || metric.name.len() > MAX_NAME_LENGTH {
        return Err(DomainError::BadData(ADDED_METRIC_INVALID.to_string()));
    }
    if let Some(ref split) = metric.split_by {
        if !is_cloud_added_metric_split(&metric.provider, split) {
            return Err(DomainError::BadData(ADDED_METRIC_INVALID_SPLIT.to_string()));
        }
    }
    if metric.provider == "gcp" && metric.split_by.is_some() {
        let valid_aligner = GCP_SPLIT_ALIGNERS.contains(&metric.aggregation.as_str());
        let has_keys = metric
            .resource_label_keys
            .as_ref()
            .is_some_and(|k| !k.is_empty());
        if !valid_aligner || !has_keys {
            return Err(DomainError::BadData(ADDED_METRIC_INVALID_SPLIT.to_string()));
        }
    }

    match metric.provider.as_str() {
        "azure" => {
            let grain_upper = metric.grain.as_deref().unwrap_or("").to_ascii_uppercase();
            if metric.name.contains(',')
                || !AZURE_ADDED_METRIC_AGGREGATIONS.contains(&metric.aggregation.as_str())
                || !AZURE_ADDED_METRIC_GRAINS.contains(&grain_upper.as_str())
            {
                return Err(DomainError::BadData(ADDED_METRIC_INVALID.to_string()));
            }
            if metric.scope == "resource"
                && metric
                    .azure_resource_id
                    .as_deref()
                    .is_none_or(|s| s.trim().is_empty())
            {
                return Err(DomainError::BadData(ADDED_METRIC_INVALID.to_string()));
            }
            Ok(())
        }
        "aws" => {
            if metric
                .namespace
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
                || !AWS_ADDED_METRIC_STATISTICS.contains(&metric.aggregation.as_str())
            {
                return Err(DomainError::BadData(ADDED_METRIC_INVALID.to_string()));
            }
            if metric.scope == "resource"
                && (metric.region.as_deref().is_none_or(|s| s.trim().is_empty())
                    || metric
                        .account_id
                        .as_deref()
                        .is_none_or(|s| s.trim().is_empty())
                    || metric.dimensions.as_ref().is_none_or(Vec::is_empty))
            {
                return Err(DomainError::BadData(ADDED_METRIC_INVALID.to_string()));
            }
            Ok(())
        }
        "gcp" => {
            if !is_gcp_metric_type(&metric.name)
                || !is_gcp_resource_type(&metric.resource_type)
                || !GCP_ADDED_METRIC_ALIGNERS.contains(&metric.aggregation.as_str())
            {
                return Err(DomainError::BadData(ADDED_METRIC_INVALID.to_string()));
            }
            if metric.scope == "resource" {
                let labels = metric.resource_labels.as_ref();
                let valid_labels = labels.is_some_and(|m| {
                    !m.is_empty() && m.iter().all(|(k, v)| is_gcp_filter_label(k, v))
                });
                if metric
                    .account_id
                    .as_deref()
                    .is_none_or(|s| s.trim().is_empty())
                    || !valid_labels
                {
                    return Err(DomainError::BadData(ADDED_METRIC_INVALID.to_string()));
                }
            }
            Ok(())
        }
        _ => Err(DomainError::BadData(ADDED_METRIC_INVALID.to_string())),
    }
}

/// Adds a metric enforcing 10-per-resource / 50-per-connection caps and type-wide promotion (`#14159`).
pub fn add_cloud_added_metric(
    added: &[CloudAddedMetric],
    mut metric: CloudAddedMetric,
    sibling_resource_ids: &[String],
) -> Result<(CloudAddedMetric, Vec<CloudAddedMetric>), DomainError> {
    metric.key = get_cloud_added_metric_key(
        &metric.scope,
        &metric.resource_type,
        metric.cloud_resource_id.as_deref(),
        metric.namespace.as_deref(),
        &metric.name,
    );
    validate_cloud_added_metric(&metric)?;

    let is_type_wide = metric.scope == "type";
    // Type-wide promotion replaces resource-scoped additions of the same metric.
    let mut next: Vec<CloudAddedMetric> = added
        .iter()
        .filter(|existing| {
            !(is_type_wide
                && existing.scope == "resource"
                && is_same_added_metric(existing, &metric))
        })
        .cloned()
        .collect();

    if next.iter().any(|existing| {
        existing.key == metric.key
            || (existing.scope == "type" && is_same_added_metric(existing, &metric))
    }) {
        return Err(DomainError::BadData(ADDED_METRIC_ALREADY_READ.to_string()));
    }

    if next.len() >= CLOUD_MAX_ADDED_METRICS_PER_CONNECTION {
        return Err(DomainError::BadData(
            ADDED_METRIC_CONNECTION_FULL.to_string(),
        ));
    }

    let check_ids: Vec<&str> = if is_type_wide {
        sibling_resource_ids.iter().map(String::as_str).collect()
    } else {
        vec![metric.cloud_resource_id.as_deref().unwrap_or("")]
    };
    for rid in check_ids {
        if get_cloud_added_metrics_of_resource(&next, &metric.resource_type, rid).len()
            >= CLOUD_MAX_ADDED_METRICS_PER_RESOURCE
        {
            return Err(DomainError::BadData(ADDED_METRIC_RESOURCE_FULL.to_string()));
        }
    }
    if is_type_wide
        && get_cloud_added_metrics_of_type(&next, &metric.resource_type).len()
            >= CLOUD_MAX_ADDED_METRICS_PER_RESOURCE
    {
        return Err(DomainError::BadData(ADDED_METRIC_RESOURCE_FULL.to_string()));
    }

    next.push(metric.clone());
    Ok((metric, next))
}

/// Removes an added metric by key (`removeCloudAddedMetric`).
pub fn remove_cloud_added_metric(added: &[CloudAddedMetric], key: &str) -> Vec<CloudAddedMetric> {
    let needle = key.trim().to_ascii_lowercase();
    added
        .iter()
        .filter(|m| !m.key.trim().eq_ignore_ascii_case(&needle))
        .cloned()
        .collect()
}

type ProviderIdentifiers = (
    Option<String>,
    Option<Vec<CloudAddedMetricDimension>>,
    Option<BTreeMap<String, String>>,
);

/// Extracts provider identifiers (AWS dimensions, Azure resourceId, GCP resourceLabels) from a resource.
fn extract_resource_provider_identifiers(
    provider: &str,
    resource_id: &str,
    provider_resource_id: Option<&str>,
    telemetry_attributes: Option<&Value>,
) -> ProviderIdentifiers {
    match provider {
        "azure" => (
            provider_resource_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    telemetry_attributes
                        .and_then(|v| v.get("azure.monitor.resource_id"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                }),
            None,
            None,
        ),
        "aws" => {
            let mut dims = Vec::new();
            if let Some(obj) = telemetry_attributes.and_then(Value::as_object) {
                for (k, v) in obj {
                    if let Some(dim_name) = k.strip_prefix("aws.cloudwatch.dimension.") {
                        if let Some(val) = v.as_str().filter(|s| !s.trim().is_empty()) {
                            dims.push(CloudAddedMetricDimension {
                                name: dim_name.to_string(),
                                value: val.trim().to_string(),
                            });
                        }
                    }
                }
            }
            if dims.is_empty() {
                if let Some(prid) = provider_resource_id
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let instance_id = prid.rsplit('/').next().unwrap_or(prid);
                    dims.push(CloudAddedMetricDimension {
                        name: "InstanceId".to_string(),
                        value: instance_id.to_string(),
                    });
                } else {
                    dims.push(CloudAddedMetricDimension {
                        name: "InstanceId".to_string(),
                        value: resource_id.to_string(),
                    });
                }
            }
            (None, Some(dims), None)
        }
        "gcp" => {
            let mut labels = BTreeMap::new();
            if let Some(obj) = telemetry_attributes.and_then(Value::as_object) {
                for (k, v) in obj {
                    if let Some(lbl) = k.strip_prefix("resource.") {
                        if let Some(val) = v.as_str() {
                            if is_gcp_filter_label(lbl, val) {
                                labels.insert(lbl.to_string(), val.to_string());
                            }
                        }
                    }
                }
            }
            if labels.is_empty() {
                if let Some(prid) = provider_resource_id
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let id_val = prid.rsplit('/').next().unwrap_or(prid);
                    if is_gcp_filter_label("instance_id", id_val) {
                        labels.insert("instance_id".to_string(), id_val.to_string());
                    }
                }
            }
            let out = if labels.is_empty() {
                None
            } else {
                Some(labels)
            };
            (None, None, out)
        }
        _ => (None, None, None),
    }
}

/// Builds a `CloudAddedMetric` from a `CloudResourceMetricsContext` and request input (`#14159`).
pub fn build_cloud_added_metric_from_context(
    ctx: &CloudResourceMetricsContext,
    input: AddCloudMetricInput,
) -> Result<CloudAddedMetric, DomainError> {
    let provider = ctx.provider.as_str();
    let name = input.name.trim().to_string();
    let scope = input.scope.trim().to_ascii_lowercase();
    if scope != "resource" && scope != "type" {
        return Err(DomainError::BadData(
            "Say whether to read the metric for this resource or for every resource of its type."
                .to_string(),
        ));
    }
    let aggregation = input
        .aggregation
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| default_aggregation_for_provider(provider, &name).to_string());
    let namespace = if provider == "aws" {
        Some(
            input
                .namespace
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| default_aws_namespace_for_type(&ctx.resource_type)),
        )
    } else {
        input
            .namespace
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let grain = if provider == "azure" {
        Some(
            input
                .grain
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("PT5M")
                .to_ascii_uppercase(),
        )
    } else {
        None
    };
    let split_by = input
        .split_by
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let (azure_resource_id, dimensions, resource_labels) = if scope == "resource" {
        extract_resource_provider_identifiers(
            provider,
            &ctx.resource_id,
            ctx.provider_resource_id.as_deref(),
            ctx.telemetry_attributes.as_ref(),
        )
    } else {
        (None, None, None)
    };

    let resource_label_keys = if provider == "gcp" && split_by.is_some() {
        let mut keys: Vec<String> = resource_labels
            .as_ref()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        if keys.is_empty() {
            keys.push("instance_id".to_string());
        }
        Some(keys)
    } else {
        None
    };

    let cloud_resource_id = if scope == "resource" {
        Some(ctx.resource_id.to_ascii_lowercase())
    } else {
        None
    };
    let account_id = if scope == "resource" {
        ctx.account_id.clone()
    } else {
        None
    };
    let region = if scope == "resource" {
        ctx.region.clone()
    } else {
        None
    };
    let key = get_cloud_added_metric_key(
        &scope,
        &ctx.resource_type,
        cloud_resource_id.as_deref(),
        namespace.as_deref(),
        &name,
    );

    Ok(CloudAddedMetric {
        key,
        provider: provider.to_string(),
        scope,
        resource_type: ctx.resource_type.clone(),
        cloud_resource_id,
        azure_resource_id,
        account_id,
        region,
        dimensions,
        resource_labels,
        namespace,
        name,
        aggregation,
        grain,
        unit: input.unit.unwrap_or_default(),
        split_by,
        resource_label_keys,
        added_at: iso_millis(input.now_ms),
        added_by_user_id: input.user_id,
    })
}

/// Replaces a type-wide added metric with resource-scoped copies for `selected_ids` (`keepCloudAddedMetricFor`, `#14159`).
pub fn keep_cloud_added_metric_for(
    added: &[CloudAddedMetric],
    key: &str,
    selected_ids: &[String],
    siblings: &[CloudResourceSibling],
) -> Result<Vec<CloudAddedMetric>, DomainError> {
    let needle = key.trim().to_ascii_lowercase();
    let type_wide = added
        .iter()
        .find(|m| m.key.trim().eq_ignore_ascii_case(&needle) && m.scope == "type")
        .ok_or_else(|| DomainError::BadData(KEEP_FOR_NOT_TYPE_WIDE.to_string()))?;

    let unique_ids: Vec<String> = {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for raw in selected_ids {
            let norm = raw.trim().to_ascii_lowercase();
            if !norm.is_empty() && seen.insert(norm.clone()) {
                out.push(norm);
            }
        }
        out
    };
    if unique_ids.is_empty() {
        return Err(DomainError::BadData(KEEP_FOR_NONE.to_string()));
    }

    let rest: Vec<CloudAddedMetric> = added
        .iter()
        .filter(|m| !m.key.trim().eq_ignore_ascii_case(&type_wide.key))
        .cloned()
        .collect();
    let mut existing_keys: HashSet<String> = rest.iter().map(|m| m.key.clone()).collect();
    let mut own: Vec<CloudAddedMetric> = Vec::new();

    for rid in &unique_ids {
        let sibling = siblings
            .iter()
            .find(|s| s.id.trim().eq_ignore_ascii_case(rid))
            .ok_or_else(|| DomainError::BadData(KEEP_FOR_OTHER_RESOURCE.to_string()))?;

        let (azure_resource_id, dimensions, resource_labels) =
            extract_resource_provider_identifiers(
                &type_wide.provider,
                &sibling.id,
                sibling.provider_resource_id.as_deref(),
                sibling.telemetry_attributes.as_ref(),
            );

        let mut metric = CloudAddedMetric {
            key: String::new(),
            provider: type_wide.provider.clone(),
            scope: "resource".to_string(),
            resource_type: type_wide.resource_type.clone(),
            cloud_resource_id: Some(sibling.id.to_ascii_lowercase()),
            azure_resource_id,
            account_id: sibling.account_id.clone(),
            region: sibling.region.clone(),
            dimensions,
            resource_labels,
            namespace: type_wide.namespace.clone(),
            name: type_wide.name.clone(),
            aggregation: type_wide.aggregation.clone(),
            grain: type_wide.grain.clone(),
            unit: type_wide.unit.clone(),
            split_by: type_wide.split_by.clone(),
            resource_label_keys: type_wide.resource_label_keys.clone(),
            added_at: type_wide.added_at.clone(),
            added_by_user_id: type_wide.added_by_user_id.clone(),
        };
        metric.key = get_cloud_added_metric_key(
            &metric.scope,
            &metric.resource_type,
            metric.cloud_resource_id.as_deref(),
            metric.namespace.as_deref(),
            &metric.name,
        );
        if validate_cloud_added_metric(&metric).is_err() {
            return Err(DomainError::BadData(KEEP_FOR_UNKNOWN_RESOURCE.to_string()));
        }
        if existing_keys.insert(metric.key.clone()) {
            own.push(metric);
        }
    }

    if own.is_empty() {
        return Err(DomainError::BadData(KEEP_FOR_NONE.to_string()));
    }
    if rest.len() + own.len() > CLOUD_MAX_ADDED_METRICS_PER_CONNECTION {
        return Err(DomainError::BadData(KEEP_FOR_CONNECTION_FULL.to_string()));
    }

    let mut combined = rest;
    combined.extend(own);
    Ok(combined)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_key_generation_and_rotation_preserve_24h_previous_keys() {
        let conn_id = "cc000000-0000-4000-8000-000000000001";
        let (k1, h1) = generate_cloud_stream_key(conn_id);
        assert!(k1.starts_with("oucs_cc000000-0000-4000-8000-000000000001_"));
        assert_eq!(k1.len(), "oucs_".len() + 36 + 1 + 64);
        assert_eq!(h1, sha256_hex(&k1));
        assert_eq!(h1.len(), 64);

        let t1 = 1_767_571_200_000_i64;
        let (hashes1, out1) = rotate_cloud_stream_key_hashes(None, &h1, t1, None);
        assert_eq!(out1.previous_key_works_until, None);
        assert_eq!(hashes1["current"]["hash"], h1);

        let (_, h2) = generate_cloud_stream_key(conn_id);
        let t2 = t1 + 60_000;
        let (hashes2, out2) = rotate_cloud_stream_key_hashes(
            Some(&hashes1),
            &h2,
            t2,
            Some("oneuptime-push-cc000000@my-gcp-proj.iam.gserviceaccount.com"),
        );
        assert_eq!(hashes2["current"]["hash"], h2);
        assert_eq!(hashes2["previous"][0]["hash"], h1);
        assert_eq!(
            out2.previous_key_works_until,
            Some(iso_millis(t2 + CLOUD_STREAM_PREVIOUS_KEY_GRACE_MS))
        );
        assert_eq!(
            hashes2["pushServiceAccount"],
            "oneuptime-push-cc000000@my-gcp-proj.iam.gserviceaccount.com"
        );
    }

    #[test]
    fn gcp_push_service_account_handles_standard_and_domain_scoped_projects() {
        let conn = "a1b2c3d4-1111-4222-8333-444455556666";
        assert_eq!(
            get_cloud_stream_push_service_account_email(conn, "my-prod-123"),
            Some("oneuptime-push-a1b2c3d4@my-prod-123.iam.gserviceaccount.com".to_string())
        );
        assert_eq!(
            get_cloud_stream_push_service_account_email(conn, "example.com:my-prod-123"),
            Some(
                "oneuptime-push-a1b2c3d4@my-prod-123.example.com.iam.gserviceaccount.com"
                    .to_string()
            )
        );
        assert_eq!(
            get_cloud_stream_push_service_account_email(conn, "bad"),
            None
        );
    }

    #[test]
    fn azure_stream_state_preserves_offsets_for_same_subscription() -> Result<(), DomainError> {
        let sub1 = "11111111-1111-4111-8111-111111111111";
        let sub2 = "22222222-2222-4222-8222-222222222222";
        let existing = json!({
            "hostSubscriptionId": sub1,
            "offsets": { "hub-logs/0": "42" }
        });
        let kept = build_azure_stream_state(Some(&existing), &sub1.to_uppercase())?;
        assert_eq!(kept["hostSubscriptionId"], sub1);
        assert_eq!(kept["offsets"]["hub-logs/0"], "42");

        let reset = build_azure_stream_state(Some(&existing), sub2)?;
        assert_eq!(reset["hostSubscriptionId"], sub2);
        assert_eq!(reset["offsets"], json!({}));

        assert!(build_azure_stream_state(None, "not-a-uuid").is_err());
        Ok(())
    }

    #[test]
    fn added_metrics_enforce_caps_type_promotion_and_keep_for() -> Result<(), DomainError> {
        let r1 = "c4000000-0000-4000-8000-000000000001";
        let r2 = "c4000000-0000-4000-8000-000000000002";
        let ctx = CloudResourceMetricsContext {
            resource_id: r1.to_string(),
            project_id: "11111111-1111-4111-8111-111111111111".to_string(),
            name: "web-1".to_string(),
            provider: "aws".to_string(),
            resource_type: "AWS::EC2::Instance".to_string(),
            account_id: Some("123456789012".to_string()),
            region: Some("us-east-1".to_string()),
            provider_resource_id: Some(
                "arn:aws:ec2:us-east-1:123456789012:instance/i-1".to_string(),
            ),
            telemetry_attributes: None,
            connection_id: Some("cc000000-0000-4000-8000-000000000001".to_string()),
            read_interval_in_minutes: 5,
            added_metrics: Vec::new(),
            sibling_resources: vec![
                CloudResourceSibling {
                    id: r1.to_string(),
                    account_id: Some("123456789012".to_string()),
                    region: Some("us-east-1".to_string()),
                    provider_resource_id: Some(
                        "arn:aws:ec2:us-east-1:123456789012:instance/i-1".to_string(),
                    ),
                    telemetry_attributes: None,
                },
                CloudResourceSibling {
                    id: r2.to_string(),
                    account_id: Some("123456789012".to_string()),
                    region: Some("us-east-1".to_string()),
                    provider_resource_id: Some(
                        "arn:aws:ec2:us-east-1:123456789012:instance/i-2".to_string(),
                    ),
                    telemetry_attributes: None,
                },
            ],
        };
        let siblings = vec![r1.to_string(), r2.to_string()];

        // Add resource-scoped CPUUtilization, then promote to type-wide -> replaces resource-scoped.
        let m_res = build_cloud_added_metric_from_context(
            &ctx,
            AddCloudMetricInput {
                name: "CPUUtilization".to_string(),
                scope: "resource".to_string(),
                namespace: Some("AWS/EC2".to_string()),
                aggregation: Some("Average".to_string()),
                split_by: None,
                grain: None,
                unit: None,
                user_id: None,
                now_ms: 1_767_571_200_000,
            },
        )?;
        let (_, list1) = add_cloud_added_metric(&[], m_res, &siblings)?;
        assert_eq!(list1.len(), 1);
        assert_eq!(
            list1[0].key,
            format!("resource|aws::ec2::instance|{r1}|aws/ec2|cpuutilization")
        );

        let m_type = build_cloud_added_metric_from_context(
            &ctx,
            AddCloudMetricInput {
                name: "CPUUtilization".to_string(),
                scope: "type".to_string(),
                namespace: Some("AWS/EC2".to_string()),
                aggregation: Some("Average".to_string()),
                split_by: None,
                grain: None,
                unit: None,
                user_id: None,
                now_ms: 1_767_571_200_000,
            },
        )?;
        let (added_type, list2) = add_cloud_added_metric(&list1, m_type, &siblings)?;
        assert_eq!(list2.len(), 1);
        assert_eq!(added_type.scope, "type");
        assert_eq!(
            added_type.key,
            "type|aws::ec2::instance||aws/ec2|cpuutilization"
        );

        // keep-for converts type-wide entry to resource-scoped entry for r1 alone.
        let list3 = keep_cloud_added_metric_for(
            &list2,
            &added_type.key,
            &[r1.to_string()],
            &ctx.sibling_resources,
        )?;
        assert_eq!(list3.len(), 1);
        assert_eq!(list3[0].scope, "resource");
        assert_eq!(list3[0].cloud_resource_id.as_deref(), Some(r1));

        // 10-per-resource cap enforced.
        let mut cur = list3;
        for idx in 1..10 {
            let m = build_cloud_added_metric_from_context(
                &ctx,
                AddCloudMetricInput {
                    name: format!("CustomMetric{idx}"),
                    scope: "resource".to_string(),
                    namespace: Some("AWS/EC2".to_string()),
                    aggregation: Some("Average".to_string()),
                    split_by: None,
                    grain: None,
                    unit: None,
                    user_id: None,
                    now_ms: 1_767_571_200_000,
                },
            )?;
            let (_, next) = add_cloud_added_metric(&cur, m, &siblings)?;
            cur = next;
        }
        assert_eq!(cur.len(), 10);
        let overflow = build_cloud_added_metric_from_context(
            &ctx,
            AddCloudMetricInput {
                name: "Metric11".to_string(),
                scope: "resource".to_string(),
                namespace: Some("AWS/EC2".to_string()),
                aggregation: Some("Average".to_string()),
                split_by: None,
                grain: None,
                unit: None,
                user_id: None,
                now_ms: 1_767_571_200_000,
            },
        )?;
        let err = add_cloud_added_metric(&cur, overflow, &siblings);
        assert!(matches!(err, Err(DomainError::BadData(m)) if m == ADDED_METRIC_RESOURCE_FULL));
        Ok(())
    }
}
