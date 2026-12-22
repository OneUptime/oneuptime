//! Live published metric discovery for `POST /cloud-connection/resource-metrics/:id/published`
//! (Node's `CloudResourceMetrics.listPublished` and `CloudPublishedMetrics`, #9563/#9808/#9809/#16136).
//!
//! Queries AWS CloudWatch (`ListMetrics` + up to 2 `GetMetricData` unit probes), Azure Monitor
//! (`Microsoft.Insights/metricDefinitions`), or GCP Cloud Monitoring (`metricDescriptors`),
//! enforces per-connection `CloudLiveReadRateLimit` (`published-metrics:{connection_id}`),
//! persists learned AWS metric units onto `CloudConnection.addedMetrics`, sorts results in
//! Node's UI order, and returns numeric `addedForResource` plus Azure call counters.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use ou_telemetry::discovery::cloud_catalog::CLOUDWATCH_RULES;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};
use uuid::Uuid;

use crate::cloud_costs::aws::{is_organization as is_aws_organization, sts_region};
use crate::cloud_costs::gcp::{
    encode as encode_gcp_component, read_key as read_gcp_key, request as gcp_request,
    sign_in as gcp_sign_in,
};
use crate::cloud_costs::records::{ReadBudget, ReadError, BUDGET_SPENT_MESSAGE};
use crate::cloud_live_reads::CLOUD_LIVE_READS_PER_MINUTE;
use crate::cloud_parity::{
    get_cloud_added_metrics_of_resource, is_cloud_added_metric_split, read_cloud_added_metrics,
    CloudAddedMetric, CloudAddedMetricDimension, CloudResourceMetricsContext,
};
use crate::cloud_reads::aws_added;
use crate::cloud_reads::aws_catalog;
use crate::cloud_reads::aws_cloudwatch::{
    CloudWatch, Dimension, MetricQuery, MetricResult, AWS_CLOUDWATCH_UNITS,
};
use crate::cloud_reads::azure_catalog;
use crate::cloud_reads::azure_metrics::{
    five_minute_cursor, pick_grain, read_group_key, select_metrics, MetricDefinition,
};
use crate::cloud_reads::azure_read;
use crate::cloud_reads::gcp_catalog;
use crate::cloud_reads::gcp_split::{rank_key as gcp_rank_key, Unranked as GcpSplitUnranked};
use crate::cloud_savings::aws::sign_in as aws_sign_in;
use crate::cloud_savings::azure::{is_guid as is_azure_guid, sign_in as azure_sign_in};
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings};
use crate::cloud_savings::clouds::Clouds;
use crate::state::CoreDomainState;
use crate::DomainError;

/// Maximum cloud API calls per published-metrics listing (`CLOUD_PUBLISHED_METRICS_MAX_REQUESTS`).
pub const CLOUD_PUBLISHED_METRICS_MAX_REQUESTS: u32 = 25;
/// Maximum wall time for one listing (`CLOUD_PUBLISHED_METRICS_MAX_DURATION_MS`).
pub const CLOUD_PUBLISHED_METRICS_MAX_DURATION: Duration = Duration::from_secs(25);
/// Maximum AWS unit probes (`GetMetricData`) per listing (`CLOUD_PUBLISHED_METRICS_UNIT_PROBES`).
pub const CLOUD_PUBLISHED_METRICS_UNIT_PROBES: usize = 2;
/// Lookback window in days for AWS unit probing (`AWS_UNIT_LOOK_BACK_DAYS`).
const AWS_UNIT_LOOK_BACK_DAYS: i64 = 14;
const DAY_SECONDS: i64 = 24 * 60 * 60;
const AZURE_METRIC_DEFINITIONS_API_VERSION: &str = "2018-01-01";
const GCP_DESCRIPTOR_PAGE_SIZE: &str = "10000";
const GCP_DESCRIPTOR_MAX_PAGES: usize = 20;
const GCP_MONITORING_API: &str = "monitoring.googleapis.com";
const RATE_LIMIT_NAMESPACE: &str = "cloud-live-read";
const RATE_LIMIT_WINDOW_MS: i64 = 60_000;
const RATE_LIMIT_COUNT_KEPT: Duration = Duration::from_secs(120);

const AWS_CLOUDWATCH_DIMENSION_PREFIX: &str = "aws.cloudwatch.dimension.";
const AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE: &str = "aws.cloudwatch.namespace";
const AZURE_MONITOR_RESOURCE_ID_ATTRIBUTE: &str = "azure.resource.id";
const CLOUD_ACCOUNT_ID_ATTRIBUTE: &str = "cloud.account.id";
const CLOUD_REGION_ATTRIBUTE: &str = "cloud.region";

const AZURE_ADDED_METRIC_AGGREGATIONS: &[&str] =
    &["Average", "Total", "Maximum", "Minimum", "Count"];
const AZURE_ADDED_METRIC_GRAINS: &[&str] = &["PT1M", "PT5M", "PT15M", "PT30M", "PT1H"];
const GCP_SPLIT_ALIGNERS: &[&str] = &["ALIGN_RATE", "ALIGN_MEAN"];

const RATE_LIMITED_MESSAGE: &str =
    "This cloud connection was asked for resources' metrics many times in the last minute. Try again in a minute.";
const NO_CONNECTION_MESSAGE: &str =
    "No cloud connection reads this resource, so OneUptime cannot ask its cloud what it publishes. Connect its account under Cloud > Connect.";
const DISABLED_CONNECTION_MESSAGE: &str =
    "This resource's cloud connection is turned off. Turn it on under Cloud > Connect to list or add its metrics.";
const UNSUPPORTED_PROVIDER_MESSAGE: &str =
    "OneUptime cannot list the metrics of a resource of this cloud.";
const MISSING_AZURE_ARM_ID_MESSAGE: &str =
    "This resource's Azure resource ID is not known yet, so its metrics cannot be listed.";
const MISSING_AWS_PLACE_MESSAGE: &str =
    "This resource's CloudWatch namespace and dimensions are not known yet, so its metrics cannot be listed. They are recorded with its next metrics.";
const MISSING_GCP_PLACE_MESSAGE: &str =
    "This resource's project or type is not known, so its metrics cannot be listed.";

/// A dimension a published metric can be split by (`CloudPublishedMetricSplit`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudPublishedMetricSplit {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub values: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_learned_from_every_value: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub learned_values_per_resource: Option<u64>,
}

/// One metric a cloud resource publishes (`CloudPublishedMetric`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudPublishedMetric {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub unit: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    pub aggregation: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grain: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<Vec<CloudAddedMetricDimension>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub splits: Option<Vec<CloudPublishedMetricSplit>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_split_required: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_split_by: Option<String>,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_scope: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block: Option<String>,
}

struct ReadPublishedOutcome {
    metrics: Vec<CloudPublishedMetric>,
    azure_metrics_in_call: Option<usize>,
    azure_has_five_minute_call: bool,
}

struct LoadedConnection {
    id: Uuid,
    provider: String,
    config: Option<Value>,
    secrets_text: String,
    pull_state: Map<String, Value>,
}

struct MetricStatusFields {
    status: String,
    added_key: Option<String>,
    added_scope: Option<String>,
    added_split_by: Option<String>,
}

/// Lists published metrics for a `CloudResource` (`CloudResourceMetrics.listPublished`).
pub async fn list_published_metrics(
    state: &CoreDomainState,
    project_id: &str,
    ctx: &CloudResourceMetricsContext,
    can_edit: bool,
) -> Result<Value, DomainError> {
    let applying = get_cloud_added_metrics_of_resource(
        &ctx.added_metrics,
        &ctx.resource_type,
        &ctx.resource_id,
    );
    let added_for_resource = applying.len();

    let (metrics, azure_metrics_in_call, azure_has_five_minute_call) =
        if let (Some(clouds), Some(pool)) = (state.clouds.as_ref(), state.store.pg_pool()) {
            let conn = load_connection_for_resource(pool, project_id, ctx).await?;
            let now_ms = state.now_ms();
            if !take_rate_limit(state, clouds, conn.id, now_ms).await {
                return Err(DomainError::BadData(RATE_LIMITED_MESSAGE.to_string()));
            }
            let pid = Uuid::parse_str(project_id)
                .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
            let settings = ConnectionSettings::from_row(
                pid,
                conn.id,
                &conn.provider,
                conn.config.as_ref(),
                &conn.secrets_text,
                &state.config.encryption_secret,
                state.config.previous_encryption_secret.as_deref(),
            )
            .map_err(cloud_error_to_domain)?;
            let budget = ReadBudget::new(
                CLOUD_PUBLISHED_METRICS_MAX_REQUESTS,
                CLOUD_PUBLISHED_METRICS_MAX_DURATION,
            );
            let now = DateTime::<Utc>::from_timestamp_millis(now_ms).unwrap_or_else(Utc::now);
            let attrs = read_string_attributes(ctx.telemetry_attributes.as_ref());
            let mut learned_units: HashMap<String, String> = HashMap::new();

            let outcome = match ctx.provider.as_str() {
                "azure" => {
                    read_azure_published(clouds, &settings, &budget, ctx, &attrs, &applying).await?
                }
                "aws" => {
                    read_aws_published(
                        clouds,
                        &settings,
                        &budget,
                        &conn.pull_state,
                        ctx,
                        &attrs,
                        &applying,
                        now,
                        &mut learned_units,
                    )
                    .await?
                }
                "gcp" => {
                    read_gcp_published(
                        clouds,
                        &settings,
                        &budget,
                        &conn.pull_state,
                        ctx,
                        &attrs,
                        &applying,
                    )
                    .await?
                }
                _ => {
                    return Err(DomainError::BadData(
                        UNSUPPORTED_PROVIDER_MESSAGE.to_string(),
                    ));
                }
            };

            if !learned_units.is_empty() {
                keep_learned_units(pool, conn.id, &learned_units).await?;
            }

            (
                sort_cloud_published_metrics(outcome.metrics),
                outcome.azure_metrics_in_call,
                outcome.azure_has_five_minute_call,
            )
        } else {
            (Vec::new(), None, false)
        };

    let mut answer = Map::new();
    answer.insert("provider".to_string(), json!(ctx.provider));
    answer.insert("resourceType".to_string(), json!(ctx.resource_type));
    answer.insert("metrics".to_string(), json!(metrics));
    answer.insert(
        "resourcesOfType".to_string(),
        json!(ctx.sibling_resources.len()),
    );
    answer.insert(
        "readIntervalInMinutes".to_string(),
        json!(ctx.read_interval_in_minutes),
    );
    if let Some(in_call) = azure_metrics_in_call {
        answer.insert("azureMetricsInCall".to_string(), json!(in_call));
    }
    if azure_has_five_minute_call {
        answer.insert("azureHasFiveMinuteCall".to_string(), json!(true));
    }
    answer.insert("addedForResource".to_string(), json!(added_for_resource));
    answer.insert("canEdit".to_string(), json!(can_edit));
    Ok(Value::Object(answer))
}

async fn load_connection_for_resource(
    pool: &PgPool,
    project_id: &str,
    ctx: &CloudResourceMetricsContext,
) -> Result<LoadedConnection, DomainError> {
    let Some(conn_id_str) = ctx.connection_id.as_deref() else {
        return Err(DomainError::BadData(NO_CONNECTION_MESSAGE.to_string()));
    };
    let (Ok(cid), Ok(pid)) = (Uuid::parse_str(conn_id_str), Uuid::parse_str(project_id)) else {
        return Err(DomainError::BadData(NO_CONNECTION_MESSAGE.to_string()));
    };
    let failed = |err: sqlx::Error| {
        DomainError::Internal(format!(
            "Failed reading cloud connection for published metrics: {err}"
        ))
    };
    let row = sqlx::query(
        r#"SELECT "_id", "provider", "config", "secrets"::text AS "secretsText",
                  "isEnabled", "pullState"
           FROM "CloudConnection"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(cid)
    .bind(pid)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    let Some(row) = row else {
        return Err(DomainError::BadData(NO_CONNECTION_MESSAGE.to_string()));
    };
    let provider: String = row
        .try_get::<Option<String>, _>("provider")
        .map_err(failed)?
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if provider != ctx.provider {
        return Err(DomainError::BadData(NO_CONNECTION_MESSAGE.to_string()));
    }
    let is_enabled: bool = row
        .try_get::<Option<bool>, _>("isEnabled")
        .map_err(failed)?
        .unwrap_or(false);
    if !is_enabled {
        return Err(DomainError::BadData(
            DISABLED_CONNECTION_MESSAGE.to_string(),
        ));
    }
    let pull_state = row
        .try_get::<Option<Value>, _>("pullState")
        .map_err(failed)?
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    Ok(LoadedConnection {
        id: row.try_get("_id").map_err(failed)?,
        provider,
        config: row.try_get("config").map_err(failed)?,
        secrets_text: row
            .try_get::<Option<String>, _>("secretsText")
            .map_err(failed)?
            .unwrap_or_default(),
        pull_state,
    })
}

async fn take_rate_limit(
    state: &CoreDomainState,
    clouds: &Clouds,
    connection_id: Uuid,
    now_ms: i64,
) -> bool {
    let account = format!("published-metrics:{connection_id}");
    if let Some(cache) = state.atomic_cache.as_ref() {
        let window = now_ms.div_euclid(RATE_LIMIT_WINDOW_MS);
        let key = format!("{RATE_LIMIT_NAMESPACE}-{account}:{window}");
        match cache
            .increment_with_expiry(&key, RATE_LIMIT_COUNT_KEPT)
            .await
        {
            Ok(taken) => return taken <= CLOUD_LIVE_READS_PER_MINUTE,
            Err(error) => tracing::debug!(
                "Published-metrics rate limit for {account} fell back to local window ({error})."
            ),
        }
    }
    clouds.app_service_reads.lock().take_local(&account, now_ms)
}

fn cloud_error_to_domain(err: CloudError) -> DomainError {
    DomainError::BadData(err.message)
}

fn read_error_to_domain(err: ReadError) -> DomainError {
    match err {
        ReadError::BudgetSpent => DomainError::BadData(BUDGET_SPENT_MESSAGE.to_string()),
        ReadError::Cloud(cloud) => cloud_error_to_domain(cloud),
    }
}

fn read_string_attributes(value: Option<&Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(obj) = value.and_then(Value::as_object) else {
        return out;
    };
    for (key, item) in obj {
        if !key.is_empty() {
            if let Some(text) = item.as_str() {
                if !text.trim().is_empty() {
                    out.insert(key.clone(), text.to_string());
                }
            }
        }
    }
    out
}

fn status_of(
    applying: &[CloudAddedMetric],
    namespace: Option<&str>,
    name: &str,
    is_key: bool,
) -> MetricStatusFields {
    if is_key {
        return MetricStatusFields {
            status: "key".to_string(),
            added_key: None,
            added_scope: None,
            added_split_by: None,
        };
    }
    let ns_lower = namespace.unwrap_or("").to_ascii_lowercase();
    let addition = applying.iter().find(|metric| {
        metric.name.eq_ignore_ascii_case(name)
            && metric
                .namespace
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase()
                == ns_lower
    });
    match addition {
        Some(added) => MetricStatusFields {
            status: "added".to_string(),
            added_key: Some(added.key.clone()),
            added_scope: Some(added.scope.clone()),
            added_split_by: added.split_by.clone().filter(|s| !s.is_empty()),
        },
        None => MetricStatusFields {
            status: "available".to_string(),
            added_key: None,
            added_scope: None,
            added_split_by: None,
        },
    }
}

/// Sorts published metrics in Node's exact UI order (`sortCloudPublishedMetrics`):
/// added first, then available (unblocked), then blocked, then key metrics; tiebreak by
/// lowercased `displayName` or `name`.
pub fn sort_cloud_published_metrics(
    mut metrics: Vec<CloudPublishedMetric>,
) -> Vec<CloudPublishedMetric> {
    let rank = |m: &CloudPublishedMetric| -> u8 {
        if m.status == "added" {
            0
        } else if m.status == "key" {
            3
        } else if m.block.is_some() {
            2
        } else {
            1
        }
    };
    metrics.sort_by(|a, b| {
        rank(a).cmp(&rank(b)).then_with(|| {
            let name_a = a
                .display_name
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&a.name)
                .to_ascii_lowercase();
            let name_b = b
                .display_name
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&b.name)
                .to_ascii_lowercase();
            name_a.cmp(&name_b)
        })
    });
    metrics
}

// ============================================================================
// Azure Monitor — Microsoft.Insights/metricDefinitions
// ============================================================================

struct AzureRichDefinition {
    base: MetricDefinition,
    display_name: Option<String>,
    description: Option<String>,
    is_dimension_required: bool,
    dimensions: Vec<(String, String)>,
}

fn read_azure_rich_definitions(answer: &Value) -> Vec<AzureRichDefinition> {
    let text = |v: Option<&Value>| {
        v.and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string()
    };
    let Some(items) = answer.get("value").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for def in items {
        let name = text(def.get("name").and_then(|n| n.get("value")));
        if name.is_empty() {
            continue;
        }
        let display_name_raw = text(def.get("name").and_then(|n| n.get("localizedValue")));
        let description_raw = text(def.get("displayDescription"));
        let unit = text(def.get("unit"));
        let primary_aggregation = text(def.get("primaryAggregationType"));
        let time_grains: Vec<String> = def
            .get("metricAvailabilities")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .map(|a| text(a.get("timeGrain")))
            .filter(|g| !g.is_empty())
            .collect();
        let supported_aggregations: Vec<String> = def
            .get("supportedAggregationTypes")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .map(|a| text(Some(a)))
            .filter(|a| !a.is_empty() && a != "None")
            .collect();
        let dimensions: Vec<(String, String)> = def
            .get("dimensions")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|d| {
                let d_name = text(d.get("value"));
                if d_name.is_empty() {
                    return None;
                }
                let d_display = text(d.get("localizedValue"));
                Some((d_name, d_display))
            })
            .collect();
        let is_dimension_required = def
            .get("isDimensionRequired")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        out.push(AzureRichDefinition {
            base: MetricDefinition {
                name,
                unit,
                primary_aggregation,
                time_grains,
                supported_aggregations,
            },
            display_name: (!display_name_raw.is_empty()).then_some(display_name_raw),
            description: (!description_raw.is_empty()).then_some(description_raw),
            is_dimension_required,
            dimensions,
        });
    }
    out
}

fn validate_azure_app_settings(settings: &ConnectionSettings) -> Result<bool, DomainError> {
    let cloud_raw = settings.config_text("cloud");
    let cloud = if cloud_raw.is_empty() {
        "public".to_string()
    } else {
        cloud_raw.to_ascii_lowercase()
    };
    if cloud != "public" && cloud != "usgov" {
        return Err(DomainError::BadData(format!(
            "Cloud must be \"public\" or \"usgov\"; received \"{cloud}\"."
        )));
    }
    if !is_azure_guid(&settings.config_text("clientId")) {
        return Err(DomainError::BadData(
            "Application (client) ID must be a GUID such as 00000000-0000-0000-0000-000000000000."
                .to_string(),
        ));
    }
    Ok(cloud == "usgov")
}

async fn read_azure_published(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    budget: &ReadBudget,
    ctx: &CloudResourceMetricsContext,
    attrs: &BTreeMap<String, String>,
    applying: &[CloudAddedMetric],
) -> Result<ReadPublishedOutcome, DomainError> {
    let arm_id = attrs
        .get(AZURE_MONITOR_RESOURCE_ID_ATTRIBUTE)
        .map(String::as_str)
        .or(ctx.provider_resource_id.as_deref())
        .unwrap_or("")
        .trim();
    if !arm_id.starts_with("/subscriptions/") {
        return Err(DomainError::BadData(
            MISSING_AZURE_ARM_ID_MESSAGE.to_string(),
        ));
    }
    let us_gov = validate_azure_app_settings(settings)?;
    let token = azure_sign_in(clouds, settings, us_gov)
        .await
        .map_err(cloud_error_to_domain)?;
    let secret = settings.secret_text("clientSecret");
    let management = clouds.endpoints.azure_management(us_gov);
    let url = format!(
        "{management}{arm_id}/providers/Microsoft.Insights/metricDefinitions?api-version={AZURE_METRIC_DEFINITIONS_API_VERSION}"
    );
    let answer = azure_read::get(
        clouds,
        &token,
        &secret,
        &url,
        "metric definitions request",
        budget,
    )
    .await
    .map_err(cloud_error_to_domain)?;

    let definitions = read_azure_rich_definitions(&answer);
    let key_metrics = azure_catalog::key_metrics(&ctx.resource_type);
    let key_names: HashSet<String> = key_metrics
        .map(|km| {
            azure_catalog::read_metric_names(km)
                .into_iter()
                .map(str::to_ascii_lowercase)
                .collect()
        })
        .unwrap_or_default();

    let metrics: Vec<CloudPublishedMetric> = definitions
        .iter()
        .map(|def| {
            let grain = pick_grain(&def.base.time_grains);
            let is_readable = grain
                .as_deref()
                .is_some_and(|g| AZURE_ADDED_METRIC_GRAINS.contains(&g));
            let splits: Vec<CloudPublishedMetricSplit> = def
                .dimensions
                .iter()
                .filter(|(name, _)| is_cloud_added_metric_split("azure", name))
                .map(|(name, display)| CloudPublishedMetricSplit {
                    name: name.clone(),
                    display_name: (!display.is_empty() && display != name).then(|| display.clone()),
                    values: None,
                    is_learned_from_every_value: None,
                    learned_values_per_resource: None,
                })
                .collect();
            let block = if def.is_dimension_required && splits.is_empty() {
                Some("needs-dimension".to_string())
            } else if !is_readable
                || !AZURE_ADDED_METRIC_AGGREGATIONS.contains(&def.base.primary_aggregation.as_str())
            {
                Some("coarse-grain".to_string())
            } else if def.base.name.contains(',') {
                Some("unreadable".to_string())
            } else {
                None
            };
            let st = status_of(
                applying,
                None,
                &def.base.name,
                key_names.contains(&def.base.name.to_ascii_lowercase()),
            );
            CloudPublishedMetric {
                name: def.base.name.clone(),
                display_name: def.display_name.clone().filter(|d| d != &def.base.name),
                description: def.description.clone(),
                unit: def.base.unit.clone(),
                namespace: None,
                aggregation: def.base.primary_aggregation.clone(),
                grain,
                dimensions: None,
                is_split_required: (def.is_dimension_required && !splits.is_empty())
                    .then_some(true),
                splits: (!splits.is_empty()).then_some(splits),
                added_split_by: st.added_split_by,
                status: st.status,
                added_key: st.added_key,
                added_scope: st.added_scope,
                block,
            }
        })
        .collect();

    let simple_defs: Vec<MetricDefinition> = definitions.into_iter().map(|d| d.base).collect();
    let selected = key_metrics
        .map(|km| select_metrics(km, &simple_defs, applying))
        .unwrap_or_default();
    let minute_call = selected
        .iter()
        .filter(|m| read_group_key(&ctx.resource_type, m) == "PT1M")
        .count();
    let five_min_cursor = five_minute_cursor();
    let has_five_minute_call = selected
        .iter()
        .any(|m| read_group_key(&ctx.resource_type, m) == five_min_cursor);

    Ok(ReadPublishedOutcome {
        metrics,
        azure_metrics_in_call: Some(minute_call),
        azure_has_five_minute_call: has_five_minute_call,
    })
}

// ============================================================================
// AWS CloudWatch — ListMetrics + GetMetricData unit probing
// ============================================================================

fn aws_namespace_of_type(resource_type: &str) -> Option<&'static str> {
    let wanted = resource_type.trim().to_ascii_lowercase();
    CLOUDWATCH_RULES
        .iter()
        .find(|rule| {
            rule.resource_type.to_ascii_lowercase() == wanted
                && aws_catalog::namespace_key_metrics(rule.namespace).is_some()
        })
        .map(|rule| rule.namespace)
}

fn aws_dimensions_of_attributes(
    attrs: &BTreeMap<String, String>,
) -> Vec<CloudAddedMetricDimension> {
    let mut dims: Vec<CloudAddedMetricDimension> = attrs
        .iter()
        .filter_map(|(key, value)| {
            key.strip_prefix(AWS_CLOUDWATCH_DIMENSION_PREFIX)
                .map(|name| CloudAddedMetricDimension {
                    name: name.to_string(),
                    value: value.clone(),
                })
        })
        .collect();
    dims.sort_by(|a, b| a.name.cmp(&b.name));
    dims
}

/// Exact Node `getAwsDefaultStatistic` (`CloudResourceMetrics.ts:188-195, 315-321`).
pub fn aws_default_statistic(metric_name: &str) -> &'static str {
    let lower = metric_name.to_ascii_lowercase();
    let level_contains = [
        "iops",
        "persecond",
        "percent",
        "size",
        "healthy",
        "current",
        "concurrent",
        "inservice",
        "desired",
        "pending",
        "terminating",
        "memory",
        "credit",
    ];
    let level_ends = [
        "bps",
        "throughput",
        "utilization",
        "ratio",
        "rate",
        "latency",
        "time",
        "duration",
        "age",
        "lag",
        "depth",
        "length",
        "usage",
        "used",
        "balance",
        "available",
        "remaining",
        "capacity",
        "space",
        "state",
        "status",
        "health",
        "reservation",
    ];
    let level_starts = ["free", "active", "provisioned"];
    if level_contains.iter().any(|p| lower.contains(p))
        || level_ends.iter().any(|p| lower.ends_with(p))
        || level_starts.iter().any(|p| lower.starts_with(p))
    {
        return "Average";
    }
    let has_digit_xx = lower
        .as_bytes()
        .windows(3)
        .any(|w| w[0].is_ascii_digit() && w[1] == b'x' && w[2] == b'x');
    let sum_ends = [
        "count",
        "error",
        "errors",
        "requests",
        "invocations",
        "throttles",
        "throttled",
        "bytes",
        "packets",
        "ops",
        "operations",
        "calls",
        "failures",
        "hits",
        "misses",
        "drops",
        "dropped",
        "events",
        "records",
        "messages",
        "sent",
        "received",
        "deleted",
        "started",
        "failed",
        "succeeded",
        "timedout",
        "aborted",
        "successes",
        "evictions",
        "published",
        "delivered",
        "exceeded",
        "rules",
        "units",
        "responses",
        "in",
        "out",
        "downloaded",
        "uploaded",
        "destination",
        "blackhole",
        "noroute",
        "allocation",
    ];
    if has_digit_xx || sum_ends.iter().any(|p| lower.ends_with(p)) {
        "Sum"
    } else {
        "Average"
    }
}

/// Picks the CloudWatch unit with the most positive samples (`pickAwsMetricUnit`).
pub fn pick_aws_metric_unit(results: &[MetricResult]) -> String {
    let mut best = String::new();
    let mut most = 0.0_f64;
    for result in results {
        let Some(index_str) = result.id.strip_prefix('u') else {
            continue;
        };
        let Ok(index) = index_str.parse::<usize>() else {
            continue;
        };
        let Some(&unit) = AWS_CLOUDWATCH_UNITS.get(index) else {
            continue;
        };
        let samples: f64 = result
            .values
            .iter()
            .copied()
            .filter(|v| v.is_finite() && *v > 0.0)
            .sum();
        if samples > most {
            most = samples;
            best = unit.to_string();
        }
    }
    best
}

async fn probe_aws_unit(
    cw: &CloudWatch<'_>,
    namespace: &str,
    metric_name: &str,
    dimensions: &[CloudAddedMetricDimension],
    now: DateTime<Utc>,
) -> String {
    if dimensions.is_empty() || cw.budget.is_spent() {
        return String::new();
    }
    let cw_dims: Vec<Dimension> = dimensions
        .iter()
        .map(|d| Dimension {
            name: d.name.clone(),
            value: d.value.clone(),
        })
        .collect();
    let queries: Vec<MetricQuery> = AWS_CLOUDWATCH_UNITS
        .iter()
        .enumerate()
        .map(|(index, &unit)| MetricQuery {
            id: format!("u{index}"),
            namespace: namespace.to_string(),
            metric_name: metric_name.to_string(),
            dimensions: cw_dims.clone(),
            statistic: "SampleCount".to_string(),
            period_seconds: DAY_SECONDS,
            unit: Some(unit.to_string()),
        })
        .collect();
    let start = now - TimeDelta::days(AWS_UNIT_LOOK_BACK_DAYS);
    match cw.get_metric_data(&queries, start, now).await {
        Ok(results) => pick_aws_metric_unit(&results),
        Err(error) => {
            tracing::debug!(
                namespace,
                metric_name,
                error = %error,
                "CloudResourceMetrics: could not probe AWS metric unit"
            );
            String::new()
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn read_aws_published(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    budget: &ReadBudget,
    pull_state: &Map<String, Value>,
    ctx: &CloudResourceMetricsContext,
    attrs: &BTreeMap<String, String>,
    applying: &[CloudAddedMetric],
    now: DateTime<Utc>,
    learned_units: &mut HashMap<String, String>,
) -> Result<ReadPublishedOutcome, DomainError> {
    let account_id = ctx
        .account_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| attrs.get(CLOUD_ACCOUNT_ID_ATTRIBUTE).map(String::as_str))
        .unwrap_or("")
        .trim()
        .to_string();
    let region = ctx
        .region
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| attrs.get(CLOUD_REGION_ATTRIBUTE).map(String::as_str))
        .unwrap_or("")
        .trim()
        .to_string();
    let namespace = attrs
        .get(AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE)
        .map(String::as_str)
        .or_else(|| aws_namespace_of_type(&ctx.resource_type))
        .unwrap_or("")
        .trim()
        .to_string();
    let own_dims = aws_dimensions_of_attributes(attrs);
    if region.is_empty() || namespace.is_empty() || own_dims.is_empty() {
        return Err(DomainError::BadData(MISSING_AWS_PLACE_MESSAGE.to_string()));
    }

    let account_arg = if is_aws_organization(settings) {
        account_id.as_str()
    } else {
        ""
    };
    let aws_call = aws_sign_in(clouds, settings, sts_region(settings), account_arg)
        .await
        .map_err(cloud_error_to_domain)?;
    let cw = CloudWatch {
        clouds,
        keys: aws_call.keys(),
        region: &region,
        budget,
    };
    let cw_filter_dims: Vec<Dimension> = own_dims
        .iter()
        .map(|d| Dimension {
            name: d.name.clone(),
            value: d.value.clone(),
        })
        .collect();
    let listed = cw
        .list_metrics_on(&namespace, None, &cw_filter_dims, false, true)
        .await
        .map_err(read_error_to_domain)?;

    let own_key = own_dims
        .iter()
        .map(|d| format!("{}={}", d.name, d.value))
        .collect::<Vec<_>>()
        .join("|");
    let own_names: HashSet<&str> = own_dims.iter().map(|d| d.name.as_str()).collect();
    let account_state = pull_state
        .get("accounts")
        .and_then(|a| a.get(&account_id))
        .and_then(Value::as_object)
        .unwrap_or(pull_state);
    let state_units = aws_added::read_units(account_state, applying);
    let learned_unit_of = |key: Option<&str>| -> String {
        key.and_then(|k| state_units.get(k))
            .and_then(|u| u.unit.as_deref())
            .filter(|u| !u.is_empty())
            .map(str::to_string)
            .unwrap_or_default()
    };
    let added_unit_of = |key: Option<&str>| -> String {
        key.and_then(|k| applying.iter().find(|m| m.key == k))
            .map(|m| m.unit.clone())
            .filter(|u| !u.is_empty())
            .unwrap_or_default()
    };

    // Collect single-extra-dimension split series per metric name.
    let mut splits_of: HashMap<String, BTreeMap<String, usize>> = HashMap::new();
    for metric in &listed {
        let extra: Vec<&Dimension> = metric
            .dimensions
            .iter()
            .filter(|d| !own_names.contains(d.name.as_str()))
            .collect();
        if extra.len() == 1
            && metric.dimensions.len() == own_dims.len() + 1
            && is_cloud_added_metric_split("aws", &extra[0].name)
            && own_dims.iter().all(|od| {
                metric
                    .dimensions
                    .iter()
                    .any(|cand| cand.name == od.name && cand.value == od.value)
            })
        {
            *splits_of
                .entry(metric.metric_name.clone())
                .or_default()
                .entry(extra[0].name.clone())
                .or_insert(0) += 1;
        }
    }

    let mut by_name: HashMap<String, CloudPublishedMetric> = HashMap::new();
    for metric in &listed {
        let mut sorted_dims: Vec<&Dimension> = metric.dimensions.iter().collect();
        sorted_dims.sort_by(|a, b| a.name.cmp(&b.name));
        let key = sorted_dims
            .iter()
            .map(|d| format!("{}={}", d.name, d.value))
            .collect::<Vec<_>>()
            .join("|");
        let name_lower = metric.metric_name.to_ascii_lowercase();
        if key != own_key || by_name.contains_key(&name_lower) {
            continue;
        }
        let st = status_of(
            applying,
            Some(&namespace),
            &metric.metric_name,
            aws_catalog::key_metric(&namespace, &metric.metric_name).is_some(),
        );
        let unit = [
            learned_unit_of(st.added_key.as_deref()),
            added_unit_of(st.added_key.as_deref()),
            aws_catalog::documented_metric_unit(&namespace, &metric.metric_name),
        ]
        .into_iter()
        .find(|u| !u.is_empty())
        .unwrap_or_default();
        by_name.insert(
            name_lower,
            CloudPublishedMetric {
                name: metric.metric_name.clone(),
                display_name: None,
                description: None,
                unit,
                namespace: Some(namespace.clone()),
                aggregation: aws_default_statistic(&metric.metric_name).to_string(),
                grain: None,
                dimensions: Some(
                    metric
                        .dimensions
                        .iter()
                        .map(|d| CloudAddedMetricDimension {
                            name: d.name.clone(),
                            value: d.value.clone(),
                        })
                        .collect(),
                ),
                splits: None,
                is_split_required: None,
                added_split_by: st.added_split_by,
                status: st.status,
                added_key: st.added_key,
                added_scope: st.added_scope,
                block: None,
            },
        );
    }

    // Metrics published only split (require splitBy when added).
    for split_name in splits_of.keys() {
        let name_lower = split_name.to_ascii_lowercase();
        if by_name.contains_key(&name_lower) {
            continue;
        }
        let split_only_key = status_of(applying, Some(&namespace), split_name, false).added_key;
        let st = status_of(
            applying,
            Some(&namespace),
            split_name,
            aws_catalog::key_metric(&namespace, split_name).is_some(),
        );
        let unit = [
            learned_unit_of(split_only_key.as_deref()),
            added_unit_of(split_only_key.as_deref()),
            aws_catalog::documented_metric_unit(&namespace, split_name),
        ]
        .into_iter()
        .find(|u| !u.is_empty())
        .unwrap_or_default();
        by_name.insert(
            name_lower,
            CloudPublishedMetric {
                name: split_name.clone(),
                display_name: None,
                description: None,
                unit,
                namespace: Some(namespace.clone()),
                aggregation: aws_default_statistic(split_name).to_string(),
                grain: None,
                dimensions: Some(own_dims.clone()),
                splits: None,
                is_split_required: Some(true),
                added_split_by: st.added_split_by,
                status: st.status,
                added_key: st.added_key,
                added_scope: st.added_scope,
                block: None,
            },
        );
    }

    // Attach splits sorted by dimension name.
    for metric in by_name.values_mut() {
        if let Some(splits_map) = splits_of.get(&metric.name) {
            if !splits_map.is_empty() {
                metric.splits = Some(
                    splits_map
                        .iter()
                        .map(|(dim_name, &count)| CloudPublishedMetricSplit {
                            name: dim_name.clone(),
                            display_name: None,
                            values: Some(count),
                            is_learned_from_every_value: None,
                            learned_values_per_resource: None,
                        })
                        .collect(),
                );
            }
        }
    }

    // Probe up to CLOUD_PUBLISHED_METRICS_UNIT_PROBES added metrics that still lack a learned/stored unit.
    let mut metrics: Vec<CloudPublishedMetric> = by_name.into_values().collect();
    let mut probed = 0usize;
    for metric in &mut metrics {
        if probed >= CLOUD_PUBLISHED_METRICS_UNIT_PROBES {
            break;
        }
        let Some(added_key) = metric.added_key.as_deref() else {
            continue;
        };
        if metric.status != "added"
            || !learned_unit_of(Some(added_key)).is_empty()
            || !added_unit_of(Some(added_key)).is_empty()
        {
            continue;
        }
        probed += 1;
        let dims = metric.dimensions.as_deref().unwrap_or(&[]);
        let unit = probe_aws_unit(&cw, &namespace, &metric.name, dims, now).await;
        if !unit.is_empty() {
            metric.unit = unit.clone();
            learned_units.insert(added_key.to_string(), unit);
        }
    }

    Ok(ReadPublishedOutcome {
        metrics,
        azure_metrics_in_call: None,
        azure_has_five_minute_call: false,
    })
}

async fn keep_learned_units(
    pool: &PgPool,
    connection_id: Uuid,
    learned_units: &HashMap<String, String>,
) -> Result<(), DomainError> {
    let failed = |err: sqlx::Error| {
        DomainError::Internal(format!(
            "Failed persisting learned cloud metric units: {err}"
        ))
    };
    let existing_json: Option<Value> = sqlx::query_scalar(
        r#"SELECT "addedMetrics" FROM "CloudConnection" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?
    .flatten();
    let mut added = read_cloud_added_metrics(existing_json.as_ref());
    let mut changed = false;
    for metric in &mut added {
        if metric.unit.is_empty() {
            if let Some(unit) = learned_units.get(&metric.key) {
                metric.unit = unit.clone();
                changed = true;
            }
        }
    }
    if changed {
        let payload = json!({ "metrics": added });
        sqlx::query(
            r#"UPDATE "CloudConnection"
               SET "addedMetrics" = $2, "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection_id)
        .bind(payload)
        .execute(pool)
        .await
        .map_err(failed)?;
    }
    Ok(())
}

// ============================================================================
// GCP Cloud Monitoring — projects/{project}/metricDescriptors
// ============================================================================

struct GcpMetricDescriptor {
    metric_type: String,
    display_name: String,
    description: String,
    unit: String,
    metric_kind: String,
    value_type: String,
    launch_stage: String,
    monitored_resource_types: Vec<String>,
    labels: Vec<(String, String)>,
}

/// Metric type prefixes for a GCP monitored resource type (`getGcpMetricPrefixesOfType`).
pub fn gcp_metric_prefixes_of_type(resource_type: &str) -> Vec<String> {
    let Some(entry) = gcp_catalog::type_key_metrics(resource_type) else {
        return Vec::new();
    };
    let mut prefixes = Vec::new();
    for metric in &entry.metrics {
        if let Some(first) = metric.stored_name.split('/').next() {
            let prefix = format!("{first}/");
            if !prefixes.contains(&prefix) {
                prefixes.push(prefix);
            }
        }
    }
    prefixes
}

/// How a GCP descriptor is aligned & what unit it reads as (`getGcpReadOfDescriptor`).
pub fn gcp_read_of_descriptor(
    metric_kind: &str,
    value_type: &str,
    unit: &str,
) -> Option<(&'static str, String)> {
    let kind = metric_kind.to_ascii_uppercase();
    let vt = value_type.to_ascii_uppercase();
    let effective_unit = if unit.is_empty() { "1" } else { unit };
    if vt == "DISTRIBUTION" {
        return Some(("ALIGN_PERCENTILE_95", effective_unit.to_string()));
    }
    if vt == "BOOL" {
        return (kind == "GAUGE").then(|| ("ALIGN_FRACTION_TRUE", "1".to_string()));
    }
    if vt != "INT64" && vt != "DOUBLE" {
        return None;
    }
    if kind == "DELTA" || kind == "CUMULATIVE" {
        return Some(("ALIGN_RATE", format!("{effective_unit}/s")));
    }
    (kind == "GAUGE").then(|| ("ALIGN_MEAN", effective_unit.to_string()))
}

fn read_gcp_descriptor(raw: &Value) -> Option<GcpMetricDescriptor> {
    let obj = raw.as_object()?;
    let text = |key: &str| {
        obj.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string()
    };
    let metric_type = text("type");
    if metric_type.is_empty() {
        return None;
    }
    let monitored_resource_types: Vec<String> = obj
        .get("monitoredResourceTypes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
        .map(str::to_string)
        .collect();
    let labels: Vec<(String, String)> = obj
        .get("labels")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|v| {
            let l = v.as_object()?;
            let key = l.get("key").and_then(Value::as_str)?.trim();
            if key.is_empty() {
                return None;
            }
            let vt = l
                .get("valueType")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("STRING");
            Some((key.to_string(), vt.to_string()))
        })
        .collect();
    Some(GcpMetricDescriptor {
        metric_type,
        display_name: text("displayName"),
        description: text("description"),
        unit: text("unit"),
        metric_kind: text("metricKind"),
        value_type: text("valueType"),
        launch_stage: text("launchStage"),
        monitored_resource_types,
        labels,
    })
}

async fn read_gcp_published(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    budget: &ReadBudget,
    pull_state: &Map<String, Value>,
    ctx: &CloudResourceMetricsContext,
    attrs: &BTreeMap<String, String>,
    applying: &[CloudAddedMetric],
) -> Result<ReadPublishedOutcome, DomainError> {
    let gcp_project_id = ctx
        .account_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| attrs.get("resource.project_id").map(String::as_str))
        .unwrap_or("")
        .trim()
        .to_string();
    let prefixes = gcp_metric_prefixes_of_type(&ctx.resource_type);
    if gcp_project_id.is_empty() || prefixes.is_empty() {
        return Err(DomainError::BadData(MISSING_GCP_PLACE_MESSAGE.to_string()));
    }

    let gcp_key = read_gcp_key(settings).map_err(cloud_error_to_domain)?;
    let token = gcp_sign_in(clouds, settings, &gcp_key)
        .await
        .map_err(read_error_to_domain)?;
    let monitoring_base = clouds.endpoints.gcp_monitoring();
    let encoded_project = encode_gcp_component(&gcp_project_id);

    let mut descriptors = Vec::new();
    for prefix in &prefixes {
        let mut page_token = String::new();
        for _ in 0..GCP_DESCRIPTOR_MAX_PAGES {
            let filter = format!("metric.type = starts_with(\"{prefix}\")");
            let mut url = format!(
                "{monitoring_base}/projects/{encoded_project}/metricDescriptors?filter={}&pageSize={GCP_DESCRIPTOR_PAGE_SIZE}",
                encode_gcp_component(&filter),
            );
            if !page_token.is_empty() {
                url.push_str("&pageToken=");
                url.push_str(&encode_gcp_component(&page_token));
            }
            let response = gcp_request(
                clouds,
                &token,
                &url,
                None,
                "metric descriptors request",
                GCP_MONITORING_API,
                budget,
            )
            .await
            .map_err(read_error_to_domain)?;

            if let Some(items) = response.get("metricDescriptors").and_then(Value::as_array) {
                for raw in items {
                    if let Some(desc) = read_gcp_descriptor(raw) {
                        if desc
                            .monitored_resource_types
                            .iter()
                            .any(|rt| rt == &ctx.resource_type)
                        {
                            descriptors.push(desc);
                        }
                    }
                }
            }
            let next = response
                .get("nextPageToken")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if next.is_empty() || next == page_token {
                break;
            }
            page_token = next.to_string();
        }
    }

    let key_names: HashSet<String> = gcp_catalog::read_metrics()
        .iter()
        .map(|m| m.metric_type.to_ascii_lowercase())
        .collect();
    let unranked_map: HashMap<String, GcpSplitUnranked> = pull_state
        .get("gcpSplitUnranked")
        .and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| Some((k.clone(), GcpSplitUnranked::read(v)?)))
                .collect()
        })
        .unwrap_or_default();

    let mut by_name: HashMap<String, CloudPublishedMetric> = HashMap::new();
    for desc in descriptors {
        let lower = desc.metric_type.to_ascii_lowercase();
        if by_name.contains_key(&lower) {
            continue;
        }
        let read = gcp_read_of_descriptor(&desc.metric_kind, &desc.value_type, &desc.unit);
        let block = if read.is_none() {
            Some("unreadable".to_string())
        } else if desc.launch_stage.eq_ignore_ascii_case("DEPRECATED") {
            Some("deprecated".to_string())
        } else {
            None
        };
        let splits = read
            .as_ref()
            .filter(|(aligner, _)| GCP_SPLIT_ALIGNERS.contains(aligner))
            .map(|(aligner, _)| {
                desc.labels
                    .iter()
                    .filter(|(key, vt)| {
                        matches!(
                            vt.to_ascii_uppercase().as_str(),
                            "STRING" | "BOOL" | "INT64"
                        ) && is_cloud_added_metric_split("gcp", key)
                    })
                    .map(|(key, _)| {
                        let rk = gcp_rank_key(&gcp_project_id, &desc.metric_type, aligner, key);
                        let unranked = unranked_map.get(&rk);
                        CloudPublishedMetricSplit {
                            name: key.clone(),
                            display_name: None,
                            values: None,
                            is_learned_from_every_value: unranked.map(|_| true),
                            learned_values_per_resource: unranked
                                .and_then(|u| u.values_per_resource),
                        }
                    })
                    .collect::<Vec<_>>()
            })
            .filter(|s| !s.is_empty());

        let (aggregation, unit) = match read {
            Some((aligner, u)) => (aligner.to_string(), u),
            None => (String::new(), desc.unit.clone()),
        };
        let st = status_of(
            applying,
            None,
            &desc.metric_type,
            key_names.contains(&lower),
        );
        by_name.insert(
            lower,
            CloudPublishedMetric {
                name: desc.metric_type,
                display_name: (!desc.display_name.is_empty()).then_some(desc.display_name),
                description: (!desc.description.is_empty()).then_some(desc.description),
                unit,
                namespace: None,
                aggregation,
                grain: None,
                dimensions: None,
                splits,
                is_split_required: None,
                added_split_by: st.added_split_by,
                status: st.status,
                added_key: st.added_key,
                added_scope: st.added_scope,
                block,
            },
        );
    }

    Ok(ReadPublishedOutcome {
        metrics: by_name.into_values().collect(),
        azure_metrics_in_call: None,
        azure_has_five_minute_call: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_savings::aws::AwsKeys;
    use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
    use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
    use axum::extract::Path;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::any;
    use axum::Router;
    use base64::Engine as _;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    fn stub_metric(name: &str, status: &str, block: Option<&str>) -> CloudPublishedMetric {
        CloudPublishedMetric {
            name: name.to_string(),
            display_name: None,
            description: None,
            unit: String::new(),
            namespace: None,
            aggregation: "Average".to_string(),
            grain: None,
            dimensions: None,
            splits: None,
            is_split_required: None,
            added_split_by: None,
            status: status.to_string(),
            added_key: None,
            added_scope: None,
            block: block.map(str::to_string),
        }
    }

    #[test]
    fn sort_orders_added_then_available_then_blocked_then_key() {
        let sorted = sort_cloud_published_metrics(vec![
            stub_metric("CPUUtilization", "key", None),
            stub_metric("BlockedMetric", "available", Some("coarse-grain")),
            stub_metric("ZebraAvailable", "available", None),
            stub_metric("AlphaAvailable", "available", None),
            stub_metric("MyAdded", "added", None),
        ]);
        let names: Vec<&str> = sorted.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "MyAdded",
                "AlphaAvailable",
                "ZebraAvailable",
                "BlockedMetric",
                "CPUUtilization"
            ]
        );
    }

    #[test]
    fn aws_default_statistic_and_unit_picker_match_node() {
        assert_eq!(aws_default_statistic("CPUUtilization"), "Average");
        assert_eq!(aws_default_statistic("HealthyHostCount"), "Average");
        assert_eq!(aws_default_statistic("BucketSizeBytes"), "Average");
        assert_eq!(aws_default_statistic("RequestCount"), "Sum");
        assert_eq!(aws_default_statistic("5XXError"), "Sum");
        assert_eq!(aws_default_statistic("NetworkIn"), "Sum");
        assert_eq!(aws_default_statistic("Invocations"), "Sum");

        let picked = pick_aws_metric_unit(&[
            MetricResult {
                id: "u3".to_string(), // Bytes
                timestamps: vec![1, 2],
                values: vec![10.0, 20.0],
            },
            MetricResult {
                id: "u12".to_string(), // Percent
                timestamps: vec![1],
                values: vec![5.0],
            },
        ]);
        assert_eq!(picked, "Bytes");
    }

    #[test]
    fn gcp_descriptor_alignment_and_prefixes_match_node() {
        assert_eq!(
            gcp_read_of_descriptor("GAUGE", "DOUBLE", "1"),
            Some(("ALIGN_MEAN", "1".to_string()))
        );
        assert_eq!(
            gcp_read_of_descriptor("DELTA", "INT64", "By"),
            Some(("ALIGN_RATE", "By/s".to_string()))
        );
        assert_eq!(
            gcp_read_of_descriptor("DELTA", "DISTRIBUTION", "ms"),
            Some(("ALIGN_PERCENTILE_95", "ms".to_string()))
        );
        assert_eq!(
            gcp_read_of_descriptor("GAUGE", "BOOL", ""),
            Some(("ALIGN_FRACTION_TRUE", "1".to_string()))
        );
        assert_eq!(gcp_read_of_descriptor("DELTA", "STRING", ""), None);
        assert_eq!(
            gcp_metric_prefixes_of_type("cloudsql_database"),
            vec!["cloudsql.googleapis.com/".to_string()]
        );
        assert!(gcp_metric_prefixes_of_type("not_a_type").is_empty());
    }

    #[tokio::test]
    async fn read_aws_and_gcp_published_metrics_cover_splits_unit_probe_and_descriptors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
        let der: Pkcs8V1Der<'_> = key.as_der()?;
        let b64 = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
        let pem = format!("-----BEGIN PRIVATE KEY-----\n{b64}\n-----END PRIVATE KEY-----\n");
        let sa = json!({
            "type": "service_account",
            "project_id": "shop-prod",
            "private_key_id": "kid-pub-1",
            "private_key": pem,
            "client_email": "reader@shop-prod.iam.gserviceaccount.com",
            "token_uri": "https://oauth2.googleapis.com/token"
        })
        .to_string();

        let app = Router::new().route(
            "/{*rest}",
            any(|Path(rest): Path<String>, headers: HeaderMap| async move {
                let target = headers
                    .get("x-amz-target")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if rest.contains("token") {
                    return (
                        StatusCode::OK,
                        json!({"access_token": "gcp-pub-tok", "expires_in": 3600}).to_string(),
                    );
                }
                if target.ends_with(".ListMetrics") {
                    return (
                        StatusCode::OK,
                        json!({
                            "Metrics": [
                                {
                                    "Namespace": "AWS/EC2",
                                    "MetricName": "CustomProbeMetric",
                                    "Dimensions": [{ "Name": "InstanceId", "Value": "i-123" }]
                                },
                                {
                                    "Namespace": "AWS/EC2",
                                    "MetricName": "SplitOnlyMetric",
                                    "Dimensions": [
                                        { "Name": "InstanceId", "Value": "i-123" },
                                        { "Name": "Queue", "Value": "high" }
                                    ]
                                }
                            ]
                        })
                        .to_string(),
                    );
                }
                if target.ends_with(".GetMetricData") {
                    return (
                        StatusCode::OK,
                        json!({
                            "MetricDataResults": [{
                                "Id": "u3",
                                "Timestamps": [1_700_000_000],
                                "Values": [42.0]
                            }]
                        })
                        .to_string(),
                    );
                }
                if rest.contains("metricDescriptors") {
                    return (
                        StatusCode::OK,
                        json!({
                            "metricDescriptors": [
                                {
                                    "type": "cloudsql.googleapis.com/database/cpu/utilization",
                                    "displayName": "CPU Utilization",
                                    "description": "Fractional CPU",
                                    "unit": "1",
                                    "metricKind": "GAUGE",
                                    "valueType": "DOUBLE",
                                    "launchStage": "GA",
                                    "monitoredResourceTypes": ["cloudsql_database"],
                                    "labels": [{ "key": "database", "valueType": "STRING" }]
                                },
                                {
                                    "type": "cloudsql.googleapis.com/database/old_metric",
                                    "metricKind": "GAUGE",
                                    "valueType": "DOUBLE",
                                    "launchStage": "DEPRECATED",
                                    "monitoredResourceTypes": ["cloudsql_database"],
                                    "labels": []
                                },
                                {
                                    "type": "cloudsql.googleapis.com/database/unreadable_str",
                                    "metricKind": "DELTA",
                                    "valueType": "STRING",
                                    "launchStage": "GA",
                                    "monitoredResourceTypes": ["cloudsql_database"],
                                    "labels": []
                                }
                            ]
                        })
                        .to_string(),
                    );
                }
                (StatusCode::OK, "{}".to_string())
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let clouds = Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "AKIAEXAMPLE".into(),
                secret_access_key: "SECRETEXAMPLE".into(),
                session_token: None,
            },
        )?;
        let budget = ReadBudget::new(100, std::time::Duration::from_secs(10));
        let now = Utc::now();

        // AWS published metrics (missing place error + success with split-only & unit probe)
        let aws_settings = ConnectionSettings {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            provider: "aws".into(),
            config: Map::from_iter([
                ("region".into(), json!("us-east-1")),
                ("accountId".into(), json!("123456789012")),
                ("authMethod".into(), json!("aws-access-key")),
            ]),
            secrets: Map::from_iter([
                ("accessKeyId".into(), json!("AKIAEXAMPLE")),
                ("secretAccessKey".into(), json!("SECRETEXAMPLE")),
            ]),
        };
        let aws_ctx = CloudResourceMetricsContext {
            resource_id: "r-1".into(),
            project_id: "p-1".into(),
            name: "vm-1".into(),
            provider: "aws".into(),
            resource_type: "AWS::EC2::Instance".into(),
            account_id: Some("123456789012".into()),
            region: Some("us-east-1".into()),
            provider_resource_id: Some("i-123".into()),
            telemetry_attributes: None,
            connection_id: Some("c-1".into()),
            read_interval_in_minutes: 5,
            added_metrics: Vec::new(),
            sibling_resources: Vec::new(),
        };
        let mut learned = HashMap::new();
        assert!(read_aws_published(
            &clouds,
            &aws_settings,
            &budget,
            &Map::new(),
            &aws_ctx,
            &BTreeMap::new(),
            &[],
            now,
            &mut learned
        )
        .await
        .is_err());

        let attrs = BTreeMap::from([
            (
                AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE.to_string(),
                "AWS/EC2".into(),
            ),
            (
                format!("{AWS_CLOUDWATCH_DIMENSION_PREFIX}InstanceId"),
                "i-123".into(),
            ),
        ]);
        let added = vec![CloudAddedMetric {
            key: "k-probe".into(),
            provider: "aws".into(),
            scope: "resource".into(),
            resource_type: "AWS::EC2::Instance".into(),
            cloud_resource_id: Some("r-1".into()),
            azure_resource_id: None,
            account_id: Some("123456789012".into()),
            region: Some("us-east-1".into()),
            dimensions: Some(vec![CloudAddedMetricDimension {
                name: "InstanceId".into(),
                value: "i-123".into(),
            }]),
            resource_labels: None,
            namespace: Some("AWS/EC2".into()),
            name: "CustomProbeMetric".into(),
            aggregation: "Average".into(),
            grain: None,
            unit: String::new(),
            split_by: None,
            resource_label_keys: None,
            added_at: "2026-12-01T00:00:00Z".into(),
            added_by_user_id: None,
        }];
        let aws_out = read_aws_published(
            &clouds,
            &aws_settings,
            &budget,
            &Map::new(),
            &aws_ctx,
            &attrs,
            &added,
            now,
            &mut learned,
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert!(aws_out
            .metrics
            .iter()
            .any(|m| m.name == "CustomProbeMetric" && m.unit == "Bytes"));
        assert!(aws_out
            .metrics
            .iter()
            .any(|m| m.name == "SplitOnlyMetric" && m.is_split_required == Some(true)));
        assert_eq!(learned.get("k-probe").map(String::as_str), Some("Bytes"));

        // GCP published metrics (missing place error + descriptors with deprecated/unreadable/splits)
        let gcp_settings = ConnectionSettings {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            provider: "gcp".into(),
            config: Map::from_iter([("projectId".into(), json!("shop-prod"))]),
            secrets: Map::from_iter([("serviceAccountJson".into(), json!(sa))]),
        };
        let bad_gcp_ctx = CloudResourceMetricsContext {
            resource_type: "unknown_gcp_type".into(),
            ..aws_ctx.clone()
        };
        assert!(read_gcp_published(
            &clouds,
            &gcp_settings,
            &budget,
            &Map::new(),
            &bad_gcp_ctx,
            &BTreeMap::new(),
            &[]
        )
        .await
        .is_err());

        let gcp_ctx = CloudResourceMetricsContext {
            provider: "gcp".into(),
            resource_type: "cloudsql_database".into(),
            account_id: Some("shop-prod".into()),
            ..aws_ctx
        };
        let gcp_out = read_gcp_published(
            &clouds,
            &gcp_settings,
            &budget,
            &Map::new(),
            &gcp_ctx,
            &BTreeMap::new(),
            &[],
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(gcp_out.metrics.len(), 3);
        assert!(gcp_out
            .metrics
            .iter()
            .any(|m| m.block.as_deref() == Some("deprecated")));
        assert!(gcp_out
            .metrics
            .iter()
            .any(|m| m.block.as_deref() == Some("unreadable")));
        Ok(())
    }

    #[tokio::test]
    async fn published_metrics_coverage_push_settings_errors_and_db_loading(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. validate_azure_app_settings, read_error_to_domain, read_string_attributes
        let mut s_az = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "azure".into(),
            config: Map::from_iter([("cloud".into(), json!("china"))]),
            secrets: Map::new(),
        };
        assert!(validate_azure_app_settings(&s_az).is_err());
        s_az.config.insert("cloud".into(), json!("usgov"));
        s_az.config.insert("clientId".into(), json!("not-guid"));
        assert!(validate_azure_app_settings(&s_az).is_err());
        s_az.config.insert(
            "clientId".into(),
            json!("11111111-1111-1111-1111-111111111111"),
        );
        assert!(validate_azure_app_settings(&s_az)?);
        s_az.config.remove("cloud");
        assert!(!validate_azure_app_settings(&s_az)?);

        assert!(matches!(
            read_error_to_domain(ReadError::BudgetSpent),
            DomainError::BadData(_)
        ));
        assert!(matches!(
            read_error_to_domain(ReadError::Cloud(CloudError::settings("bad"))),
            DomainError::BadData(_)
        ));
        let attrs = read_string_attributes(Some(&json!({"": "skip", "a": "  ", "k": "v", "n": 5})));
        assert_eq!(attrs.get("k").map(String::as_str), Some("v"));
        assert_eq!(attrs.len(), 1);

        // 2. load_connection_for_resource with real PG (missing conn, wrong provider, disabled, enabled)
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let cid_dis = Uuid::new_v4();
        let cid_ok = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, 'PubMet', $2, 1, NOW(), NOW())"#,
        )
        .bind(pid)
        .bind(format!("pub-met-{pid}"))
        .execute(&pool)
        .await?;
        for (cid, prov, en) in [(cid_dis, "aws", false), (cid_ok, "aws", true)] {
            sqlx::query(
                r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "config", "secrets", "isEnabled", "version", "createdAt", "updatedAt")
                   VALUES ($1, $2, 'c', $3, '{}'::jsonb, '{}', $4, 1, NOW(), NOW())"#,
            )
            .bind(cid)
            .bind(pid)
            .bind(prov)
            .bind(en)
            .execute(&pool)
            .await?;
        }
        let mk_ctx = |conn: Option<String>, prov: &str| CloudResourceMetricsContext {
            resource_id: Uuid::new_v4().to_string(),
            project_id: pid.to_string(),
            name: "vm-1".to_string(),
            provider: prov.to_string(),
            resource_type: "AWS::EC2::Instance".to_string(),
            provider_resource_id: Some("i-1".to_string()),
            account_id: Some("123456789012".to_string()),
            region: Some("us-east-1".to_string()),
            telemetry_attributes: None,
            connection_id: conn,
            read_interval_in_minutes: 5,
            added_metrics: Vec::new(),
            sibling_resources: Vec::new(),
        };
        assert!(
            load_connection_for_resource(&pool, &pid.to_string(), &mk_ctx(None, "aws"))
                .await
                .is_err()
        );
        assert!(load_connection_for_resource(
            &pool,
            "bad-uuid",
            &mk_ctx(Some(cid_ok.to_string()), "aws")
        )
        .await
        .is_err());
        assert!(load_connection_for_resource(
            &pool,
            &pid.to_string(),
            &mk_ctx(Some(Uuid::new_v4().to_string()), "aws")
        )
        .await
        .is_err());
        assert!(load_connection_for_resource(
            &pool,
            &pid.to_string(),
            &mk_ctx(Some(cid_ok.to_string()), "gcp")
        )
        .await
        .is_err());
        assert!(load_connection_for_resource(
            &pool,
            &pid.to_string(),
            &mk_ctx(Some(cid_dis.to_string()), "aws")
        )
        .await
        .is_err());
        let loaded = load_connection_for_resource(
            &pool,
            &pid.to_string(),
            &mk_ctx(Some(cid_ok.to_string()), "aws"),
        )
        .await?;
        assert_eq!(loaded.id, cid_ok);
        Ok(())
    }
}
