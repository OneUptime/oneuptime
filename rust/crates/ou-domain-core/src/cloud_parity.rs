//! Exact Node parity helpers for Cloud Connection streaming (`#14158`),
//! Cloud Resource added metrics (`#14159`), and caller-scoped cloud RBAC (`#13942`).

use crate::live_clients::{
    meraki_region_spec, normalize_device_management_provider, WORKER_QUEUE_NAME,
};
use crate::DomainError;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
use ou_http_kit::ssrf::{classify_ip, is_forbidden_hostname, is_private_hostname, AddressTier};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_notifications::model_hooks::release_twilio_numbers_for_call_sms_config;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashSet};
use std::net::IpAddr;
use std::sync::Arc;
use url::Url;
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

// ============================================================================
// Connection & Credential Model Hooks (`#14467` Findings 3, 4, 6, 7)
// ============================================================================

const MERAKI_VALID_INTERVALS: &[i64] = &[5, 10, 15, 30, 60];
const MAX_EXTERNAL_MCP_SERVERS_PER_PROJECT: i64 = 25;
const PROJECT_SMTP_SENDING_COLUMNS: &[&str] = &[
    "username",
    "password",
    "hostname",
    "port",
    "fromEmail",
    "secure",
    "transportType",
    "authType",
    "clientId",
    "clientSecret",
    "tokenUrl",
    "scope",
    "oauthProviderType",
    "amazonSesAuthenticationType",
    "amazonSesAccessKeyId",
    "amazonSesSecretAccessKey",
    "amazonSesRoleArn",
    "amazonSesRegion",
    "sendgridApiKey",
    "mailgunApiKey",
    "mailgunDomain",
    "mailgunRegion",
    "postmarkServerToken",
    "resendApiKey",
];
const PROJECT_CALL_SMS_SENDING_COLUMNS: &[&str] = &[
    "providerType",
    "usedFor",
    "twilioAccountSID",
    "twilioAuthToken",
    "twilioPrimaryPhoneNumber",
    "twilioSecondaryPhoneNumbers",
    "twilioSmsPhoneNumbers",
    "twilioCallVoice",
    "providerConfig",
    "providerSecrets",
];

/// Parses an optional JSON object (or JSON-encoded string) into a `Map`, rejecting
/// non-object primitives or malformed JSON with `DbError::BadData`.
pub fn parse_json_object(val: Option<&Value>, label: &str) -> Result<Map<String, Value>, DbError> {
    match val {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(map)) => Ok(map.clone()),
        Some(Value::String(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(Map::new());
            }
            let parsed: Value = serde_json::from_str(trimmed)
                .map_err(|_| DbError::BadData(format!("{label} must be valid JSON.")))?;
            match parsed {
                Value::Object(map) => Ok(map),
                Value::Null => Ok(Map::new()),
                _ => Err(DbError::BadData(format!("{label} must be a JSON object."))),
            }
        }
        _ => Err(DbError::BadData(format!("{label} must be a JSON object."))),
    }
}

/// Shared secret-merging rule (`SecurityEventConnectionService.mergeSecrets`):
/// - Omitted keys or blank strings (`""` / whitespace) preserve stored values.
/// - `null` explicitly removes a key (rejecting unknown keys when `known_keys` is provided).
/// - Non-empty values overwrite stored values.
/// - Prototype-pollution keys (`__proto__`, `constructor`, `prototype`) are ignored.
pub fn merge_secrets_json(
    stored: &Map<String, Value>,
    provided: &Map<String, Value>,
    known_keys: Option<&[&str]>,
    provider_title: &str,
) -> Result<Map<String, Value>, DbError> {
    let mut merged = stored.clone();
    for (k, v) in provided {
        if matches!(k.as_str(), "__proto__" | "constructor" | "prototype") {
            continue;
        }
        match v {
            Value::Null => {
                if let Some(keys) = known_keys {
                    if !keys.contains(&k.as_str()) && !stored.contains_key(k) {
                        return Err(DbError::BadData(format!(
                            "Credentials contains an unknown setting \"{k}\" for {provider_title}."
                        )));
                    }
                }
                merged.remove(k);
            }
            Value::String(s) if s.trim().is_empty() => {}
            other => {
                merged.insert(k.clone(), other.clone());
            }
        }
    }
    Ok(merged)
}

/// Merges flat provider secret maps for `ProjectCallSMSConfig.providerSecrets`.
pub fn merge_flat_provider_secrets(
    stored: &Map<String, Value>,
    provided: &Map<String, Value>,
) -> Result<Map<String, Value>, DbError> {
    merge_secrets_json(stored, provided, None, "provider")
}

/// Merges incoming configuration keys over stored configuration (`{...stored, ...incoming}`).
pub fn merge_settings_json(
    stored: &Map<String, Value>,
    incoming: &Map<String, Value>,
) -> Map<String, Value> {
    let mut merged = stored.clone();
    for (k, v) in incoming {
        if matches!(k.as_str(), "__proto__" | "constructor" | "prototype") {
            continue;
        }
        merged.insert(k.clone(), v.clone());
    }
    merged
}

/// Validates an outbound HTTP/HTTPS URL against SSRF rules.
pub fn validate_outbound_http_url(
    raw: &str,
    label: &str,
    allow_private: bool,
) -> Result<String, DbError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DbError::BadData(format!("{label} is required.")));
    }
    let parsed = Url::parse(trimmed)
        .map_err(|_| DbError::BadData(format!("{label} must be a valid HTTP or HTTPS URL.")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(DbError::BadData(format!(
            "{label} must use http:// or https://."
        )));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| DbError::BadData(format!("{label} must include a hostname.")))?;
    if is_forbidden_hostname(host) {
        return Err(DbError::BadData(format!(
            "{label} cannot target an internal or loopback address."
        )));
    }
    if !allow_private && is_private_hostname(host) {
        return Err(DbError::BadData(format!(
            "{label} cannot target an internal or private network host."
        )));
    }
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        match classify_ip(ip) {
            AddressTier::Forbidden => {
                return Err(DbError::BadData(format!(
                    "{label} cannot target a loopback, link-local, or metadata address."
                )));
            }
            AddressTier::Private if !allow_private => {
                return Err(DbError::BadData(format!(
                    "{label} cannot target a private network address."
                )));
            }
            _ => {}
        }
    }
    Ok(trimmed.to_string())
}

fn validate_config_urls(cfg: &Map<String, Value>, allow_private: bool) -> Result<(), DbError> {
    for (key, val) in cfg {
        let lower = key.to_ascii_lowercase();
        let looks_like_url = lower == "url"
            || lower.ends_with("url")
            || lower == "endpoint"
            || lower.ends_with("endpoint");
        if looks_like_url {
            if let Some(s) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                validate_outbound_http_url(s, key, allow_private)?;
            }
        }
    }
    Ok(())
}

fn single_query_uuid(query: &Map<String, Value>, kind_label: &str) -> Result<Uuid, DbError> {
    let raw = query
        .get("_id")
        .and_then(|v| match v {
            Value::String(s) => Some(s.as_str()),
            Value::Object(obj) => obj.get("value").and_then(Value::as_str),
            _ => None,
        })
        .ok_or_else(|| {
            DbError::BadData(format!(
                "Settings and credentials can only be updated one {kind_label} at a time."
            ))
        })?;
    Uuid::parse_str(raw.trim()).map_err(|_| DbError::BadData("Invalid _id.".to_string()))
}

fn random_hex_secret_32() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn row_str<'a>(row: &'a Map<String, Value>, key: &str) -> &'a str {
    row.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
}

fn is_valid_role_arn_str(role_arn: &str) -> bool {
    let parts: Vec<&str> = role_arn.split(':').collect();
    parts.len() >= 6
        && parts[0] == "arn"
        && matches!(parts[1], "aws" | "aws-us-gov" | "aws-cn")
        && parts[2] == "iam"
        && parts[3].is_empty()
        && parts[4].len() == 12
        && parts[4].bytes().all(|b| b.is_ascii_digit())
        && parts[5].starts_with("role/")
        && parts[5].len() > "role/".len()
}

fn extract_uuid_value(val: Option<&Value>) -> Option<Uuid> {
    match val {
        Some(Value::String(s)) => Uuid::parse_str(s.trim()).ok(),
        Some(Value::Object(obj)) => obj
            .get("value")
            .or_else(|| obj.get("_id"))
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok()),
        _ => None,
    }
}

fn row_to_json_string(map: &Map<String, Value>) -> Value {
    Value::String(Value::Object(map.clone()).to_string())
}

// ---------- 1. CloudConnectionHooks ----------

struct CloudConnectionHooks;

fn validate_and_derive_cloud(
    provider: &str,
    cfg: &mut Map<String, Value>,
    sec: &Map<String, Value>,
) -> Result<String, DbError> {
    match provider {
        "aws" => {
            let role_arn = row_str(cfg, "roleArn").to_string();
            let ak = {
                let c = row_str(cfg, "accessKeyId");
                if !c.is_empty() {
                    c.to_string()
                } else {
                    row_str(sec, "accessKeyId").to_string()
                }
            };
            let sk = row_str(sec, "secretAccessKey").to_string();
            if !role_arn.is_empty() {
                if !is_valid_role_arn_str(&role_arn) {
                    return Err(DbError::BadData(
                        "Enter a valid AWS IAM role ARN.".to_string(),
                    ));
                }
                cfg.insert("authMethod".to_string(), json!("aws-role"));
                let acct = role_arn.split(':').nth(4).unwrap_or("");
                Ok(if acct.is_empty() {
                    "AWS".to_string()
                } else {
                    format!("AWS {acct}")
                })
            } else if !ak.is_empty() && !sk.is_empty() {
                cfg.insert("authMethod".to_string(), json!("aws-access-key"));
                cfg.insert("accessKeyId".to_string(), json!(ak));
                Ok("AWS".to_string())
            } else {
                Err(DbError::BadData(
                    "Provide an AWS IAM role ARN or both an access key ID and secret access key."
                        .to_string(),
                ))
            }
        }
        "azure" => {
            let tenant_id = row_str(cfg, "tenantId").to_string();
            let client_id = row_str(cfg, "clientId").to_string();
            let client_secret = row_str(sec, "clientSecret").to_string();
            if tenant_id.is_empty() {
                return Err(DbError::BadData("Azure tenantId is required.".to_string()));
            }
            if Uuid::parse_str(&client_id).is_err() {
                return Err(DbError::BadData(
                    "Azure clientId must be a valid UUID.".to_string(),
                ));
            }
            if client_secret.is_empty() {
                return Err(DbError::BadData(
                    "Azure clientSecret is required.".to_string(),
                ));
            }
            Ok("Azure".to_string())
        }
        "gcp" => {
            let sa_raw = {
                let p = row_str(sec, "serviceAccountJson");
                if !p.is_empty() {
                    p.to_string()
                } else {
                    row_str(sec, "serviceAccountKey").to_string()
                }
            };
            if sa_raw.is_empty() {
                return Err(DbError::BadData(
                    "Paste the Google Cloud service account JSON key.".to_string(),
                ));
            }
            let parsed: Value = serde_json::from_str(&sa_raw).map_err(|_| {
                DbError::BadData("Google Cloud service account key must be valid JSON.".to_string())
            })?;
            let email = parsed
                .get("client_email")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let pkey = parsed
                .get("private_key")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if email.is_empty() || pkey.is_empty() {
                return Err(DbError::BadData(
                    "Google Cloud service account JSON must include client_email and private_key."
                        .to_string(),
                ));
            }
            cfg.insert("clientEmail".to_string(), json!(email));
            let key_proj = parsed
                .get("project_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if let Some(ref kp) = key_proj {
                cfg.insert("keyProjectId".to_string(), json!(kp));
            }
            Ok(match key_proj {
                Some(kp) => format!("Google Cloud {kp}"),
                None => "Google Cloud".to_string(),
            })
        }
        _ => Err(DbError::BadData(
            "Choose a supported cloud provider: AWS, Azure, or Google Cloud.".to_string(),
        )),
    }
}

struct CloudUpdateCarry {
    reset_pull: bool,
    strip_pull_state: bool,
    stored_pull_state: Option<Map<String, Value>>,
}

#[async_trait]
impl ModelHooks for CloudConnectionHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let raw_prov = row_str(&create_by.data, "provider").to_string();
        let Some(provider) = normalize_cloud_provider(&raw_prov) else {
            return Err(DbError::BadData(
                "Choose a supported cloud provider: AWS, Azure, or Google Cloud.".to_string(),
            ));
        };
        create_by
            .data
            .insert("provider".to_string(), json!(provider));
        let mut cfg = parse_json_object(create_by.data.get("config"), "config")?;
        let sec = parse_json_object(create_by.data.get("secrets"), "secrets")?;
        let default_name = validate_and_derive_cloud(provider, &mut cfg, &sec)?;
        if row_str(&create_by.data, "name").is_empty() {
            create_by
                .data
                .insert("name".to_string(), json!(default_name));
        }
        create_by
            .data
            .insert("config".to_string(), Value::Object(cfg));
        create_by
            .data
            .insert("secrets".to_string(), row_to_json_string(&sec));
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_cfg = update_by.data.contains_key("config");
        let touches_sec = update_by.data.contains_key("secrets");
        let touches_prov = update_by.data.contains_key("provider");
        let enabling = update_by.data.get("isEnabled") == Some(&Value::Bool(true));

        if !touches_cfg && !touches_sec && !touches_prov && !enabling {
            return Ok(OnUpdate::new(update_by));
        }

        let id = single_query_uuid(&update_by.query, "cloud connection")?;
        let Some(current) = ctx
            .service
            .find_one_by_id(ctx.table, id, None, &InteractionProps::root())
            .await?
        else {
            return Ok(OnUpdate::new(update_by));
        };

        let stored_prov = row_str(&current, "provider").to_string();
        let norm_stored = normalize_cloud_provider(&stored_prov).unwrap_or(&stored_prov);
        if touches_prov {
            let incoming_prov = row_str(&update_by.data, "provider");
            if normalize_cloud_provider(incoming_prov) != Some(norm_stored) {
                return Err(DbError::BadData(
                    "The cloud of a connection cannot be changed. Create a new connection instead."
                        .to_string(),
                ));
            }
            update_by
                .data
                .insert("provider".to_string(), json!(norm_stored));
        }

        let stored_cfg = parse_json_object(current.get("config"), "stored config")?;
        let stored_sec = parse_json_object(current.get("secrets"), "stored secrets")?;
        let mut merged_cfg = if touches_cfg {
            let inc = parse_json_object(update_by.data.get("config"), "config")?;
            merge_settings_json(&stored_cfg, &inc)
        } else {
            stored_cfg
        };
        let merged_sec = if touches_sec {
            let inc = parse_json_object(update_by.data.get("secrets"), "secrets")?;
            merge_secrets_json(&stored_sec, &inc, None, norm_stored)?
        } else {
            stored_sec
        };

        if touches_cfg || touches_sec {
            validate_and_derive_cloud(norm_stored, &mut merged_cfg, &merged_sec)?;
            // Refuse turning off wafBlocklist if SecurityBlockCloudWaf rows reference this connection.
            if merged_cfg.get("wafBlocklist") == Some(&Value::Bool(false)) {
                if let Some(pool) = ctx.service.primary_pool() {
                    let count: i64 = sqlx::query_scalar(
                        r#"SELECT COUNT(*)::bigint FROM "SecurityBlockCloudWaf"
                           WHERE "cloudConnectionId" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(id)
                    .fetch_one(pool)
                    .await
                    .unwrap_or(0);
                    if count > 0 {
                        return Err(DbError::BadData(
                            "Remove WAF blocklists using this cloud connection before turning WAF blocklist support off."
                                .to_string(),
                        ));
                    }
                }
            }
            update_by
                .data
                .insert("config".to_string(), Value::Object(merged_cfg));
            update_by
                .data
                .insert("secrets".to_string(), row_to_json_string(&merged_sec));
        }

        let stored_pull_state = current.get("pullState").and_then(Value::as_object).cloned();
        let carry = CloudUpdateCarry {
            reset_pull: touches_cfg || touches_sec || enabling,
            strip_pull_state: touches_cfg || touches_sec,
            stored_pull_state,
        };
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(carry),
        ))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by.data.contains_key("config")
            || update_by.data.contains_key("secrets")
            || update_by.data.get("isEnabled") == Some(&Value::Bool(true))
        {
            update_by.data.insert("nextPullAt".to_string(), Value::Null);
            update_by.data.insert("lastError".to_string(), Value::Null);
        }
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<CloudUpdateCarry>() else {
            return Ok(());
        };
        if !carry.reset_pull {
            return Ok(());
        }
        if let Some(pool) = ctx.service.primary_pool() {
            for &id in updated_ids {
                if carry.strip_pull_state {
                    if let Some(mut ps) = carry.stored_pull_state.clone() {
                        for k in [
                            "inventoryAt",
                            "fullSweepAt",
                            "activePairs",
                            "disabledRegions",
                            "azureMetricDefinitions",
                            "accounts",
                        ] {
                            ps.remove(k);
                        }
                        let _ = sqlx::query(
                            r#"UPDATE "CloudConnection"
                               SET "pullState" = $2
                               WHERE "_id" = $1"#,
                        )
                        .bind(id)
                        .bind(Value::Object(ps))
                        .execute(pool)
                        .await;
                    }
                }
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if let Some(pool) = ctx.service.primary_pool() {
            if let Some(id) = extract_uuid_value(delete_by.query.get("_id")) {
                let count: i64 = sqlx::query_scalar(
                    r#"SELECT COUNT(*)::bigint FROM "SecurityBlockCloudWaf"
                       WHERE "cloudConnectionId" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(id)
                .fetch_one(pool)
                .await
                .unwrap_or(0);
                if count > 0 {
                    return Err(DbError::BadData(
                        "This cloud connection is used by a WAF blocklist and cannot be deleted."
                            .to_string(),
                    ));
                }
            }
        }
        Ok(OnDelete::new(delete_by))
    }
}

// ---------- 2. NetworkControllerConnectionHooks ----------

struct NetworkControllerConnectionHooks;

fn validate_meraki_config_and_secrets(
    cfg: &mut Map<String, Value>,
    sec: &Map<String, Value>,
) -> Result<String, DbError> {
    let region_raw = row_str(cfg, "region").to_string();
    let Some(region) = meraki_region_spec(&region_raw) else {
        return Err(DbError::BadData(format!(
            "Unsupported Meraki dashboard region \"{region_raw}\"."
        )));
    };
    cfg.insert("region".to_string(), json!(region.key));

    let org_id = row_str(cfg, "organizationId").to_string();
    if org_id.is_empty() {
        return Err(DbError::BadData(
            "Meraki organizationId is required.".to_string(),
        ));
    }

    if let Some(iv) = cfg.get("readIntervalInMinutes").and_then(Value::as_i64) {
        if !MERAKI_VALID_INTERVALS.contains(&iv) {
            return Err(DbError::BadData(
                "readIntervalInMinutes must be one of 5, 10, 15, 30, or 60.".to_string(),
            ));
        }
    } else {
        cfg.insert("readIntervalInMinutes".to_string(), json!(15));
    }

    let api_key = row_str(sec, "apiKey");
    if api_key.len() < 10
        || api_key.len() > 512
        || !api_key.bytes().all(|b| (0x21..=0x7e).contains(&b))
    {
        return Err(DbError::BadData(
            "Meraki API key must be between 10 and 512 visible ASCII characters.".to_string(),
        ));
    }

    let org_name = row_str(cfg, "organizationName");
    let default_name = if org_name.is_empty() {
        "Cisco Meraki".to_string()
    } else {
        org_name.chars().take(50).collect()
    };
    Ok(default_name)
}

#[async_trait]
impl ModelHooks for NetworkControllerConnectionHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let raw_prov = row_str(&create_by.data, "provider").to_string();
        if !raw_prov.is_empty() && !raw_prov.eq_ignore_ascii_case("meraki") {
            return Err(DbError::BadData(
                "Only Cisco Meraki network controller connections are supported.".to_string(),
            ));
        }
        create_by
            .data
            .insert("provider".to_string(), json!("meraki"));

        let mut cfg = parse_json_object(create_by.data.get("config"), "config")?;
        let sec = parse_json_object(create_by.data.get("secrets"), "secrets")?;
        let default_name = validate_meraki_config_and_secrets(&mut cfg, &sec)?;
        if row_str(&create_by.data, "name").is_empty() {
            create_by
                .data
                .insert("name".to_string(), json!(default_name));
        }
        create_by
            .data
            .insert("config".to_string(), Value::Object(cfg));
        create_by
            .data
            .insert("secrets".to_string(), row_to_json_string(&sec));
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_cfg = update_by.data.contains_key("config");
        let touches_sec = update_by.data.contains_key("secrets");
        let touches_prov = update_by.data.contains_key("provider");
        if !touches_cfg && !touches_sec && !touches_prov {
            return Ok(OnUpdate::new(update_by));
        }

        let id = single_query_uuid(&update_by.query, "network controller connection")?;
        let Some(current) = ctx
            .service
            .find_one_by_id(ctx.table, id, None, &InteractionProps::root())
            .await?
        else {
            return Ok(OnUpdate::new(update_by));
        };

        let stored_prov = row_str(&current, "provider").to_string();
        if touches_prov {
            let inc_prov = row_str(&update_by.data, "provider");
            if !inc_prov.eq_ignore_ascii_case(&stored_prov) {
                return Err(DbError::BadData(
                    "The provider of a connection cannot be changed. Create a new connection instead."
                        .to_string(),
                ));
            }
        }

        let stored_cfg = parse_json_object(current.get("config"), "stored config")?;
        let stored_sec = parse_json_object(current.get("secrets"), "stored secrets")?;

        let mut merged_cfg = if touches_cfg {
            let inc = parse_json_object(update_by.data.get("config"), "config")?;
            let stored_org = row_str(&stored_cfg, "organizationId");
            let inc_org = row_str(&inc, "organizationId");
            if !inc_org.is_empty() && !stored_org.is_empty() && inc_org != stored_org {
                return Err(DbError::BadData(
                    "A connection reads one Meraki organization. Create a new connection for another organization."
                        .to_string(),
                ));
            }
            let stored_reg = meraki_region_spec(row_str(&stored_cfg, "region"))
                .map(|r| r.key)
                .unwrap_or("global");
            let inc_reg_raw = row_str(&inc, "region");
            if !inc_reg_raw.is_empty() {
                let inc_reg = meraki_region_spec(inc_reg_raw)
                    .map(|r| r.key)
                    .ok_or_else(|| {
                        DbError::BadData(format!(
                            "Unsupported Meraki dashboard region \"{inc_reg_raw}\"."
                        ))
                    })?;
                if inc_reg != stored_reg {
                    return Err(DbError::BadData(
                        "A connection's dashboard region cannot be changed. Create a new connection instead."
                            .to_string(),
                    ));
                }
            }
            merge_settings_json(&stored_cfg, &inc)
        } else {
            stored_cfg
        };

        let merged_sec = if touches_sec {
            let inc = parse_json_object(update_by.data.get("secrets"), "secrets")?;
            merge_secrets_json(&stored_sec, &inc, Some(&["apiKey"]), "Cisco Meraki")?
        } else {
            stored_sec
        };

        validate_meraki_config_and_secrets(&mut merged_cfg, &merged_sec)?;
        update_by
            .data
            .insert("config".to_string(), Value::Object(merged_cfg));
        update_by
            .data
            .insert("secrets".to_string(), row_to_json_string(&merged_sec));
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by.data.contains_key("config")
            || update_by.data.contains_key("secrets")
            || update_by.data.get("isEnabled") == Some(&Value::Bool(true))
        {
            update_by.data.insert("nextPullAt".to_string(), Value::Null);
            update_by.data.insert("lastError".to_string(), Value::Null);
        }
        Ok(())
    }
}

// ---------- 3. DeviceManagementConnectionHooks ----------

struct DeviceManagementConnectionHooks;

fn validate_mdm_config_and_secrets(
    provider: &str,
    cfg: &mut Map<String, Value>,
    sec: &Map<String, Value>,
) -> Result<String, DbError> {
    let tenant = row_str(cfg, "tenant").to_string();
    if tenant.is_empty() {
        return Err(DbError::BadData("Tenant is required.".to_string()));
    }
    if let Some(iv) = cfg.get("readIntervalInMinutes").and_then(Value::as_i64) {
        if !MERAKI_VALID_INTERVALS.contains(&iv) {
            return Err(DbError::BadData(
                "readIntervalInMinutes must be one of 5, 10, 15, 30, or 60.".to_string(),
            ));
        }
    } else {
        cfg.insert("readIntervalInMinutes".to_string(), json!(15));
    }

    match provider {
        "esper" => {
            if row_str(sec, "apiKey").is_empty() {
                return Err(DbError::BadData("Esper apiKey is required.".to_string()));
            }
        }
        "intune" => {
            if row_str(cfg, "clientId").is_empty() || row_str(sec, "clientSecret").is_empty() {
                return Err(DbError::BadData(
                    "Microsoft Intune requires clientId and clientSecret.".to_string(),
                ));
            }
        }
        "workspace-one" => {
            let method = row_str(cfg, "authMethod");
            if method == "basic" {
                if row_str(cfg, "username").is_empty()
                    || row_str(sec, "apiKey").is_empty()
                    || row_str(sec, "password").is_empty()
                {
                    return Err(DbError::BadData(
                        "Workspace ONE basic sign-in requires username, apiKey, and password."
                            .to_string(),
                    ));
                }
            } else if row_str(cfg, "clientId").is_empty() || row_str(sec, "clientSecret").is_empty()
            {
                return Err(DbError::BadData(
                    "Workspace ONE OAuth requires clientId and clientSecret.".to_string(),
                ));
            }
        }
        "soti" => {
            if row_str(cfg, "clientId").is_empty()
                || row_str(cfg, "username").is_empty()
                || row_str(sec, "clientSecret").is_empty()
                || row_str(sec, "password").is_empty()
            {
                return Err(DbError::BadData(
                    "SOTI MobiControl requires clientId, username, clientSecret, and password."
                        .to_string(),
                ));
            }
        }
        _ => {
            return Err(DbError::BadData(
                "Choose a supported device management provider.".to_string(),
            ));
        }
    }

    Ok(tenant.chars().take(50).collect())
}

#[async_trait]
impl ModelHooks for DeviceManagementConnectionHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let raw_prov = row_str(&create_by.data, "provider").to_string();
        let effective = if raw_prov.is_empty() {
            "esper"
        } else {
            normalize_device_management_provider(&raw_prov).ok_or_else(|| {
                DbError::BadData("Choose a supported device management provider.".to_string())
            })?
        };
        create_by
            .data
            .insert("provider".to_string(), json!(effective));
        let mut cfg = parse_json_object(create_by.data.get("config"), "config")?;
        let sec = parse_json_object(create_by.data.get("secrets"), "secrets")?;
        let default_name = validate_mdm_config_and_secrets(effective, &mut cfg, &sec)?;
        let trimmed_name: String = row_str(&create_by.data, "name").chars().take(50).collect();
        create_by.data.insert(
            "name".to_string(),
            json!(if trimmed_name.is_empty() {
                default_name
            } else {
                trimmed_name
            }),
        );
        create_by
            .data
            .insert("config".to_string(), Value::Object(cfg));
        create_by
            .data
            .insert("secrets".to_string(), row_to_json_string(&sec));
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(n) = update_by.data.get("name").and_then(Value::as_str) {
            let trimmed: String = n.trim().chars().take(50).collect();
            if trimmed.is_empty() {
                return Err(DbError::BadData("Connection name is required.".to_string()));
            }
            update_by.data.insert("name".to_string(), json!(trimmed));
        }
        let touches_cfg = update_by.data.contains_key("config");
        let touches_sec = update_by.data.contains_key("secrets");
        let touches_prov = update_by.data.contains_key("provider");
        if !touches_cfg && !touches_sec && !touches_prov {
            return Ok(OnUpdate::new(update_by));
        }

        let id = single_query_uuid(&update_by.query, "device management connection")?;
        let Some(current) = ctx
            .service
            .find_one_by_id(ctx.table, id, None, &InteractionProps::root())
            .await?
        else {
            return Ok(OnUpdate::new(update_by));
        };

        let stored_prov_raw = row_str(&current, "provider").to_string();
        let stored_prov =
            normalize_device_management_provider(&stored_prov_raw).unwrap_or(&stored_prov_raw);
        if touches_prov {
            let inc_prov = row_str(&update_by.data, "provider");
            if normalize_device_management_provider(inc_prov) != Some(stored_prov) {
                return Err(DbError::BadData(
                    "The provider of a connection cannot be changed. Create a new connection instead."
                        .to_string(),
                ));
            }
        }

        let stored_cfg = parse_json_object(current.get("config"), "stored config")?;
        let stored_sec = parse_json_object(current.get("secrets"), "stored secrets")?;
        let inc_cfg = if touches_cfg {
            parse_json_object(update_by.data.get("config"), "config")?
        } else {
            Map::new()
        };

        let stored_tenant = row_str(&stored_cfg, "tenant");
        let inc_tenant = row_str(&inc_cfg, "tenant");
        if !inc_tenant.is_empty()
            && !stored_tenant.is_empty()
            && !inc_tenant.eq_ignore_ascii_case(stored_tenant)
        {
            return Err(DbError::BadData(
                "The tenant of a connection cannot be changed. Create a new connection instead."
                    .to_string(),
            ));
        }
        let stored_cloud = row_str(&stored_cfg, "cloud");
        let inc_cloud = row_str(&inc_cfg, "cloud");
        if !inc_cloud.is_empty()
            && !stored_cloud.is_empty()
            && !inc_cloud.eq_ignore_ascii_case(stored_cloud)
        {
            return Err(DbError::BadData(
                "The cloud of a connection cannot be changed. Create a new connection instead."
                    .to_string(),
            ));
        }

        let mut merged_cfg = merge_settings_json(&stored_cfg, &inc_cfg);
        let auth_method_changed = !row_str(&inc_cfg, "authMethod").is_empty()
            && row_str(&inc_cfg, "authMethod") != row_str(&stored_cfg, "authMethod");

        let merged_sec = if touches_sec {
            let inc_sec = parse_json_object(update_by.data.get("secrets"), "secrets")?;
            if auth_method_changed {
                inc_sec
            } else {
                merge_secrets_json(&stored_sec, &inc_sec, None, stored_prov)?
            }
        } else if auth_method_changed {
            Map::new()
        } else {
            stored_sec
        };

        validate_mdm_config_and_secrets(stored_prov, &mut merged_cfg, &merged_sec)?;
        update_by
            .data
            .insert("config".to_string(), Value::Object(merged_cfg));
        update_by
            .data
            .insert("secrets".to_string(), row_to_json_string(&merged_sec));
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by.data.contains_key("config")
            || update_by.data.contains_key("secrets")
            || update_by.data.get("isEnabled") == Some(&Value::Bool(true))
        {
            update_by.data.insert("nextPullAt".to_string(), Value::Null);
            update_by.data.insert("lastError".to_string(), Value::Null);
        }
        Ok(())
    }
}

// ---------- 4. SecurityEventConnectionHooks ----------

struct SecurityEventConnectionHooks;

#[async_trait]
impl ModelHooks for SecurityEventConnectionHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let provider = row_str(&create_by.data, "provider").to_string();
        if provider.is_empty() {
            return Err(DbError::BadData("provider is required.".to_string()));
        }
        if let Some(iv) = create_by
            .data
            .get("pollIntervalInMinutes")
            .and_then(Value::as_i64)
        {
            if !(1..=1440).contains(&iv) {
                return Err(DbError::BadData(
                    "pollIntervalInMinutes must be between 1 and 1440.".to_string(),
                ));
            }
        }
        let cfg = parse_json_object(create_by.data.get("config"), "config")?;
        validate_config_urls(&cfg, true)?;
        let sec = parse_json_object(create_by.data.get("secrets"), "secrets")?;
        create_by
            .data
            .insert("config".to_string(), Value::Object(cfg));
        create_by
            .data
            .insert("secrets".to_string(), row_to_json_string(&sec));
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(iv) = update_by
            .data
            .get("pollIntervalInMinutes")
            .and_then(Value::as_i64)
        {
            if !(1..=1440).contains(&iv) {
                return Err(DbError::BadData(
                    "pollIntervalInMinutes must be between 1 and 1440.".to_string(),
                ));
            }
        }
        let touches_cfg = update_by.data.contains_key("config");
        let touches_sec = update_by.data.contains_key("secrets");
        let touches_prov = update_by.data.contains_key("provider");
        if !touches_cfg && !touches_sec && !touches_prov {
            return Ok(OnUpdate::new(update_by));
        }
        let id = single_query_uuid(&update_by.query, "security event connection")?;
        let Some(current) = ctx
            .service
            .find_one_by_id(ctx.table, id, None, &InteractionProps::root())
            .await?
        else {
            return Ok(OnUpdate::new(update_by));
        };
        let stored_prov = row_str(&current, "provider").to_string();
        if touches_prov {
            let inc_prov = row_str(&update_by.data, "provider");
            if !inc_prov.eq_ignore_ascii_case(&stored_prov) {
                return Err(DbError::BadData(
                    "The provider of a connection cannot be changed. Create a new connection instead."
                        .to_string(),
                ));
            }
        }
        if touches_cfg {
            let stored_cfg = parse_json_object(current.get("config"), "stored config")?;
            let inc_cfg = parse_json_object(update_by.data.get("config"), "config")?;
            let merged_cfg = merge_settings_json(&stored_cfg, &inc_cfg);
            validate_config_urls(&merged_cfg, true)?;
            update_by
                .data
                .insert("config".to_string(), Value::Object(merged_cfg));
        }
        if touches_sec {
            let stored_sec = parse_json_object(current.get("secrets"), "stored secrets")?;
            let inc_sec = parse_json_object(update_by.data.get("secrets"), "secrets")?;
            let merged_sec = merge_secrets_json(&stored_sec, &inc_sec, None, &stored_prov)?;
            update_by
                .data
                .insert("secrets".to_string(), row_to_json_string(&merged_sec));
        }
        Ok(OnUpdate::new(update_by))
    }
}

// ---------- 5. LlmObservabilityConnectionHooks ----------

struct LlmObservabilityConnectionHooks;

struct LlmUpdateCarry {
    credentials_changed: bool,
}

#[async_trait]
impl ModelHooks for LlmObservabilityConnectionHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let provider = row_str(&create_by.data, "provider").to_string();
        if provider.is_empty() {
            return Err(DbError::BadData("provider is required.".to_string()));
        }
        let readers = row_str(&create_by.data, "conversationReaders");
        if !readers.is_empty() && !matches!(readers, "admins" | "everyone") {
            return Err(DbError::BadData(
                "conversationReaders must be \"admins\" or \"everyone\".".to_string(),
            ));
        }
        if row_str(&create_by.data, "name").is_empty() {
            create_by.data.insert("name".to_string(), json!(provider));
        }
        let cfg = parse_json_object(create_by.data.get("config"), "config")?;
        validate_config_urls(&cfg, true)?;
        let sec = parse_json_object(create_by.data.get("secrets"), "secrets")?;
        create_by
            .data
            .insert("config".to_string(), Value::Object(cfg));
        create_by
            .data
            .insert("secrets".to_string(), row_to_json_string(&sec));
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let readers = row_str(&update_by.data, "conversationReaders");
        if !readers.is_empty() && !matches!(readers, "admins" | "everyone") {
            return Err(DbError::BadData(
                "conversationReaders must be \"admins\" or \"everyone\".".to_string(),
            ));
        }
        let touches_cfg = update_by.data.contains_key("config");
        let touches_sec = update_by.data.contains_key("secrets");
        let touches_prov = update_by.data.contains_key("provider");
        if !touches_cfg && !touches_sec && !touches_prov {
            return Ok(OnUpdate::new(update_by));
        }
        let id = single_query_uuid(&update_by.query, "LLM observability connection")?;
        let Some(current) = ctx
            .service
            .find_one_by_id(ctx.table, id, None, &InteractionProps::root())
            .await?
        else {
            return Ok(OnUpdate::new(update_by));
        };
        let stored_prov = row_str(&current, "provider").to_string();
        if touches_prov {
            let inc_prov = row_str(&update_by.data, "provider");
            if !inc_prov.eq_ignore_ascii_case(&stored_prov) {
                return Err(DbError::BadData(
                    "The provider of a connection cannot be changed. Create a new connection instead."
                        .to_string(),
                ));
            }
        }
        let stored_cfg = parse_json_object(current.get("config"), "stored config")?;
        let stored_sec = parse_json_object(current.get("secrets"), "stored secrets")?;
        let merged_cfg = if touches_cfg {
            let inc = parse_json_object(update_by.data.get("config"), "config")?;
            let merged = merge_settings_json(&stored_cfg, &inc);
            validate_config_urls(&merged, true)?;
            update_by
                .data
                .insert("config".to_string(), Value::Object(merged.clone()));
            merged
        } else {
            stored_cfg.clone()
        };
        let merged_sec = if touches_sec {
            let inc = parse_json_object(update_by.data.get("secrets"), "secrets")?;
            let merged = merge_secrets_json(&stored_sec, &inc, None, &stored_prov)?;
            update_by
                .data
                .insert("secrets".to_string(), row_to_json_string(&merged));
            merged
        } else {
            stored_sec.clone()
        };

        let credentials_changed = merged_cfg != stored_cfg || merged_sec != stored_sec;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(LlmUpdateCarry {
                credentials_changed,
            }),
        ))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by.data.contains_key("config")
            || update_by.data.contains_key("secrets")
            || update_by.data.get("isEnabled") == Some(&Value::Bool(true))
        {
            update_by.data.insert("nextPullAt".to_string(), Value::Null);
            update_by.data.insert("lastError".to_string(), Value::Null);
        }
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<LlmUpdateCarry>() else {
            return Ok(());
        };
        if !carry.credentials_changed {
            return Ok(());
        }
        if let Some(pool) = ctx.service.primary_pool() {
            for &id in updated_ids {
                let _ = sqlx::query(
                    r#"UPDATE "LlmObservabilityConnection"
                       SET "pullState" = NULL,
                           "lastPullResult" = NULL,
                           "lastPulledAt" = NULL,
                           "lastSuccessfulPullAt" = NULL
                       WHERE "_id" = $1"#,
                )
                .bind(id)
                .execute(pool)
                .await;
            }
        }
        Ok(())
    }
}

// ---------- 6. SecurityEventDestinationHooks ----------

struct SecurityEventDestinationHooks;

#[async_trait]
impl ModelHooks for SecurityEventDestinationHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if row_str(&create_by.data, "provider").is_empty() {
            return Err(DbError::BadData("provider is required.".to_string()));
        }
        let scope = row_str(&create_by.data, "sendScope");
        if scope.is_empty() {
            create_by
                .data
                .insert("sendScope".to_string(), json!("detections"));
        } else if !matches!(scope, "detections" | "all-events") {
            return Err(DbError::BadData(
                "sendScope must be \"detections\" or \"all-events\".".to_string(),
            ));
        }
        let cfg = parse_json_object(create_by.data.get("config"), "config")?;
        validate_config_urls(&cfg, true)?;
        let sec = parse_json_object(create_by.data.get("secrets"), "secrets")?;
        create_by
            .data
            .insert("config".to_string(), Value::Object(cfg));
        create_by
            .data
            .insert("secrets".to_string(), row_to_json_string(&sec));
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        if !on_create.create_by.data.contains_key("cursor") {
            on_create.create_by.data.insert(
                "cursor".to_string(),
                json!(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
        }
        Ok(())
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let scope = row_str(&update_by.data, "sendScope");
        if !scope.is_empty() && !matches!(scope, "detections" | "all-events") {
            return Err(DbError::BadData(
                "sendScope must be \"detections\" or \"all-events\".".to_string(),
            ));
        }
        let touches_cfg = update_by.data.contains_key("config");
        let touches_sec = update_by.data.contains_key("secrets");
        let touches_prov = update_by.data.contains_key("provider");
        if !touches_cfg && !touches_sec && !touches_prov {
            return Ok(OnUpdate::new(update_by));
        }
        let id = single_query_uuid(&update_by.query, "security event destination")?;
        let Some(current) = ctx
            .service
            .find_one_by_id(ctx.table, id, None, &InteractionProps::root())
            .await?
        else {
            return Ok(OnUpdate::new(update_by));
        };
        let stored_prov = row_str(&current, "provider").to_string();
        if touches_prov {
            let inc_prov = row_str(&update_by.data, "provider");
            if !inc_prov.eq_ignore_ascii_case(&stored_prov) {
                return Err(DbError::BadData(
                    "The provider of a destination cannot be changed. Create a new destination instead."
                        .to_string(),
                ));
            }
        }
        if touches_cfg {
            let stored_cfg = parse_json_object(current.get("config"), "stored config")?;
            let inc_cfg = parse_json_object(update_by.data.get("config"), "config")?;
            let merged_cfg = merge_settings_json(&stored_cfg, &inc_cfg);
            validate_config_urls(&merged_cfg, true)?;
            update_by
                .data
                .insert("config".to_string(), Value::Object(merged_cfg));
        }
        if touches_sec {
            let stored_sec = parse_json_object(current.get("secrets"), "stored secrets")?;
            let inc_sec = parse_json_object(update_by.data.get("secrets"), "secrets")?;
            let merged_sec = merge_secrets_json(&stored_sec, &inc_sec, None, &stored_prov)?;
            update_by
                .data
                .insert("secrets".to_string(), row_to_json_string(&merged_sec));
        }
        Ok(OnUpdate::new(update_by))
    }
}

// ---------- 7. AuditLogExportHooks ----------

struct AuditLogExportHooks;

#[async_trait]
impl ModelHooks for AuditLogExportHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let has_project = extract_uuid_value(create_by.data.get("projectId")).is_some();
        if !has_project && !create_by.props.is_root && !create_by.props.is_master_admin {
            return Err(DbError::NotAuthorized(
                "Only a master admin can export the audit log of the whole instance.".to_string(),
            ));
        }
        if row_str(&create_by.data, "destinationType").is_empty() {
            return Err(DbError::BadData("destinationType is required.".to_string()));
        }
        if let Some(raw_starts) = create_by.data.get("startsAt").and_then(Value::as_str) {
            let parsed = DateTime::parse_from_rfc3339(raw_starts)
                .map_err(|_| DbError::BadData("startsAt must be a valid timestamp.".to_string()))?
                .with_timezone(&Utc);
            if parsed > Utc::now() + ChronoDuration::minutes(5) {
                return Err(DbError::BadData(
                    "startsAt cannot be more than 5 minutes in the future.".to_string(),
                ));
            }
        }
        let cfg = parse_json_object(create_by.data.get("config"), "config")?;
        validate_config_urls(&cfg, true)?;
        let sec = parse_json_object(create_by.data.get("secrets"), "secrets")?;
        create_by
            .data
            .insert("config".to_string(), Value::Object(cfg));
        if sec.is_empty() {
            create_by.data.insert("secrets".to_string(), Value::Null);
        } else {
            create_by
                .data
                .insert("secrets".to_string(), row_to_json_string(&sec));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_cfg = update_by.data.contains_key("config");
        let touches_sec = update_by.data.contains_key("secrets");
        let touches_dest = update_by.data.contains_key("destinationType");
        if let Some(v) = update_by.data.get("startsAt") {
            if v.is_null() {
                return Err(DbError::BadData("startsAt cannot be cleared.".to_string()));
            }
            if let Some(raw) = v.as_str() {
                let parsed = DateTime::parse_from_rfc3339(raw).map_err(|_| {
                    DbError::BadData("startsAt must be a valid timestamp.".to_string())
                })?;
                if parsed.with_timezone(&Utc) > Utc::now() + ChronoDuration::minutes(5) {
                    return Err(DbError::BadData(
                        "startsAt cannot be more than 5 minutes in the future.".to_string(),
                    ));
                }
            }
        }
        if !touches_cfg && !touches_sec && !touches_dest {
            return Ok(OnUpdate::new(update_by));
        }
        let id = single_query_uuid(&update_by.query, "audit log export")?;
        let Some(current) = ctx
            .service
            .find_one_by_id(ctx.table, id, None, &InteractionProps::root())
            .await?
        else {
            return Ok(OnUpdate::new(update_by));
        };
        let stored_dest = row_str(&current, "destinationType").to_string();
        if touches_dest {
            let inc_dest = row_str(&update_by.data, "destinationType");
            if !inc_dest.eq_ignore_ascii_case(&stored_dest) {
                return Err(DbError::BadData(
                    "The destinationType of an audit log export cannot be changed. Create a new export instead."
                        .to_string(),
                ));
            }
        }
        if touches_cfg {
            let stored_cfg = parse_json_object(current.get("config"), "stored config")?;
            let inc_cfg = parse_json_object(update_by.data.get("config"), "config")?;
            let merged_cfg = merge_settings_json(&stored_cfg, &inc_cfg);
            validate_config_urls(&merged_cfg, true)?;
            update_by
                .data
                .insert("config".to_string(), Value::Object(merged_cfg));
        }
        if touches_sec {
            let stored_sec = parse_json_object(current.get("secrets"), "stored secrets")?;
            let inc_sec = parse_json_object(update_by.data.get("secrets"), "secrets")?;
            let merged_sec = merge_secrets_json(&stored_sec, &inc_sec, None, &stored_dest)?;
            if merged_sec.is_empty() {
                update_by.data.insert("secrets".to_string(), Value::Null);
            } else {
                update_by
                    .data
                    .insert("secrets".to_string(), row_to_json_string(&merged_sec));
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by.data.contains_key("startsAt") {
            update_by
                .data
                .insert("cursorCreatedAt".to_string(), Value::Null);
            update_by
                .data
                .insert("cursorEntryId".to_string(), Value::Null);
        }
        if update_by.data.contains_key("startsAt")
            || update_by.data.contains_key("config")
            || update_by.data.contains_key("secrets")
            || update_by.data.get("isEnabled") == Some(&Value::Bool(true))
        {
            update_by
                .data
                .insert("nextAttemptAt".to_string(), Value::Null);
            update_by
                .data
                .insert("consecutiveFailureCount".to_string(), json!(0));
        }
        Ok(())
    }
}

// ---------- 8. VideoCallConnectionHooks ----------

struct VideoCallConnectionHooks;

#[async_trait]
impl ModelHooks for VideoCallConnectionHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let auth_method = row_str(&create_by.data, "authMethod").to_string();
        if auth_method.eq_ignore_ascii_case("oauth") && !create_by.props.is_root {
            return Err(DbError::BadData(
                "OAuth video call connections are created by signing in with the provider."
                    .to_string(),
            ));
        }
        if row_str(&create_by.data, "provider").is_empty() {
            return Err(DbError::BadData("provider is required.".to_string()));
        }
        let cfg = parse_json_object(create_by.data.get("config"), "config")?;
        validate_config_urls(&cfg, false)?;
        let sec = parse_json_object(create_by.data.get("secrets"), "secrets")?;
        create_by
            .data
            .insert("config".to_string(), Value::Object(cfg));
        if !sec.is_empty() {
            create_by
                .data
                .insert("secrets".to_string(), row_to_json_string(&sec));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_cfg = update_by.data.contains_key("config");
        let touches_sec = update_by.data.contains_key("secrets");
        let touches_prov = update_by.data.contains_key("provider");
        if !touches_cfg && !touches_sec && !touches_prov {
            return Ok(OnUpdate::new(update_by));
        }
        let id = single_query_uuid(&update_by.query, "video call connection")?;
        let Some(current) = ctx
            .service
            .find_one_by_id(ctx.table, id, None, &InteractionProps::root())
            .await?
        else {
            return Ok(OnUpdate::new(update_by));
        };
        let stored_prov = row_str(&current, "provider").to_string();
        let stored_auth = row_str(&current, "authMethod").to_string();
        if touches_prov {
            let inc_prov = row_str(&update_by.data, "provider");
            if !inc_prov.eq_ignore_ascii_case(&stored_prov) {
                return Err(DbError::BadData(
                    "The provider of a connection cannot be changed. Create a new connection instead."
                        .to_string(),
                ));
            }
        }
        if touches_sec && stored_auth.eq_ignore_ascii_case("oauth") && !update_by.props.is_root {
            return Err(DbError::BadData(
                "The credentials of a connection made by signing in are kept by OneUptime."
                    .to_string(),
            ));
        }
        if touches_cfg {
            let stored_cfg = parse_json_object(current.get("config"), "stored config")?;
            let inc_cfg = parse_json_object(update_by.data.get("config"), "config")?;
            let merged_cfg = merge_settings_json(&stored_cfg, &inc_cfg);
            validate_config_urls(&merged_cfg, false)?;
            update_by
                .data
                .insert("config".to_string(), Value::Object(merged_cfg));
        }
        if touches_sec {
            let stored_sec = parse_json_object(current.get("secrets"), "stored secrets")?;
            let inc_sec = parse_json_object(update_by.data.get("secrets"), "secrets")?;
            let merged_sec = merge_secrets_json(&stored_sec, &inc_sec, None, &stored_prov)?;
            update_by
                .data
                .insert("secrets".to_string(), row_to_json_string(&merged_sec));
        }
        Ok(OnUpdate::new(update_by))
    }
}

// ---------- 9. ProjectCallSMSConfigHooks ----------

struct ProjectCallSMSConfigHooks;

struct CallSmsCreateCarry {
    project_id: Option<Uuid>,
    wants_default: bool,
}

struct CallSmsUpdateCarry {
    project_ids: Vec<Uuid>,
    made_default_ids: Vec<Uuid>,
    reset_health: bool,
}

struct CallSmsDeleteCarry {
    project_ids: Vec<Uuid>,
}

fn used_for_covers_sms(used_for: &str) -> bool {
    matches!(used_for, "" | "SMS" | "SMS only" | "Calls and SMS")
}

fn used_for_covers_calls(used_for: &str) -> bool {
    matches!(used_for, "" | "Calls" | "Calls only" | "Calls and SMS")
}

/// Atomically reconciles `isProjectDefault`, `isProjectDefaultForSms`, and
/// `isProjectDefaultForCalls` for every non-deleted `ProjectCallSMSConfig` row
/// in `project_id`, matching Node's `TwilioConfigDefaults.getProjectDefaultChanges`.
pub async fn settle_project_call_sms_defaults(
    pool: &PgPool,
    project_id: Uuid,
    preferred_default_ids: &[Uuid],
) -> Result<(), DbError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "usedFor", "isProjectDefault", "isProjectDefaultForSms", "isProjectDefaultForCalls"
           FROM "ProjectCallSMSConfig"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| DbError::Database(format!("Could not read ProjectCallSMSConfig defaults: {e}")))?;

    if rows.is_empty() {
        return Ok(());
    }

    struct RowState {
        id: Uuid,
        used_for: String,
        is_default: bool,
        cur_sms: bool,
        cur_calls: bool,
    }
    let states: Vec<RowState> = rows
        .into_iter()
        .filter_map(|r| {
            Some(RowState {
                id: r.try_get("_id").ok()?,
                used_for: r
                    .try_get::<String, _>("usedFor")
                    .unwrap_or_else(|_| "Calls and SMS".to_string()),
                is_default: r.try_get("isProjectDefault").unwrap_or(false),
                cur_sms: r.try_get("isProjectDefaultForSms").unwrap_or(false),
                cur_calls: r.try_get("isProjectDefaultForCalls").unwrap_or(false),
            })
        })
        .collect();

    let pref_set: HashSet<Uuid> = preferred_default_ids.iter().copied().collect();

    let pick_winner =
        |predicate: fn(&str) -> bool, cur_flag: fn(&RowState) -> bool| -> Option<Uuid> {
            // 1. Newly requested default that supports this capability.
            if let Some(r) = states
                .iter()
                .find(|r| pref_set.contains(&r.id) && r.is_default && predicate(&r.used_for))
            {
                return Some(r.id);
            }
            // 2. Existing capability default still marked isProjectDefault.
            if let Some(r) = states
                .iter()
                .find(|r| cur_flag(r) && r.is_default && predicate(&r.used_for))
            {
                return Some(r.id);
            }
            // 3. Any row marked isProjectDefault supporting this capability.
            if let Some(r) = states
                .iter()
                .find(|r| r.is_default && predicate(&r.used_for))
            {
                return Some(r.id);
            }
            // 4. Existing capability default even if isProjectDefault wasn't set.
            if let Some(r) = states
                .iter()
                .find(|r| cur_flag(r) && predicate(&r.used_for))
            {
                return Some(r.id);
            }
            None
        };

    let sms_winner = pick_winner(used_for_covers_sms, |r| r.cur_sms);
    let calls_winner = pick_winner(used_for_covers_calls, |r| r.cur_calls);

    // Giving-up updates first so unique partial indexes (if any) never collide, then taking updates.
    let mut give_up: Vec<(Uuid, bool, bool, bool)> = Vec::new();
    let mut take: Vec<(Uuid, bool, bool, bool)> = Vec::new();
    for r in &states {
        let next_sms = sms_winner == Some(r.id);
        let next_calls = calls_winner == Some(r.id);
        let next_default = next_sms || next_calls;
        if next_sms == r.cur_sms && next_calls == r.cur_calls && next_default == r.is_default {
            continue;
        }
        if (r.cur_sms && !next_sms) || (r.cur_calls && !next_calls) {
            give_up.push((r.id, next_default, next_sms, next_calls));
        } else {
            take.push((r.id, next_default, next_sms, next_calls));
        }
    }

    for (id, def, sms, calls) in give_up.into_iter().chain(take) {
        sqlx::query(
            r#"UPDATE "ProjectCallSMSConfig"
               SET "isProjectDefault" = $2,
                   "isProjectDefaultForSms" = $3,
                   "isProjectDefaultForCalls" = $4
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(def)
        .bind(sms)
        .bind(calls)
        .execute(pool)
        .await
        .map_err(|e| {
            DbError::Database(format!(
                "Could not settle ProjectCallSMSConfig defaults: {e}"
            ))
        })?;
    }
    Ok(())
}

/// One-off repair backfilling `isProjectDefaultForSms` / `isProjectDefaultForCalls`
/// on existing `ProjectCallSMSConfig` rows saved before hooks were restored (`#14467` Finding 4).
pub async fn repair_project_call_sms_defaults(pool: &PgPool) -> Result<u64, DbError> {
    let project_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "projectId"
           FROM "ProjectCallSMSConfig"
           WHERE "deletedAt" IS NULL
             AND (
               ("isProjectDefault" = TRUE AND "isProjectDefaultForSms" = FALSE AND "isProjectDefaultForCalls" = FALSE)
               OR "projectId" IN (
                 SELECT "projectId" FROM "ProjectCallSMSConfig"
                 WHERE "deletedAt" IS NULL AND "isProjectDefaultForSms" = TRUE
                 GROUP BY "projectId" HAVING COUNT(*) > 1
               )
               OR "projectId" IN (
                 SELECT "projectId" FROM "ProjectCallSMSConfig"
                 WHERE "deletedAt" IS NULL AND "isProjectDefaultForCalls" = TRUE
                 GROUP BY "projectId" HAVING COUNT(*) > 1
               )
             )"#,
    )
    .fetch_all(pool)
    .await
    .map_err(|e| DbError::Database(format!("Could not scan ProjectCallSMSConfig rows: {e}")))?;

    let mut repaired = 0u64;
    for pid in project_ids {
        settle_project_call_sms_defaults(pool, pid, &[]).await?;
        repaired += 1;
    }
    Ok(repaired)
}

fn validate_call_sms_provider(
    provider_type: &str,
    used_for: &str,
    cfg: &mut Map<String, Value>,
    sec: &mut Map<String, Value>,
) -> Result<(), DbError> {
    if !matches!(
        used_for,
        "" | "Calls" | "Calls only" | "SMS" | "SMS only" | "Calls and SMS"
    ) {
        return Err(DbError::BadData(
            "usedFor must be \"Calls\", \"SMS\", or \"Calls and SMS\".".to_string(),
        ));
    }
    if provider_type != "Twilio" {
        validate_config_urls(cfg, true)?;
        if row_str(cfg, "authenticationType").eq_ignore_ascii_case("IAM Role") {
            sec.remove("accessKeyId");
            sec.remove("secretAccessKey");
            cfg.remove("accessKeyId");
        }
        if provider_type.eq_ignore_ascii_case("Gateway")
            && !row_str(cfg, "url").is_empty()
            && row_str(sec, "secret").is_empty()
        {
            sec.insert("secret".to_string(), json!(random_hex_secret_32()));
        }
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for ProjectCallSMSConfigHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let provider_type = {
            let p = row_str(&create_by.data, "providerType");
            if p.is_empty() {
                "Twilio".to_string()
            } else {
                p.to_string()
            }
        };
        create_by
            .data
            .insert("providerType".to_string(), json!(provider_type));

        let used_for = {
            let u = row_str(&create_by.data, "usedFor");
            if u.is_empty() {
                "Calls and SMS".to_string()
            } else {
                u.to_string()
            }
        };
        create_by
            .data
            .insert("usedFor".to_string(), json!(used_for));

        let mut cfg = parse_json_object(create_by.data.get("providerConfig"), "providerConfig")?;
        let mut sec = parse_json_object(create_by.data.get("providerSecrets"), "providerSecrets")?;
        validate_call_sms_provider(&provider_type, &used_for, &mut cfg, &mut sec)?;
        if create_by.data.contains_key("providerConfig") || !cfg.is_empty() {
            create_by
                .data
                .insert("providerConfig".to_string(), Value::Object(cfg));
        }
        if create_by.data.contains_key("providerSecrets") || !sec.is_empty() {
            create_by
                .data
                .insert("providerSecrets".to_string(), row_to_json_string(&sec));
        }

        let project_id = extract_uuid_value(create_by.data.get("projectId"));
        let mut wants_default = create_by
            .data
            .get("isProjectDefault")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !create_by.data.contains_key("isProjectDefault") {
            if let (Some(pool), Some(pid)) = (ctx.service.primary_pool(), project_id) {
                let existing: i64 = sqlx::query_scalar(
                    r#"SELECT COUNT(*)::bigint FROM "ProjectCallSMSConfig"
                       WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .fetch_one(pool)
                .await
                .unwrap_or(1);
                if existing == 0 {
                    wants_default = true;
                }
            }
        }
        create_by
            .data
            .insert("isProjectDefault".to_string(), json!(wants_default));
        create_by
            .data
            .insert("isProjectDefaultForSms".to_string(), json!(false));
        create_by
            .data
            .insert("isProjectDefaultForCalls".to_string(), json!(false));

        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(CallSmsCreateCarry {
                project_id,
                wants_default,
            }),
        ))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        let carry = on_create.carry_forward.take::<CallSmsCreateCarry>();
        if let (Some(pool), Some(c)) = (ctx.service.primary_pool(), carry) {
            if let Some(pid) = c.project_id {
                let created_id = extract_uuid_value(created.get("_id"));
                let pref: Vec<Uuid> = if c.wants_default {
                    created_id.into_iter().collect()
                } else {
                    Vec::new()
                };
                settle_project_call_sms_defaults(pool, pid, &pref).await?;
                if let Some(id) = created_id {
                    if let Ok(Some((def, sms, calls))) = sqlx::query_as::<_, (bool, bool, bool)>(
                        r#"SELECT "isProjectDefault", "isProjectDefaultForSms", "isProjectDefaultForCalls"
                           FROM "ProjectCallSMSConfig" WHERE "_id" = $1"#,
                    )
                    .bind(id)
                    .fetch_optional(pool)
                    .await
                    {
                        created.insert("isProjectDefault".to_string(), json!(def));
                        created.insert("isProjectDefaultForSms".to_string(), json!(sms));
                        created.insert("isProjectDefaultForCalls".to_string(), json!(calls));
                    }
                }
            }
        }
        created.remove("providerSecrets");
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_cfg = update_by.data.contains_key("providerConfig");
        let touches_sec = update_by.data.contains_key("providerSecrets");
        let touches_default = update_by.data.contains_key("isProjectDefault")
            || update_by.data.contains_key("usedFor");
        let reset_health = PROJECT_CALL_SMS_SENDING_COLUMNS
            .iter()
            .any(|c| update_by.data.contains_key(*c));

        let mut project_ids: Vec<Uuid> = Vec::new();
        let mut made_default_ids: Vec<Uuid> = Vec::new();

        if touches_cfg || touches_sec || touches_default || reset_health {
            let select: Map<String, Value> = ["_id", "projectId", "providerType", "usedFor"]
                .iter()
                .map(|c| ((*c).to_string(), Value::Bool(true)))
                .collect();
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            if (touches_cfg || touches_sec) && rows.len() > 1 {
                return Err(DbError::BadData(
                    "Settings and credentials can only be updated one provider config at a time."
                        .to_string(),
                ));
            }
            for row in &rows {
                if let Some(pid) = extract_uuid_value(row.get("projectId")) {
                    if !project_ids.contains(&pid) {
                        project_ids.push(pid);
                    }
                }
                if update_by.data.get("isProjectDefault") == Some(&Value::Bool(true)) {
                    if let Some(id) = extract_uuid_value(row.get("_id")) {
                        made_default_ids.push(id);
                    }
                }
            }

            if let Some(current_id) = rows.first().and_then(|r| extract_uuid_value(r.get("_id"))) {
                let full_current = ctx
                    .service
                    .find_one_by_id(ctx.table, current_id, None, &InteractionProps::root())
                    .await?;
                let current = full_current.as_ref().unwrap_or(&rows[0]);
                let provider_type = {
                    let inc = row_str(&update_by.data, "providerType");
                    if !inc.is_empty() {
                        inc.to_string()
                    } else {
                        let stored = row_str(current, "providerType");
                        if stored.is_empty() {
                            "Twilio".to_string()
                        } else {
                            stored.to_string()
                        }
                    }
                };
                let used_for = {
                    let inc = row_str(&update_by.data, "usedFor");
                    if !inc.is_empty() {
                        inc.to_string()
                    } else {
                        let stored = row_str(current, "usedFor");
                        if stored.is_empty() {
                            "Calls and SMS".to_string()
                        } else {
                            stored.to_string()
                        }
                    }
                };
                let stored_cfg =
                    parse_json_object(current.get("providerConfig"), "providerConfig")?;
                let stored_sec =
                    parse_json_object(current.get("providerSecrets"), "providerSecrets")?;

                let mut merged_cfg = if touches_cfg {
                    let inc =
                        parse_json_object(update_by.data.get("providerConfig"), "providerConfig")?;
                    merge_settings_json(&stored_cfg, &inc)
                } else {
                    stored_cfg
                };
                let mut merged_sec = if touches_sec {
                    let inc = parse_json_object(
                        update_by.data.get("providerSecrets"),
                        "providerSecrets",
                    )?;
                    merge_flat_provider_secrets(&stored_sec, &inc)?
                } else {
                    stored_sec
                };

                validate_call_sms_provider(
                    &provider_type,
                    &used_for,
                    &mut merged_cfg,
                    &mut merged_sec,
                )?;
                if touches_cfg {
                    update_by
                        .data
                        .insert("providerConfig".to_string(), Value::Object(merged_cfg));
                }
                if touches_sec {
                    update_by.data.insert(
                        "providerSecrets".to_string(),
                        row_to_json_string(&merged_sec),
                    );
                }
            }
        }

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(CallSmsUpdateCarry {
                project_ids,
                made_default_ids,
                reset_health,
            }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<CallSmsUpdateCarry>() else {
            return Ok(());
        };
        if let Some(pool) = ctx.service.primary_pool() {
            for pid in carry.project_ids {
                settle_project_call_sms_defaults(pool, pid, &carry.made_default_ids).await?;
            }
            if carry.reset_health {
                for &id in updated_ids {
                    let _ = sqlx::query(
                        r#"UPDATE "ProjectCallSMSConfig"
                           SET "sendingHealth" = NULL, "failingNoticeSentToOwners" = FALSE
                           WHERE "_id" = $1"#,
                    )
                    .bind(id)
                    .execute(pool)
                    .await;
                }
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select: Map<String, Value> = ["_id", "projectId"]
            .iter()
            .map(|c| ((*c).to_string(), Value::Bool(true)))
            .collect();
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let mut project_ids: Vec<Uuid> = Vec::new();
        if let Some(pool) = ctx.service.primary_pool() {
            for row in &rows {
                if let Some(pid) = extract_uuid_value(row.get("projectId")) {
                    if !project_ids.contains(&pid) {
                        project_ids.push(pid);
                    }
                }
                if let Some(id) = extract_uuid_value(row.get("_id")) {
                    // Release rented Twilio numbers attached to this config (`#14454` Finding 6)
                    // and detach incoming call policy references before deletion.
                    if let Err(err) =
                        release_twilio_numbers_for_call_sms_config(pool, ctx.service, id).await
                    {
                        tracing::warn!(
                            config_id = %id,
                            error = %err,
                            "Best-effort Twilio phone number release failed on ProjectCallSMSConfig delete"
                        );
                    }
                    let _ = sqlx::query(
                        r#"UPDATE "IncomingCallPolicy"
                           SET "projectCallSMSConfigId" = NULL
                           WHERE "projectCallSMSConfigId" = $1"#,
                    )
                    .bind(id)
                    .execute(pool)
                    .await;
                }
            }
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(CallSmsDeleteCarry { project_ids }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_delete.carry_forward.take::<CallSmsDeleteCarry>() else {
            return Ok(());
        };
        if let Some(pool) = ctx.service.primary_pool() {
            for pid in carry.project_ids {
                settle_project_call_sms_defaults(pool, pid, &[]).await?;
            }
        }
        Ok(())
    }
}

// ---------- 10. HostCredentialProfileHooks ----------

struct HostCredentialProfileHooks;

const HOST_CRED_SECRET_FLAGS: &[(&str, &str)] = &[
    ("password", "isPasswordSet"),
    ("sshPrivateKey", "isSshPrivateKeySet"),
    ("sshPassphrase", "isSshPassphraseSet"),
    ("snmpCommunity", "isSnmpCommunitySet"),
    ("snmpV3AuthKey", "isSnmpV3AuthKeySet"),
    ("snmpV3PrivKey", "isSnmpV3PrivKeySet"),
];

struct HostCredUpdateCarry {
    credentials_changed: bool,
    updated_flags: Vec<(Uuid, [bool; 6])>,
}

fn validate_host_cred_protocol(protocol: &str) -> Result<&'static str, DbError> {
    match protocol.trim().to_ascii_lowercase().as_str() {
        "ssh" => Ok("SSH"),
        "winrm" => Ok("WinRM"),
        "snmp" => Ok("SNMP"),
        "redfish" => Ok("Redfish"),
        _ => Err(DbError::BadData(
            "protocol must be SSH, WinRM, SNMP, or Redfish.".to_string(),
        )),
    }
}

fn default_host_cred_auth_method(protocol: &str) -> &'static str {
    match protocol {
        "SSH" => "SshKey",
        "WinRM" => "Password",
        "SNMP" => "SnmpV2c",
        "Redfish" => "Password",
        _ => "Password",
    }
}

fn next_secret_flag(incoming: Option<&Value>, saved_flag: bool) -> bool {
    match incoming {
        None => saved_flag,
        Some(Value::Null) => false,
        Some(Value::String(s)) if s.trim().is_empty() => saved_flag,
        Some(Value::String(_)) => true,
        Some(_) => saved_flag,
    }
}

/// One-off repair backfilling all six `is*Set` columns on existing `HostCredentialProfile` rows (`#14467` Finding 4).
pub async fn repair_host_credential_profile_flags(pool: &PgPool) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"UPDATE "HostCredentialProfile"
           SET "isPasswordSet" = (COALESCE("password", '') <> ''),
               "isSshPrivateKeySet" = (COALESCE("sshPrivateKey", '') <> ''),
               "isSshPassphraseSet" = (COALESCE("sshPassphrase", '') <> ''),
               "isSnmpCommunitySet" = (COALESCE("snmpCommunity", '') <> ''),
               "isSnmpV3AuthKeySet" = (COALESCE("snmpV3AuthKey", '') <> ''),
               "isSnmpV3PrivKeySet" = (COALESCE("snmpV3PrivKey", '') <> ''),
               "credentialsUpdatedAt" = COALESCE("credentialsUpdatedAt", "updatedAt", NOW())
           WHERE "deletedAt" IS NULL
             AND (
               "isPasswordSet" IS DISTINCT FROM (COALESCE("password", '') <> '')
               OR "isSshPrivateKeySet" IS DISTINCT FROM (COALESCE("sshPrivateKey", '') <> '')
               OR "isSshPassphraseSet" IS DISTINCT FROM (COALESCE("sshPassphrase", '') <> '')
               OR "isSnmpCommunitySet" IS DISTINCT FROM (COALESCE("snmpCommunity", '') <> '')
               OR "isSnmpV3AuthKeySet" IS DISTINCT FROM (COALESCE("snmpV3AuthKey", '') <> '')
               OR "isSnmpV3PrivKeySet" IS DISTINCT FROM (COALESCE("snmpV3PrivKey", '') <> '')
             )"#,
    )
    .execute(pool)
    .await
    .map_err(|e| DbError::Database(format!("Could not repair HostCredentialProfile flags: {e}")))?;
    Ok(res.rows_affected())
}

#[async_trait]
impl ModelHooks for HostCredentialProfileHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let name = row_str(&create_by.data, "name").to_string();
        if name.is_empty() {
            return Err(DbError::BadData(
                "Credential profile name is required.".to_string(),
            ));
        }
        create_by.data.insert("name".to_string(), json!(name));

        let protocol = validate_host_cred_protocol(row_str(&create_by.data, "protocol"))?;
        create_by
            .data
            .insert("protocol".to_string(), json!(protocol));
        if row_str(&create_by.data, "authMethod").is_empty() {
            create_by.data.insert(
                "authMethod".to_string(),
                json!(default_host_cred_auth_method(protocol)),
            );
        }
        for trim_col in ["username", "winRmDomain"] {
            if let Some(s) = create_by.data.get(trim_col).and_then(Value::as_str) {
                let t = s.trim();
                if t.is_empty() {
                    create_by.data.insert(trim_col.to_string(), Value::Null);
                } else {
                    create_by.data.insert(trim_col.to_string(), json!(t));
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let now_iso = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        for &(secret_col, flag_col) in HOST_CRED_SECRET_FLAGS {
            let is_set = on_create
                .create_by
                .data
                .get(secret_col)
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            on_create
                .create_by
                .data
                .insert(flag_col.to_string(), json!(is_set));
        }
        on_create
            .create_by
            .data
            .insert("credentialsUpdatedAt".to_string(), json!(now_iso));
        Ok(())
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(n) = update_by.data.get("name").and_then(Value::as_str) {
            let t = n.trim();
            if t.is_empty() {
                return Err(DbError::BadData(
                    "Credential profile name is required.".to_string(),
                ));
            }
            update_by.data.insert("name".to_string(), json!(t));
        }
        for trim_col in ["username", "winRmDomain"] {
            if let Some(s) = update_by.data.get(trim_col).and_then(Value::as_str) {
                let t = s.trim();
                update_by.data.insert(
                    trim_col.to_string(),
                    if t.is_empty() { Value::Null } else { json!(t) },
                );
            }
        }
        if update_by.data.contains_key("protocol") {
            let p = validate_host_cred_protocol(row_str(&update_by.data, "protocol"))?;
            update_by.data.insert("protocol".to_string(), json!(p));
        }

        let cred_cols_touched = update_by.data.keys().any(|k| {
            !matches!(
                k.as_str(),
                "name" | "description" | "updatedAt" | "lastModifiedAt" | "lastModifiedByUserId"
            )
        });
        if !cred_cols_touched {
            return Ok(OnUpdate::new(update_by));
        }

        let select: Map<String, Value> = HOST_CRED_SECRET_FLAGS
            .iter()
            .map(|(_, flag_col)| ((*flag_col).to_string(), Value::Bool(true)))
            .chain(std::iter::once(("_id".to_string(), Value::Bool(true))))
            .collect();
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        let mut updated_flags = Vec::new();
        for row in &rows {
            let Some(id) = extract_uuid_value(row.get("_id")) else {
                continue;
            };
            let mut flags = [false; 6];
            for (idx, &(secret_col, flag_col)) in HOST_CRED_SECRET_FLAGS.iter().enumerate() {
                let saved = row.get(flag_col).and_then(Value::as_bool).unwrap_or(false);
                flags[idx] = next_secret_flag(update_by.data.get(secret_col), saved);
            }
            updated_flags.push((id, flags));
        }

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(HostCredUpdateCarry {
                credentials_changed: true,
                updated_flags,
            }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<HostCredUpdateCarry>() else {
            return Ok(());
        };
        if !carry.credentials_changed {
            return Ok(());
        }
        let now = Utc::now();
        if let Some(pool) = ctx.service.primary_pool() {
            for (id, flags) in carry.updated_flags {
                let _ = sqlx::query(
                    r#"UPDATE "HostCredentialProfile"
                       SET "isPasswordSet" = $2,
                           "isSshPrivateKeySet" = $3,
                           "isSshPassphraseSet" = $4,
                           "isSnmpCommunitySet" = $5,
                           "isSnmpV3AuthKeySet" = $6,
                           "isSnmpV3PrivKeySet" = $7,
                           "credentialsUpdatedAt" = $8
                       WHERE "_id" = $1"#,
                )
                .bind(id)
                .bind(flags[0])
                .bind(flags[1])
                .bind(flags[2])
                .bind(flags[3])
                .bind(flags[4])
                .bind(flags[5])
                .bind(now)
                .execute(pool)
                .await;

                // Resume Probe-collected hosts stuck in AuthFailed.
                let _ = sqlx::query(
                    r#"UPDATE "Host"
                       SET "collectionStatus" = 'Pending',
                           "nextCollectionAt" = $2,
                           "collectionSettingsVersion" = COALESCE("collectionSettingsVersion", 0) + 1
                       WHERE "hostCredentialProfileId" = $1
                         AND "collectionMethod" = 'Probe'
                         AND "collectionStatus" = 'AuthFailed'
                         AND "deletedAt" IS NULL"#,
                )
                .bind(id)
                .bind(now)
                .execute(pool)
                .await;
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select: Map<String, Value> = ["_id", "name"]
            .iter()
            .map(|c| ((*c).to_string(), Value::Bool(true)))
            .collect();
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        if let Some(pool) = ctx.service.primary_pool() {
            for row in &rows {
                let Some(id) = extract_uuid_value(row.get("_id")) else {
                    continue;
                };
                let label = row_str(row, "name");
                let label = if label.is_empty() {
                    "This credential profile"
                } else {
                    label
                };
                let count: i64 = sqlx::query_scalar(
                    r#"SELECT COUNT(*)::bigint FROM "Host"
                       WHERE "hostCredentialProfileId" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(id)
                .fetch_one(pool)
                .await
                .unwrap_or(0);
                if count > 0 {
                    let noun = if count == 1 { "host" } else { "hosts" };
                    return Err(DbError::BadData(format!(
                        "{label} is still used by {count} {noun}. Reassign or switch those {noun} before deleting this credential profile."
                    )));
                }
            }
        }
        Ok(OnDelete::new(delete_by))
    }
}

// ---------- 11. ExternalMcpServerHooks ----------

struct ExternalMcpServerHooks;

fn apply_mcp_auth_rules(
    data: &mut Map<String, Value>,
    existing: Option<&Map<String, Value>>,
) -> Result<(), DbError> {
    let url_raw = data
        .get("url")
        .and_then(Value::as_str)
        .or_else(|| existing.and_then(|e| e.get("url").and_then(Value::as_str)))
        .unwrap_or("");
    let valid_url = validate_outbound_http_url(url_raw, "External MCP server URL", true)?;
    if data.contains_key("url") || existing.is_none() {
        data.insert("url".to_string(), json!(valid_url));
    }

    if let Some(t) = data.get("toolCallTimeoutInSeconds").and_then(Value::as_i64) {
        if !(5..=300).contains(&t) {
            return Err(DbError::BadData(
                "toolCallTimeoutInSeconds must be between 5 and 300 seconds.".to_string(),
            ));
        }
    }

    let auth_type = data
        .get("authType")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            existing
                .and_then(|e| e.get("authType").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("None")
        .to_string();

    if !matches!(
        auth_type.as_str(),
        "None" | "Bearer" | "CustomHeaders" | "OAuth"
    ) {
        return Err(DbError::BadData(
            "authType must be None, Bearer, CustomHeaders, or OAuth.".to_string(),
        ));
    }
    data.insert("authType".to_string(), json!(auth_type));

    let effective_str = |key: &str| -> String {
        data.get(key)
            .and_then(Value::as_str)
            .or_else(|| existing.and_then(|e| e.get(key).and_then(Value::as_str)))
            .map(str::trim)
            .unwrap_or("")
            .to_string()
    };

    // Preserve _oneuptimeRunnerProxy header if present while clearing stale sign-in columns.
    let runner_proxy = data
        .get("headers")
        .and_then(Value::as_object)
        .and_then(|h| h.get("_oneuptimeRunnerProxy"))
        .or_else(|| {
            existing
                .and_then(|e| e.get("headers").and_then(Value::as_object))
                .and_then(|h| h.get("_oneuptimeRunnerProxy"))
        })
        .cloned();

    match auth_type.as_str() {
        "None" => {
            data.insert("bearerToken".to_string(), Value::Null);
            for k in [
                "oauthTokenUrl",
                "oauthClientId",
                "oauthClientSecret",
                "oauthScope",
                "oauthAudience",
            ] {
                data.insert(k.to_string(), Value::Null);
            }
            if let Some(proxy) = runner_proxy {
                let mut h = Map::new();
                h.insert("_oneuptimeRunnerProxy".to_string(), proxy);
                data.insert("headers".to_string(), Value::Object(h));
            } else {
                data.insert("headers".to_string(), Value::Null);
            }
        }
        "Bearer" => {
            if effective_str("bearerToken").is_empty() {
                return Err(DbError::BadData(
                    "bearerToken is required when authType is Bearer.".to_string(),
                ));
            }
            for k in [
                "oauthTokenUrl",
                "oauthClientId",
                "oauthClientSecret",
                "oauthScope",
                "oauthAudience",
            ] {
                data.insert(k.to_string(), Value::Null);
            }
            if let Some(proxy) = runner_proxy {
                let mut h = Map::new();
                h.insert("_oneuptimeRunnerProxy".to_string(), proxy);
                data.insert("headers".to_string(), Value::Object(h));
            } else {
                data.insert("headers".to_string(), Value::Null);
            }
        }
        "CustomHeaders" => {
            data.insert("bearerToken".to_string(), Value::Null);
            for k in [
                "oauthTokenUrl",
                "oauthClientId",
                "oauthClientSecret",
                "oauthScope",
                "oauthAudience",
            ] {
                data.insert(k.to_string(), Value::Null);
            }
            let headers_obj = data
                .get("headers")
                .and_then(Value::as_object)
                .cloned()
                .or_else(|| {
                    existing.and_then(|e| e.get("headers").and_then(Value::as_object).cloned())
                })
                .unwrap_or_default();
            let trimmed: Map<String, Value> = headers_obj
                .into_iter()
                .filter_map(|(k, v)| {
                    let kt = k.trim().to_string();
                    if kt.is_empty() {
                        return None;
                    }
                    Some((kt, v))
                })
                .collect();
            let non_proxy_count = trimmed
                .keys()
                .filter(|k| k.as_str() != "_oneuptimeRunnerProxy")
                .count();
            if non_proxy_count == 0 {
                return Err(DbError::BadData(
                    "At least one header is required when authType is CustomHeaders.".to_string(),
                ));
            }
            data.insert("headers".to_string(), Value::Object(trimmed));
        }
        "OAuth" => {
            let token_url = effective_str("oauthTokenUrl");
            validate_outbound_http_url(&token_url, "oauthTokenUrl", true)?;
            if effective_str("oauthClientId").is_empty()
                || effective_str("oauthClientSecret").is_empty()
            {
                return Err(DbError::BadData(
                    "oauthClientId and oauthClientSecret are required when authType is OAuth."
                        .to_string(),
                ));
            }
            data.insert("bearerToken".to_string(), Value::Null);
            if let Some(proxy) = runner_proxy {
                let mut h = Map::new();
                h.insert("_oneuptimeRunnerProxy".to_string(), proxy);
                data.insert("headers".to_string(), Value::Object(h));
            } else {
                data.insert("headers".to_string(), Value::Null);
            }
        }
        _ => {}
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for ExternalMcpServerHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if let (Some(pool), Some(pid)) = (
            ctx.service.primary_pool(),
            extract_uuid_value(create_by.data.get("projectId")),
        ) {
            let count: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*)::bigint FROM "ExternalMcpServer"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(pid)
            .fetch_one(pool)
            .await
            .unwrap_or(0);
            if count >= MAX_EXTERNAL_MCP_SERVERS_PER_PROJECT {
                return Err(DbError::BadData(format!(
                    "A project can have at most {MAX_EXTERNAL_MCP_SERVERS_PER_PROJECT} external MCP servers."
                )));
            }
        }
        apply_mcp_auth_rules(&mut create_by.data, None)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // Drop empty strings on secret columns so untouched edit forms preserve stored secrets.
        for secret_col in ["bearerToken", "oauthClientSecret"] {
            if let Some(Value::String(s)) = update_by.data.get(secret_col) {
                if s.trim().is_empty() {
                    update_by.data.remove(secret_col);
                }
            }
        }
        if let Some(Value::Object(h)) = update_by.data.get("headers") {
            if h.is_empty() {
                update_by.data.remove("headers");
            }
        }

        let touches_conn = [
            "url",
            "authType",
            "bearerToken",
            "headers",
            "oauthTokenUrl",
            "oauthClientId",
            "oauthClientSecret",
            "oauthScope",
            "oauthAudience",
            "toolCallTimeoutInSeconds",
        ]
        .iter()
        .any(|c| update_by.data.contains_key(*c));
        if !touches_conn {
            return Ok(OnUpdate::new(update_by));
        }

        let select: Map<String, Value> =
            std::iter::once(("_id".to_string(), Value::Bool(true))).collect();
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        if let Some(existing_id) = rows.first().and_then(|r| extract_uuid_value(r.get("_id"))) {
            let full_existing = ctx
                .service
                .find_one_by_id(ctx.table, existing_id, None, &InteractionProps::root())
                .await?;
            let existing = full_existing.as_ref().unwrap_or(&rows[0]);
            apply_mcp_auth_rules(&mut update_by.data, Some(existing))?;
        }
        Ok(OnUpdate::new(update_by))
    }
}

// ---------- 12. ProjectSMTPConfigHooks ----------

struct ProjectSMTPConfigHooks;

struct SmtpUpdateCarry {
    reset_health: bool,
}

fn apply_amazon_ses_rules(
    data: &mut Map<String, Value>,
    existing: Option<&Map<String, Value>>,
) -> Result<(), DbError> {
    let transport = data
        .get("transportType")
        .and_then(Value::as_str)
        .or_else(|| existing.and_then(|e| e.get("transportType").and_then(Value::as_str)))
        .map(str::trim)
        .unwrap_or("SMTP");
    if !transport.eq_ignore_ascii_case("Amazon SES") {
        return Ok(());
    }
    let auth_type = data
        .get("amazonSesAuthenticationType")
        .and_then(Value::as_str)
        .or_else(|| {
            existing.and_then(|e| e.get("amazonSesAuthenticationType").and_then(Value::as_str))
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Access Key")
        .to_string();

    if !matches!(auth_type.as_str(), "Access Key" | "IAM Role") {
        return Err(DbError::BadData(
            "amazonSesAuthenticationType must be \"Access Key\" or \"IAM Role\".".to_string(),
        ));
    }
    data.insert("amazonSesAuthenticationType".to_string(), json!(auth_type));

    if auth_type == "IAM Role" {
        let role_arn = data
            .get("amazonSesRoleArn")
            .and_then(Value::as_str)
            .or_else(|| existing.and_then(|e| e.get("amazonSesRoleArn").and_then(Value::as_str)))
            .map(str::trim)
            .unwrap_or("");
        if !is_valid_role_arn_str(role_arn) {
            return Err(DbError::BadData(
                "Enter a valid Amazon SES IAM role ARN.".to_string(),
            ));
        }
        let region = data
            .get("amazonSesRegion")
            .and_then(Value::as_str)
            .or_else(|| existing.and_then(|e| e.get("amazonSesRegion").and_then(Value::as_str)))
            .map(str::trim)
            .unwrap_or("");
        if region.is_empty() {
            return Err(DbError::BadData(
                "amazonSesRegion is required for Amazon SES IAM Role.".to_string(),
            ));
        }
        data.insert("amazonSesAccessKeyId".to_string(), Value::Null);
        data.insert("amazonSesSecretAccessKey".to_string(), Value::Null);
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for ProjectSMTPConfigHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        apply_amazon_ses_rules(&mut create_by.data, None)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let reset_health = PROJECT_SMTP_SENDING_COLUMNS
            .iter()
            .any(|c| update_by.data.contains_key(*c));
        let touches_ses = [
            "transportType",
            "amazonSesAuthenticationType",
            "amazonSesRoleArn",
            "amazonSesRegion",
            "amazonSesAccessKeyId",
            "amazonSesSecretAccessKey",
        ]
        .iter()
        .any(|c| update_by.data.contains_key(*c));
        if touches_ses {
            let select: Map<String, Value> =
                std::iter::once(("_id".to_string(), Value::Bool(true))).collect();
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            if let Some(existing_id) = rows.first().and_then(|r| extract_uuid_value(r.get("_id"))) {
                let full_existing = ctx
                    .service
                    .find_one_by_id(ctx.table, existing_id, None, &InteractionProps::root())
                    .await?;
                let existing = full_existing.as_ref().unwrap_or(&rows[0]);
                apply_amazon_ses_rules(&mut update_by.data, Some(existing))?;
            }
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(SmtpUpdateCarry { reset_health }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<SmtpUpdateCarry>() else {
            return Ok(());
        };
        if !carry.reset_health {
            return Ok(());
        }
        if let Some(pool) = ctx.service.primary_pool() {
            for &id in updated_ids {
                let _ = sqlx::query(
                    r#"UPDATE "ProjectSMTPConfig"
                       SET "sendingHealth" = NULL, "failingNoticeSentToOwners" = FALSE
                       WHERE "_id" = $1"#,
                )
                .bind(id)
                .execute(pool)
                .await;
            }
        }
        Ok(())
    }
}

// ---------- 13. CustomNotificationChannelHooks ----------

struct CustomNotificationChannelHooks;

struct CustomChannelUpdateCarry {
    enqueue_add_to_rules_ids: Vec<Uuid>,
    reset_delivery_health: bool,
}

fn validate_custom_channel_transport(
    data: &mut Map<String, Value>,
    existing: Option<&Map<String, Value>>,
) -> Result<(), DbError> {
    let transport = data
        .get("transport")
        .and_then(Value::as_str)
        .or_else(|| existing.and_then(|e| e.get("transport").and_then(Value::as_str)))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("http")
        .to_ascii_lowercase();
    if !matches!(transport.as_str(), "http" | "mqtt") {
        return Err(DbError::BadData(
            "transport must be \"http\" or \"mqtt\".".to_string(),
        ));
    }
    data.insert("transport".to_string(), json!(transport));

    let effective_str = |key: &str| -> String {
        data.get(key)
            .and_then(Value::as_str)
            .or_else(|| existing.and_then(|e| e.get(key).and_then(Value::as_str)))
            .map(str::trim)
            .unwrap_or("")
            .to_string()
    };

    if transport == "http" {
        let url = effective_str("webhookUrl");
        let valid = validate_outbound_http_url(&url, "webhookUrl", true)?;
        if data.contains_key("webhookUrl") || existing.is_none() {
            data.insert("webhookUrl".to_string(), json!(valid));
        }
    } else {
        let broker = effective_str("mqttBrokerUrl");
        if !(broker.starts_with("mqtt://") || broker.starts_with("mqtts://")) {
            return Err(DbError::BadData(
                "mqttBrokerUrl must start with mqtt:// or mqtts://.".to_string(),
            ));
        }
        if effective_str("mqttTopicTemplate").is_empty() {
            return Err(DbError::BadData(
                "mqttTopicTemplate is required for MQTT channels.".to_string(),
            ));
        }
        if let Some(qos) = data.get("mqttQos").and_then(Value::as_i64) {
            if !(0..=2).contains(&qos) {
                return Err(DbError::BadData("mqttQos must be 0, 1, or 2.".to_string()));
            }
        }
        let has_cert = !effective_str("mqttClientCertPem").is_empty();
        let has_key = !effective_str("mqttClientKeyPem").is_empty();
        if has_cert != has_key {
            return Err(DbError::BadData(
                "Provide both mqttClientCertPem and mqttClientKeyPem for MQTT client TLS."
                    .to_string(),
            ));
        }
    }
    Ok(())
}

/// The Enterprise job that adds a channel that pages everyone to everybody's on-call rules:
/// queued the moment a channel starts paging everyone, and run every five minutes besides.
pub const ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB: &str =
    "OnCallDutyPolicy:AddCustomChannelToEveryonesRules";

async fn enqueue_add_channel_to_rules(pool: &PgPool, channel_id: Uuid) {
    let queue = PgJobQueue::new(pool.clone());
    if queue.ensure_schema().await.is_ok() {
        let mut job = EnqueueJob::new(
            WORKER_QUEUE_NAME,
            json!({
                // The job that adds the channel to everybody's on-call rules, as Node queued it
                // (CustomNotificationChannelService's ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB_NAME).
                "jobName": ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB,
                "data": { "customNotificationChannelId": channel_id.to_string() },
            }),
        );
        job.idempotency_key = Some(format!(
            "custom-channel-add-rules:{}:{}",
            channel_id,
            Utc::now().timestamp() / 60
        ));
        let _ = queue.enqueue(&job).await;
    }
}

#[async_trait]
impl ModelHooks for CustomNotificationChannelHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let name = row_str(&create_by.data, "name").to_string();
        if name.is_empty() {
            return Err(DbError::BadData(
                "Custom notification channel name is required.".to_string(),
            ));
        }
        create_by.data.insert("name".to_string(), json!(name));

        if let Some(pool) = ctx.service.primary_pool() {
            let dup: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*)::bigint FROM "CustomNotificationChannel"
                   WHERE LOWER("name") = LOWER($1) AND "deletedAt" IS NULL"#,
            )
            .bind(&name)
            .fetch_one(pool)
            .await
            .unwrap_or(0);
            if dup > 0 {
                return Err(DbError::BadData(format!(
                    "A custom notification channel named \"{name}\" already exists."
                )));
            }
        }

        validate_custom_channel_transport(&mut create_by.data, None)?;

        if row_str(&create_by.data, "secret").is_empty() {
            create_by
                .data
                .insert("secret".to_string(), json!(random_hex_secret_32()));
        }
        create_by.data.remove("addedToEveryonesRulesAt");
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let is_enabled = created
            .get("isEnabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let page_everyone = created
            .get("pageEveryoneByDefault")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if is_enabled && page_everyone {
            if let (Some(pool), Some(id)) = (
                ctx.service.primary_pool(),
                extract_uuid_value(created.get("_id")),
            ) {
                enqueue_add_channel_to_rules(pool, id).await;
            }
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(val) = update_by.data.get("secret") {
            let blank = match val {
                Value::Null => true,
                Value::String(s) => s.trim().is_empty(),
                _ => false,
            };
            if blank {
                return Err(DbError::BadData(
                    "A signing secret is required: your service checks every request with it."
                        .to_string(),
                ));
            }
        }
        if let Some(n) = update_by.data.get("name").and_then(Value::as_str) {
            let trimmed = n.trim();
            if trimmed.is_empty() {
                return Err(DbError::BadData(
                    "Custom notification channel name is required.".to_string(),
                ));
            }
            update_by.data.insert("name".to_string(), json!(trimmed));
        }

        let select: Map<String, Value> =
            std::iter::once(("_id".to_string(), Value::Bool(true))).collect();
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        if let (Some(pool), Some(new_name)) = (
            ctx.service.primary_pool(),
            update_by.data.get("name").and_then(Value::as_str),
        ) {
            let own_ids: Vec<Uuid> = rows
                .iter()
                .filter_map(|r| extract_uuid_value(r.get("_id")))
                .collect();
            let dup: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*)::bigint FROM "CustomNotificationChannel"
                   WHERE LOWER("name") = LOWER($1)
                     AND "deletedAt" IS NULL
                     AND NOT ("_id" = ANY($2))"#,
            )
            .bind(new_name)
            .bind(&own_ids)
            .fetch_one(pool)
            .await
            .unwrap_or(0);
            if dup > 0 {
                return Err(DbError::BadData(format!(
                    "A custom notification channel named \"{new_name}\" already exists."
                )));
            }
        }

        let transport_touched = [
            "transport",
            "webhookUrl",
            "secret",
            "mqttBrokerUrl",
            "mqttTopicTemplate",
            "mqttQos",
            "mqttUsername",
            "mqttPassword",
            "mqttClientCertPem",
            "mqttClientKeyPem",
            "mqttCaCertPem",
        ]
        .iter()
        .any(|c| update_by.data.contains_key(*c));
        if transport_touched {
            if let Some(existing) = rows.first() {
                validate_custom_channel_transport(&mut update_by.data, Some(existing))?;
            }
        }

        let mut enqueue_add_to_rules_ids = Vec::new();
        for row in &rows {
            let Some(id) = extract_uuid_value(row.get("_id")) else {
                continue;
            };
            let was_enabled = row
                .get("isEnabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let was_page = row
                .get("pageEveryoneByDefault")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let next_enabled = update_by
                .data
                .get("isEnabled")
                .and_then(Value::as_bool)
                .unwrap_or(was_enabled);
            let next_page = update_by
                .data
                .get("pageEveryoneByDefault")
                .and_then(Value::as_bool)
                .unwrap_or(was_page);
            if next_enabled && next_page && !(was_enabled && was_page) {
                enqueue_add_to_rules_ids.push(id);
            }
        }

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(CustomChannelUpdateCarry {
                enqueue_add_to_rules_ids,
                reset_delivery_health: transport_touched,
            }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<CustomChannelUpdateCarry>() else {
            return Ok(());
        };
        if let Some(pool) = ctx.service.primary_pool() {
            if carry.reset_delivery_health {
                for &id in updated_ids {
                    let _ = sqlx::query(
                        r#"UPDATE "CustomNotificationChannel"
                           SET "deliveryHealth" = NULL
                           WHERE "_id" = $1"#,
                    )
                    .bind(id)
                    .execute(pool)
                    .await;
                }
            }
            for id in carry.enqueue_add_to_rules_ids {
                let _ = sqlx::query(
                    r#"UPDATE "CustomNotificationChannel"
                       SET "addedToEveryonesRulesAt" = NULL
                       WHERE "_id" = $1"#,
                )
                .bind(id)
                .execute(pool)
                .await;
                enqueue_add_channel_to_rules(pool, id).await;
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select: Map<String, Value> =
            std::iter::once(("_id".to_string(), Value::Bool(true))).collect();
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        if let Some(pool) = ctx.service.primary_pool() {
            for row in &rows {
                if let Some(id) = extract_uuid_value(row.get("_id")) {
                    let _ = sqlx::query(
                        r#"DELETE FROM "UserNotificationRule"
                           WHERE "customNotificationChannelId" = $1"#,
                    )
                    .bind(id)
                    .execute(pool)
                    .await;
                }
            }
        }
        Ok(OnDelete::new(delete_by))
    }
}

// ---------- 14. OpenStackProjectNoticeHooks ----------

struct OpenStackProjectNoticeHooks;

struct NoticeUpdateCarry {
    disarm_ids: Vec<Uuid>,
}

#[async_trait]
impl ModelHooks for OpenStackProjectNoticeHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let os_proj = row_str(&create_by.data, "openStackProjectId").to_string();
        if os_proj.is_empty() {
            return Err(DbError::BadData(
                "openStackProjectId is required.".to_string(),
            ));
        }
        create_by
            .data
            .insert("openStackProjectId".to_string(), json!(os_proj));

        if create_by.data.get("isEnabled") == Some(&Value::Bool(true)) && !create_by.props.is_root {
            return Err(DbError::BadData(
                "A notice starts off. Turn it on after its preview.".to_string(),
            ));
        }

        let email = row_str(&create_by.data, "email").to_string();
        let webhook = row_str(&create_by.data, "webhookUrl").to_string();
        let status_page_id = extract_uuid_value(create_by.data.get("statusPageId"));
        let recipients = usize::from(!email.is_empty())
            + usize::from(!webhook.is_empty())
            + usize::from(status_page_id.is_some());
        if recipients != 1 {
            return Err(DbError::BadData(
                "Choose exactly one recipient: email, webhookUrl, or statusPageId.".to_string(),
            ));
        }
        if !webhook.is_empty() {
            let valid = validate_outbound_http_url(&webhook, "webhookUrl", true)?;
            create_by
                .data
                .insert("webhookUrl".to_string(), json!(valid));
        }

        if let (Some(pool), Some(pid), Some(cid)) = (
            ctx.service.primary_pool(),
            extract_uuid_value(create_by.data.get("projectId")),
            extract_uuid_value(create_by.data.get("openStackCloudId")),
        ) {
            let dup: i64 = if !email.is_empty() {
                sqlx::query_scalar(
                    r#"SELECT COUNT(*)::bigint FROM "OpenStackProjectNotice"
                       WHERE "projectId" = $1 AND "openStackCloudId" = $2
                         AND "openStackProjectId" = $3 AND LOWER("email") = LOWER($4)
                         AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .bind(cid)
                .bind(&os_proj)
                .bind(&email)
                .fetch_one(pool)
                .await
                .unwrap_or(0)
            } else if !webhook.is_empty() {
                sqlx::query_scalar(
                    r#"SELECT COUNT(*)::bigint FROM "OpenStackProjectNotice"
                       WHERE "projectId" = $1 AND "openStackCloudId" = $2
                         AND "openStackProjectId" = $3 AND "webhookUrl" = $4
                         AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .bind(cid)
                .bind(&os_proj)
                .bind(&webhook)
                .fetch_one(pool)
                .await
                .unwrap_or(0)
            } else if let Some(spid) = status_page_id {
                sqlx::query_scalar(
                    r#"SELECT COUNT(*)::bigint FROM "OpenStackProjectNotice"
                       WHERE "projectId" = $1 AND "openStackCloudId" = $2
                         AND "openStackProjectId" = $3 AND "statusPageId" = $4
                         AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .bind(cid)
                .bind(&os_proj)
                .bind(spid)
                .fetch_one(pool)
                .await
                .unwrap_or(0)
            } else {
                0
            };
            if dup > 0 {
                return Err(DbError::BadData(
                    "This project already tells that recipient.".to_string(),
                ));
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(w) = update_by.data.get("webhookUrl").and_then(Value::as_str) {
            if !w.trim().is_empty() {
                let valid = validate_outbound_http_url(w, "webhookUrl", true)?;
                update_by
                    .data
                    .insert("webhookUrl".to_string(), json!(valid));
            }
        }
        let recipient_touched = update_by.data.contains_key("email")
            || update_by.data.contains_key("webhookUrl")
            || update_by.data.contains_key("statusPageId");
        if !recipient_touched {
            return Ok(OnUpdate::new(update_by));
        }
        let select: Map<String, Value> =
            std::iter::once(("_id".to_string(), Value::Bool(true))).collect();
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let disarm_ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|r| extract_uuid_value(r.get("_id")))
            .collect();
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(NoticeUpdateCarry { disarm_ids }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<NoticeUpdateCarry>() else {
            return Ok(());
        };
        if let Some(pool) = ctx.service.primary_pool() {
            for id in carry.disarm_ids {
                let _ = sqlx::query(
                    r#"UPDATE "OpenStackProjectNotice"
                       SET "isEnabled" = FALSE,
                           "previewSeenAt" = NULL,
                           "previewSeenByUserId" = NULL,
                           "previewedRecipient" = NULL,
                           "previewToken" = NULL
                       WHERE "_id" = $1"#,
                )
                .bind(id)
                .execute(pool)
                .await;
            }
        }
        Ok(())
    }
}

// ---------- 15. XcpNgConnectionHooks ----------

struct XcpNgConnectionHooks;

struct XcpNgUpdateCarry {
    token_changed_ids: Vec<(Uuid, bool)>,
    password_changed: Option<bool>,
    openmetrics_changed: Option<bool>,
}

#[async_trait]
impl ModelHooks for XcpNgConnectionHooks {
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let has_token = on_create
            .create_by
            .data
            .get("apiToken")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        let has_password = on_create
            .create_by
            .data
            .get("password")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        let has_om = on_create
            .create_by
            .data
            .get("openMetricsSecret")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        on_create
            .create_by
            .data
            .insert("isApiTokenSet".to_string(), json!(has_token));
        on_create
            .create_by
            .data
            .insert("isPasswordSet".to_string(), json!(has_password));
        on_create
            .create_by
            .data
            .insert("isOpenMetricsSecretSet".to_string(), json!(has_om));
        on_create.create_by.data.insert(
            "credentialsUpdatedAt".to_string(),
            json!(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
        );
        Ok(())
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_token = update_by.data.contains_key("apiToken");
        let touches_pw = update_by.data.contains_key("password");
        let touches_om = update_by.data.contains_key("openMetricsSecret");
        if !touches_token && !touches_pw && !touches_om {
            return Ok(OnUpdate::new(update_by));
        }

        let select: Map<String, Value> =
            std::iter::once(("_id".to_string(), Value::Bool(true))).collect();
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let token_set_opt = match update_by.data.get("apiToken") {
            Some(Value::Null) => Some(false),
            Some(Value::String(s)) if !s.trim().is_empty() => Some(true),
            _ => None,
        };
        let password_changed = match update_by.data.get("password") {
            Some(Value::Null) => Some(false),
            Some(Value::String(s)) if !s.trim().is_empty() => Some(true),
            _ => None,
        };
        let openmetrics_changed = match update_by.data.get("openMetricsSecret") {
            Some(Value::Null) => Some(false),
            Some(Value::String(s)) if !s.trim().is_empty() => Some(true),
            _ => None,
        };

        let token_changed_ids: Vec<(Uuid, bool)> = if let Some(is_set) = token_set_opt {
            rows.iter()
                .filter_map(|r| extract_uuid_value(r.get("_id")).map(|id| (id, is_set)))
                .collect()
        } else {
            Vec::new()
        };

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(XcpNgUpdateCarry {
                token_changed_ids,
                password_changed,
                openmetrics_changed,
            }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<XcpNgUpdateCarry>() else {
            return Ok(());
        };
        let now = Utc::now();
        if let Some(pool) = ctx.service.primary_pool() {
            for (id, is_set) in carry.token_changed_ids {
                // Token rotated or cleared: clear stale expiry & warning timestamp immediately!
                let _ = sqlx::query(
                    r#"UPDATE "XcpNgConnection"
                       SET "isApiTokenSet" = $2,
                           "apiTokenExpiresAt" = NULL,
                           "apiTokenExpiryWarnedAt" = NULL,
                           "credentialsUpdatedAt" = $3,
                           "collectionSettingsVersion" = COALESCE("collectionSettingsVersion", 0) + 1
                       WHERE "_id" = $1"#,
                )
                .bind(id)
                .bind(is_set)
                .bind(now)
                .execute(pool)
                .await;
            }
            if let Some(pw_set) = carry.password_changed {
                for &id in updated_ids {
                    let _ = sqlx::query(
                        r#"UPDATE "XcpNgConnection"
                           SET "isPasswordSet" = $2,
                               "credentialsUpdatedAt" = $3
                           WHERE "_id" = $1"#,
                    )
                    .bind(id)
                    .bind(pw_set)
                    .bind(now)
                    .execute(pool)
                    .await;
                }
            }
            if let Some(om_set) = carry.openmetrics_changed {
                for &id in updated_ids {
                    let _ = sqlx::query(
                        r#"UPDATE "XcpNgConnection"
                           SET "isOpenMetricsSecretSet" = $2,
                               "credentialsUpdatedAt" = $3
                           WHERE "_id" = $1"#,
                    )
                    .bind(id)
                    .bind(om_set)
                    .bind(now)
                    .execute(pool)
                    .await;
                }
            }
        }
        Ok(())
    }
}

/// Registers all 15 connection, secret-merging, credential, and notice model hooks
/// (`#14467` Findings 3, 4, 6, 7) into `registry`.
///
/// Wire into `ou-domain-core/src/hooks.rs::register_model_hooks_with_billing`:
/// `crate::cloud_parity::register_connection_and_credential_hooks(registry)?;`
pub fn register_connection_and_credential_hooks(
    registry: &mut PgHookRegistry,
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
    registry.register_additional(
        "SecurityEventConnection",
        Arc::new(SecurityEventConnectionHooks),
    )?;
    registry.register_additional(
        "LlmObservabilityConnection",
        Arc::new(LlmObservabilityConnectionHooks),
    )?;
    registry.register_additional(
        "SecurityEventDestination",
        Arc::new(SecurityEventDestinationHooks),
    )?;
    registry.register_additional("AuditLogExport", Arc::new(AuditLogExportHooks))?;
    registry.register_additional("VideoCallConnection", Arc::new(VideoCallConnectionHooks))?;
    registry.register_additional("ProjectCallSMSConfig", Arc::new(ProjectCallSMSConfigHooks))?;
    registry.register_additional(
        "HostCredentialProfile",
        Arc::new(HostCredentialProfileHooks),
    )?;
    registry.register_additional("ExternalMcpServer", Arc::new(ExternalMcpServerHooks))?;
    registry.register_additional("ProjectSMTPConfig", Arc::new(ProjectSMTPConfigHooks))?;
    registry.register_additional(
        "CustomNotificationChannel",
        Arc::new(CustomNotificationChannelHooks),
    )?;
    registry.register_additional(
        "OpenStackProjectNotice",
        Arc::new(OpenStackProjectNoticeHooks),
    )?;
    registry.register_additional("XcpNgConnection", Arc::new(XcpNgConnectionHooks))?;
    Ok(())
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
