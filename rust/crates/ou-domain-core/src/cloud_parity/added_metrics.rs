use super::*;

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

/// The name an added metric is stored under, in lower case, as ingest stores it
/// (`getCloudAddedMetricStoredName`).
pub fn get_cloud_added_metric_stored_name(metric: &CloudAddedMetric) -> String {
    match metric.provider.as_str() {
        "azure" => {
            crate::cloud_reads::azure_catalog::stored_metric_name(&metric.name, &metric.aggregation)
        }
        "aws" => crate::cloud_reads::aws_catalog::stored_metric_name(
            metric.namespace.as_deref().unwrap_or(""),
            &metric.name,
        )
        .to_lowercase(),
        _ => metric.name.to_lowercase(),
    }
}

pub(super) fn is_gcp_metric_type(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'.' | b'_' | b'/' | b'-'))
}

pub(super) fn is_gcp_resource_type(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'.')
}

pub(super) fn is_gcp_label_key(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

pub(super) fn is_gcp_filter_label(key: &str, value: &str) -> bool {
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

pub(super) fn is_same_added_metric(a: &CloudAddedMetric, b: &CloudAddedMetric) -> bool {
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

pub(super) type ProviderIdentifiers = (
    Option<String>,
    Option<Vec<CloudAddedMetricDimension>>,
    Option<BTreeMap<String, String>>,
);

/// Extracts provider identifiers (AWS dimensions, Azure resourceId, GCP resourceLabels) from a resource.
pub(super) fn extract_resource_provider_identifiers(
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
