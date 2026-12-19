//! Why a cloud resource did not report some of its key metrics (#9569, #10026, #10291, #15682;
//! Node's `Types/Cloud/CloudUnreportedKeyMetrics.ts`, `Types/CloudConnection/CloudStreamStack.ts`,
//! and `CloudResourceMetrics.explainUnreported`).
//!
//! For each key metric of the resource's provider and type that the page found no data for in its
//! range, this answers:
//!
//! - when the resource last reported it within [`CLOUD_UNREPORTED_LOOK_BACK_DAYS`] (30 days) in
//!   ClickHouse ([`find_last_reported`]);
//! - whether it never did (when the look-back holds the resource's whole life since `createdAt`);
//! - the likely reasons, most likely first ([`explain_cloud_unreported_key_metric`]): connection
//!   state (missing, off, permission/auth refusal, failed read, warning about the metric), Azure
//!   per-resource metric status (`NotServed`, `CloudBusy`, `ReadFailed`), Azure metric definitions
//!   (`NotPublished`, `NotPublishedByType`), agent requirement (`NeedsAgent`), catalog condition
//!   (`Condition`), active stream coverage (`Streamed`), and reporting cadence (`Cadence`).

use super::aws_catalog::{
    self, AwsKeyMetric, AwsNamespaceKeyMetrics, AWS_STREAM_TEMPLATE_UNVERSIONED,
    DAILY_PERIOD_SECONDS, HOURLY_PERIOD_SECONDS,
};
use super::azure_catalog::{
    self, AzureKeyMetric, AZURE_FIVE_MINUTE_GRAIN, AZURE_FIVE_MINUTE_READ_MINUTES,
    AZURE_HOURLY_GRAIN, AZURE_SIX_HOURLY_GRAIN,
};
use super::azure_metric_memory::{MetricNotRead, MetricStatus, ResourceFailed};
use super::azure_metric_reads::NotReadKind;
use super::gcp_catalog;
use super::streamed::{streamed_metric_key, streamed_metric_keys, CLOUD_STREAM_ACTIVE_WINDOW_MS};
use crate::cloud_streams::diagnostic_records::is_azure_streamed_key_metric;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ClickHouseError, ParamOptions,
    QuerySettings, Statement, TimeoutOverflowMode,
};
use ou_model_hooks::js;
use ou_security::log_parsers::js::js_date_parse;
use ou_telemetry::discovery::cloud_catalog::CLOUDWATCH_RULES;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// How far back "since when" is looked for (`CLOUD_UNREPORTED_LOOK_BACK_DAYS`).
pub const CLOUD_UNREPORTED_LOOK_BACK_DAYS: i64 = 30;

/// Maximum number of keys accepted per request (`data.keys.slice(0, 200)`).
const MAX_EXPLAIN_KEYS: usize = 200;

/// ClickHouse table holding stored metrics (`AnalyticsTableName.Metric`).
const METRIC_TABLE: &str = "MetricItemV3";

/// Max execution time for a last-reported query (`LAST_REPORTED_SETTINGS`).
const LAST_REPORTED_TIME_LIMIT_SECONDS: u32 = 20;

/// Stored attribute key for an Azure resource's ARM ID (`AZURE_MONITOR_RESOURCE_ID_ATTRIBUTE`).
const AZURE_MONITOR_RESOURCE_ID_ATTRIBUTE: &str = "azuremonitor.resource_id";

/// Stored attribute key for an AWS resource's CloudWatch namespace
/// (`AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE`).
const AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE: &str = "Namespace";

/// Longest name kept in a stream summary (`CLOUD_STREAM_MAX_NAME_LENGTH`).
const CLOUD_STREAM_MAX_NAME_LENGTH: usize = 512;

/// Maximum metric sources read from a stream summary (`CLOUD_STREAM_MAX_SOURCES`).
const CLOUD_STREAM_MAX_SOURCES: usize = 200;

/// Maximum namespaces read per stream source (`CLOUD_STREAM_MAX_NAMESPACES_PER_SOURCE`).
const CLOUD_STREAM_MAX_NAMESPACES_PER_SOURCE: usize = 150;

/// Maximum trusted stream template version (`CLOUD_STREAM_MAX_TEMPLATE_VERSION`).
const CLOUD_STREAM_MAX_TEMPLATE_VERSION: i64 = 1000;

/// Aggregations an Azure key metric may be stored under (`AZURE_AGGREGATIONS`).
const AZURE_AGGREGATIONS: [&str; 5] = ["average", "total", "maximum", "minimum", "count"];

/// Allowed `failureKind` values on a read summary (`CloudConnectionFailureKind`).
const FAILURE_KINDS: [&str; 6] = [
    "authentication",
    "permission",
    "rate-limited",
    "unavailable",
    "settings",
    "other",
];

/// The section order a resource's key metrics are listed in (`CLOUD_KEY_METRIC_GROUP_ORDER`).
const GROUP_ORDER: [&str; 12] = [
    "availability",
    "traffic",
    "errors",
    "latency",
    "compute",
    "memory",
    "storage",
    "network",
    "connections",
    "cache",
    "backlog",
    "replication",
];

/// A section's place in [`GROUP_ORDER`] (`getCloudKeyMetricGroupOrder`).
pub fn group_order(group: &str) -> usize {
    GROUP_ORDER
        .iter()
        .position(|known| *known == group)
        .unwrap_or(GROUP_ORDER.len())
}

/// How often a key metric's points arrive when slower than every read (`CloudKeyMetricCadence`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CloudKeyMetricCadence {
    FiveMinutes,
    Hourly,
    SixHourly,
    FewTimesADay,
    Daily,
}

/// A key metric a resource of a provider and type reports (`CloudResourceKeyMetric`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudResourceKeyMetric {
    /// Lower-case identifier telling it apart from the resource's other key metrics.
    pub key: String,
    /// The cloud's own name for it.
    pub name: String,
    /// AWS: the CloudWatch namespace it is published in.
    pub namespace: Option<String>,
    /// Section group (`CloudKeyMetricGroup`).
    pub group: String,
    /// Its place among its type's (or namespace's) key metrics.
    pub rank: usize,
    /// Condition under which resources of the type report it (`CloudKeyMetricCondition`).
    pub only_when: Option<String>,
    /// Seconds between two points when slower than every read.
    pub interval_seconds: Option<i64>,
    /// How often it is read, when not every read.
    pub read_every_seconds: Option<i64>,
    /// Cadence word, set with `interval_seconds`.
    pub cadence: Option<CloudKeyMetricCadence>,
    /// Who reports it when the cloud does not itself (e.g. `"ops-agent"`).
    pub reported_by: Option<String>,
    /// Lower-case names it may be stored under in ClickHouse.
    pub stored_names: Vec<String>,
}

fn aws_key_of(namespace: &str, metric_name: &str) -> String {
    format!(
        "{}|{}",
        js::trim(namespace).to_lowercase(),
        js::trim(metric_name).to_lowercase()
    )
}

fn aws_namespaces_of_type(resource_type: &str) -> Vec<&'static AwsNamespaceKeyMetrics> {
    let wanted = js::trim(resource_type).to_lowercase();
    let mut namespaces: Vec<&'static AwsNamespaceKeyMetrics> = Vec::new();
    for rule in &CLOUDWATCH_RULES {
        if rule.resource_type.to_lowercase() != wanted {
            continue;
        }
        if let Some(entry) = aws_catalog::namespace_key_metrics(rule.namespace) {
            if !namespaces
                .iter()
                .any(|known| known.namespace == entry.namespace)
            {
                namespaces.push(entry);
            }
        }
    }
    namespaces
}

fn is_aws_metric_of_type(metric: &AwsKeyMetric, resource_type: &str) -> bool {
    let wanted = js::trim(resource_type).to_lowercase();
    if wanted.is_empty() {
        return true;
    }
    match &metric.only_types {
        None => true,
        Some(only_types) => only_types.iter().any(|only| only.to_lowercase() == wanted),
    }
}

fn aws_key_metric_cadence(metric: &AwsKeyMetric) -> Option<CloudKeyMetricCadence> {
    if metric.period_seconds >= DAILY_PERIOD_SECONDS {
        Some(CloudKeyMetricCadence::Daily)
    } else if metric.period_seconds >= HOURLY_PERIOD_SECONDS {
        Some(CloudKeyMetricCadence::FewTimesADay)
    } else {
        None
    }
}

fn get_aws_key_metrics_of_resource(
    resource_type: &str,
    namespace: &str,
) -> Vec<CloudResourceKeyMetric> {
    let own = (!namespace.is_empty())
        .then(|| aws_catalog::namespace_key_metrics(namespace))
        .flatten();
    let namespaces: Vec<&'static AwsNamespaceKeyMetrics> = match own {
        Some(entry) => vec![entry],
        None => aws_namespaces_of_type(resource_type),
    };
    let mut metrics = Vec::new();
    for entry in namespaces {
        for (rank, metric) in entry.metrics.iter().enumerate() {
            if !is_aws_metric_of_type(metric, resource_type) {
                continue;
            }
            let cadence = aws_key_metric_cadence(metric);
            metrics.push(CloudResourceKeyMetric {
                key: aws_key_of(&entry.namespace, &metric.metric_name),
                name: metric.metric_name.clone(),
                namespace: Some(entry.namespace.clone()),
                group: metric.group.clone(),
                rank,
                only_when: metric.only_when.clone(),
                interval_seconds: cadence.map(|_| metric.period_seconds),
                read_every_seconds: None,
                cadence,
                reported_by: None,
                stored_names: vec![aws_catalog::stored_metric_name(
                    &entry.namespace,
                    &metric.metric_name,
                )
                .to_lowercase()],
            });
        }
    }
    metrics
}

fn azure_cadence_timing(metric: &AzureKeyMetric) -> Option<(i64, i64, CloudKeyMetricCadence)> {
    match metric.grain.as_deref() {
        Some(AZURE_FIVE_MINUTE_GRAIN) => Some((
            300,
            AZURE_FIVE_MINUTE_READ_MINUTES * 60,
            CloudKeyMetricCadence::FiveMinutes,
        )),
        Some(AZURE_HOURLY_GRAIN) => Some((3600, 3600, CloudKeyMetricCadence::Hourly)),
        Some(AZURE_SIX_HOURLY_GRAIN) => Some((21600, 21600, CloudKeyMetricCadence::SixHourly)),
        _ => None,
    }
}

fn get_azure_key_metrics_of_resource(resource_type: &str) -> Vec<CloudResourceKeyMetric> {
    let Some(entry) = azure_catalog::key_metrics(resource_type) else {
        return Vec::new();
    };
    entry
        .metrics
        .iter()
        .enumerate()
        .map(|(rank, metric)| {
            let timing = azure_cadence_timing(metric);
            CloudResourceKeyMetric {
                key: metric.name.to_lowercase(),
                name: metric.name.clone(),
                namespace: None,
                group: metric.group.clone(),
                rank,
                only_when: metric.only_when.clone(),
                interval_seconds: timing.map(|(interval, _, _)| interval),
                read_every_seconds: timing.map(|(_, read_every, _)| read_every),
                cadence: timing.map(|(_, _, cadence)| cadence),
                reported_by: None,
                stored_names: AZURE_AGGREGATIONS
                    .iter()
                    .map(|agg| azure_catalog::stored_metric_name(&metric.name, agg))
                    .collect(),
            }
        })
        .collect()
}

fn get_gcp_key_metrics_of_resource(resource_type: &str) -> Vec<CloudResourceKeyMetric> {
    let Some(entry) = gcp_catalog::type_key_metrics(resource_type) else {
        return Vec::new();
    };
    entry
        .metrics
        .iter()
        .enumerate()
        .map(|(rank, metric)| {
            let stored = metric.stored_name.clone();
            let lower = stored.to_lowercase();
            CloudResourceKeyMetric {
                key: lower.clone(),
                name: stored,
                namespace: None,
                group: metric.group.clone(),
                rank,
                only_when: metric.only_when.clone(),
                interval_seconds: None,
                read_every_seconds: None,
                cadence: None,
                reported_by: metric.reported_by.clone(),
                stored_names: vec![lower],
            }
        })
        .collect()
}

/// The key metrics a resource of `provider` and `resource_type` reports, sorted by section order
/// and then by place in the type (`getCloudKeyMetricsOfResource`).
pub fn get_cloud_key_metrics_of_resource(
    provider: &str,
    resource_type: &str,
    namespace: Option<&str>,
) -> Vec<CloudResourceKeyMetric> {
    let rtype = js::trim(resource_type);
    let mut metrics = match js::trim(provider).to_lowercase().as_str() {
        "aws" => get_aws_key_metrics_of_resource(rtype, js::trim(namespace.unwrap_or(""))),
        "azure" => get_azure_key_metrics_of_resource(rtype),
        "gcp" => get_gcp_key_metrics_of_resource(rtype),
        _ => Vec::new(),
    };
    metrics.sort_by(|a, b| {
        group_order(&a.group)
            .cmp(&group_order(&b.group))
            .then_with(|| a.rank.cmp(&b.rank))
    });
    metrics
}

/// Why a key metric was likely not reported (`CloudUnreportedReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CloudUnreportedReason {
    NoConnection,
    ConnectionOff,
    NoPermission,
    ReadFailed,
    NotPublished,
    NeedsAgent,
    Condition,
    NotPublishedByType,
    Streamed,
    Cadence,
    NotServed,
    CloudBusy,
}

/// Where a reason's fix lives (`CloudUnreportedFix`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CloudUnreportedFix {
    CloudConnect,
    OpsAgent,
}

/// One likely reason a key metric did not report (`CloudUnreportedReasonEntry`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudUnreportedReasonEntry {
    pub reason: CloudUnreportedReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval_seconds: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_every_seconds: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cadence: Option<CloudKeyMetricCadence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<CloudUnreportedFix>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
}

impl CloudUnreportedReasonEntry {
    fn simple(reason: CloudUnreportedReason) -> Self {
        Self {
            reason,
            condition: None,
            interval_seconds: None,
            read_every_seconds: None,
            cadence: None,
            fix: None,
            error: None,
            since: None,
            until: None,
        }
    }

    fn with_fix(reason: CloudUnreportedReason, fix: CloudUnreportedFix) -> Self {
        Self {
            fix: Some(fix),
            ..Self::simple(reason)
        }
    }
}

/// What the server knows of the resource's connection for explaining unreported key metrics
/// (`CloudUnreportedConnectionState`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudUnreportedConnectionState {
    pub is_enabled: bool,
    pub last_read_status: Option<String>,
    pub last_read_failure_kind: Option<String>,
    pub last_read_warnings: Vec<String>,
}

/// Whether one of the last read's warnings is about `metric` (`isCloudReadWarningAbout`).
pub fn is_cloud_read_warning_about(
    warning: &str,
    metric: &CloudResourceKeyMetric,
    resource_type: Option<&str>,
) -> bool {
    let text = warning.to_lowercase();
    let name = metric.name.to_lowercase();
    let namespace = metric.namespace.as_deref().unwrap_or("").to_lowercase();
    let rtype = resource_type.unwrap_or("").to_lowercase();
    (!name.is_empty() && text.contains(&format!("could not read {name} of ")))
        || (!namespace.is_empty() && text.contains(&format!("could not list {namespace} in ")))
        || (!rtype.is_empty()
            && text.contains(&format!("could not read which metrics {rtype} publishes")))
}

/// Inputs to [`explain_cloud_unreported_key_metric`].
#[derive(Debug, Clone, Copy)]
pub struct ExplainUnreportedInput<'a> {
    pub metric: &'a CloudResourceKeyMetric,
    pub resource_type: Option<&'a str>,
    pub connection: Option<&'a CloudUnreportedConnectionState>,
    pub is_published: Option<bool>,
    pub is_published_by_type: Option<bool>,
    pub is_left_to_stream: bool,
    pub resource_failure: Option<&'a ResourceFailed>,
    pub not_read: Option<&'a MetricNotRead>,
}

/// Why the resource likely did not report `metric`, most likely first
/// (`explainCloudUnreportedKeyMetric`).
pub fn explain_cloud_unreported_key_metric(
    input: ExplainUnreportedInput<'_>,
) -> Vec<CloudUnreportedReasonEntry> {
    let mut reasons = Vec::new();
    let metric = input.metric;

    match input.connection {
        None => {
            reasons.push(CloudUnreportedReasonEntry::with_fix(
                CloudUnreportedReason::NoConnection,
                CloudUnreportedFix::CloudConnect,
            ));
        }
        Some(connection) if !connection.is_enabled => {
            reasons.push(CloudUnreportedReasonEntry::with_fix(
                CloudUnreportedReason::ConnectionOff,
                CloudUnreportedFix::CloudConnect,
            ));
        }
        Some(connection) => {
            let status = connection.last_read_status.as_deref();
            let failure_kind = connection.last_read_failure_kind.as_deref();
            if status == Some("failed")
                && matches!(failure_kind, Some("permission" | "authentication"))
            {
                reasons.push(CloudUnreportedReasonEntry::with_fix(
                    CloudUnreportedReason::NoPermission,
                    CloudUnreportedFix::CloudConnect,
                ));
            } else if status != Some("failed") && input.resource_failure.is_some() {
                if let Some(failed) = input.resource_failure {
                    let mut entry = CloudUnreportedReasonEntry::with_fix(
                        CloudUnreportedReason::ReadFailed,
                        CloudUnreportedFix::CloudConnect,
                    );
                    if !failed.error.is_empty() {
                        entry.error = Some(failed.error.clone());
                    }
                    entry.since = Some(failed.since.clone());
                    reasons.push(entry);
                }
            } else if status != Some("failed")
                && input
                    .not_read
                    .is_some_and(|nr| nr.kind == NotReadKind::Unsupported)
            {
                if let Some(nr) = input.not_read {
                    let mut entry =
                        CloudUnreportedReasonEntry::simple(CloudUnreportedReason::NotServed);
                    if !nr.error.is_empty() {
                        entry.error = Some(nr.error.clone());
                    }
                    entry.since = Some(nr.since.clone());
                    entry.until = nr.until.clone();
                    reasons.push(entry);
                }
            } else if status != Some("failed")
                && input
                    .not_read
                    .is_some_and(|nr| nr.kind == NotReadKind::Throttled)
            {
                if let Some(nr) = input.not_read {
                    let mut entry =
                        CloudUnreportedReasonEntry::simple(CloudUnreportedReason::CloudBusy);
                    if !nr.error.is_empty() {
                        entry.error = Some(nr.error.clone());
                    }
                    entry.since = Some(nr.since.clone());
                    reasons.push(entry);
                }
            } else if status != Some("failed")
                && input
                    .not_read
                    .is_some_and(|nr| nr.kind == NotReadKind::Failed)
            {
                if let Some(nr) = input.not_read {
                    let mut entry = CloudUnreportedReasonEntry::with_fix(
                        CloudUnreportedReason::ReadFailed,
                        CloudUnreportedFix::CloudConnect,
                    );
                    if !nr.error.is_empty() {
                        entry.error = Some(nr.error.clone());
                    }
                    entry.since = Some(nr.since.clone());
                    reasons.push(entry);
                }
            } else if status == Some("failed")
                || connection.last_read_warnings.iter().any(|warning| {
                    is_cloud_read_warning_about(warning, metric, input.resource_type)
                })
            {
                reasons.push(CloudUnreportedReasonEntry::with_fix(
                    CloudUnreportedReason::ReadFailed,
                    CloudUnreportedFix::CloudConnect,
                ));
            }
        }
    }

    if input.is_published == Some(false) {
        reasons.push(CloudUnreportedReasonEntry::simple(
            CloudUnreportedReason::NotPublished,
        ));
    }

    if metric.reported_by.is_some() {
        reasons.push(CloudUnreportedReasonEntry::with_fix(
            CloudUnreportedReason::NeedsAgent,
            CloudUnreportedFix::OpsAgent,
        ));
    }

    if let Some(condition) = &metric.only_when {
        let mut entry = CloudUnreportedReasonEntry::simple(CloudUnreportedReason::Condition);
        entry.condition = Some(condition.clone());
        reasons.push(entry);
    }

    if input.is_published != Some(false) && input.is_published_by_type == Some(false) {
        reasons.push(CloudUnreportedReasonEntry::simple(
            CloudUnreportedReason::NotPublishedByType,
        ));
    }

    if input.is_left_to_stream {
        reasons.push(CloudUnreportedReasonEntry::with_fix(
            CloudUnreportedReason::Streamed,
            CloudUnreportedFix::CloudConnect,
        ));
    }

    if let Some(interval_seconds) = metric.interval_seconds.filter(|&seconds| seconds != 0) {
        let mut entry = CloudUnreportedReasonEntry::simple(CloudUnreportedReason::Cadence);
        entry.interval_seconds = Some(interval_seconds);
        entry.read_every_seconds = metric.read_every_seconds.filter(|&seconds| seconds != 0);
        entry.cadence = metric.cadence;
        reasons.push(entry);
    }

    reasons
}

/// One key metric's unreported report answered by the server (`CloudUnreportedKeyMetricReport`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudUnreportedKeyMetricReport {
    pub key: String,
    pub name: String,
    pub last_reported_at: Option<String>,
    pub is_never_reported: bool,
    pub reasons: Vec<CloudUnreportedReasonEntry>,
}

/// Connection columns needed by `explainUnreported` (`CloudResourceMetrics.CONNECTION_SELECT`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UnreportedConnection {
    pub provider: String,
    pub is_enabled: bool,
    pub last_pull_result: Option<Value>,
    pub pull_state: Option<Value>,
    pub stream_key_created_at: Option<DateTime<Utc>>,
    pub stream_summary: Option<Value>,
}

/// Cloud resource and its connection as loaded for `explainUnreported` (`CloudResourceTarget`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UnreportedTarget {
    pub provider: String,
    pub resource_type: String,
    pub account_id: String,
    pub region: String,
    pub created_at: Option<DateTime<Utc>>,
    pub provider_resource_id: Option<String>,
    pub telemetry_attributes: Option<Value>,
    pub connection: Option<UnreportedConnection>,
}

impl UnreportedTarget {
    /// Its cloud in lower case (`loadTarget`).
    pub fn provider(&self) -> String {
        self.provider.to_lowercase()
    }

    /// The connection that reads it: none when its cloud is another (`loadTarget`).
    pub fn connection(&self) -> Option<&UnreportedConnection> {
        let provider = self.provider();
        self.connection
            .as_ref()
            .filter(|connection| connection.provider == provider)
    }

    /// Exact stored telemetry attributes (`readAttributes`): non-empty keys whose values are
    /// strings containing non-whitespace (kept verbatim without trimming).
    pub fn attributes(&self) -> BTreeMap<String, String> {
        let mut attributes = BTreeMap::new();
        let Some(object) = self
            .telemetry_attributes
            .as_ref()
            .and_then(Value::as_object)
        else {
            return attributes;
        };
        for (key, value) in object {
            if !key.is_empty() {
                if let Some(text) = value.as_str() {
                    if !js::trim(text).is_empty() {
                        attributes.insert(key.clone(), text.to_string());
                    }
                }
            }
        }
        attributes
    }

    /// Its ARM id: as its metrics name it, else its provider id (`azureResourceIdOf`).
    fn azure_resource_id(&self, attributes: &BTreeMap<String, String>) -> String {
        attributes
            .get(AZURE_MONITOR_RESOURCE_ID_ATTRIBUTE)
            .filter(|id| !id.is_empty())
            .cloned()
            .or_else(|| self.provider_resource_id.clone())
            .unwrap_or_default()
    }
}

/// `CloudResourceMetrics.connectionStateOf` (`readCloudConnectionReadSummary`).
fn connection_state_of(
    connection: Option<&UnreportedConnection>,
) -> Option<CloudUnreportedConnectionState> {
    let connection = connection?;
    let mut state = CloudUnreportedConnectionState {
        is_enabled: connection.is_enabled,
        ..CloudUnreportedConnectionState::default()
    };
    if let Some(summary) = connection
        .last_pull_result
        .as_ref()
        .and_then(Value::as_object)
    {
        if let Some(status) = summary
            .get("status")
            .and_then(Value::as_str)
            .filter(|s| matches!(*s, "success" | "partial" | "failed"))
        {
            state.last_read_status = Some(status.to_string());
            state.last_read_failure_kind = summary
                .get("failureKind")
                .and_then(Value::as_str)
                .filter(|kind| FAILURE_KINDS.contains(kind))
                .map(str::to_string);
            state.last_read_warnings = summary
                .get("warnings")
                .and_then(Value::as_array)
                .map(|warnings| {
                    warnings
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|warning| !warning.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
        }
    }
    Some(state)
}

/// `CloudResourceMetrics.metricStatusOf`.
fn metric_status_of(
    target: &UnreportedTarget,
    attributes: &BTreeMap<String, String>,
) -> MetricStatus {
    let Some(connection) = target.connection() else {
        return MetricStatus::default();
    };
    if target.provider() != "azure" {
        return MetricStatus::default();
    }
    let arm_id = target.azure_resource_id(attributes).to_lowercase();
    if arm_id.is_empty() {
        return MetricStatus::default();
    }
    connection
        .pull_state
        .as_ref()
        .and_then(|state| state.get("azureMetricStatus"))
        .and_then(|statuses| statuses.get(&arm_id))
        .map(MetricStatus::read)
        .unwrap_or_default()
}

/// `CloudResourceMetrics.publicationOf`.
fn publication_of(
    target: &UnreportedTarget,
    attributes: &BTreeMap<String, String>,
    metric: &CloudResourceKeyMetric,
) -> (Option<bool>, Option<bool>) {
    let Some(connection) = target.connection() else {
        return (None, None);
    };
    if target.provider() != "azure" {
        return (None, None);
    }
    let lists = |cached: Option<&Value>| -> Option<bool> {
        let selected = cached?.as_object()?.get("metrics")?.as_array()?;
        Some(selected.iter().any(|item| {
            item.as_object()
                .and_then(|obj| obj.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase()
                == metric.key
        }))
    };
    let pull_state = connection.pull_state.as_ref();
    let arm_id = target.azure_resource_id(attributes).to_lowercase();
    let is_published = lists(
        pull_state
            .and_then(|state| state.get("azureResourceMetricDefinitions"))
            .and_then(|defs| defs.get(&arm_id)),
    );
    let is_published_by_type = lists(
        pull_state
            .and_then(|state| state.get("azureMetricDefinitions"))
            .and_then(|defs| defs.get(target.resource_type.to_lowercase())),
    );
    (is_published, is_published_by_type)
}

/// An AWS stream stack as recorded on a stream summary source (`AwsStreamStack`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AwsStreamStack {
    template_version: i64,
    every_metric: bool,
}

/// An AWS account and Region a stream delivered from lately (`AwsStreamedSource`).
#[derive(Debug, Clone)]
struct AwsStreamedSource {
    namespaces: HashSet<String>,
    stack: AwsStreamStack,
}

fn read_stream_name(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|name| {
            js::trim(name)
                .chars()
                .take(CLOUD_STREAM_MAX_NAME_LENGTH)
                .collect()
        })
        .unwrap_or_default()
}

/// `readTemplateVersion`: whole number in `1..=1000`.
fn read_template_version(value: Option<&Value>) -> Option<i64> {
    let number = match value? {
        Value::Number(n) => n.as_f64()?,
        Value::String(text) => {
            let trimmed = js::trim(text);
            if trimmed.is_empty() {
                return None;
            }
            trimmed.parse::<f64>().ok()?
        }
        _ => return None,
    };
    if !number.is_finite() || number.fract() != 0.0 {
        return None;
    }
    let version = number as i64;
    (1..=CLOUD_STREAM_MAX_TEMPLATE_VERSION)
        .contains(&version)
        .then_some(version)
}

fn aws_place_key(account_id: &str, region: &str) -> String {
    format!(
        "{}|{}",
        js::trim(account_id).to_lowercase(),
        js::trim(region).to_lowercase()
    )
}

/// `getAwsStreamCoverage` over `readCloudStreamSummary`.
fn aws_stream_coverage(
    summary: Option<&Value>,
    now: DateTime<Utc>,
) -> HashMap<String, AwsStreamedSource> {
    let mut coverage = HashMap::new();
    let since = now.timestamp_millis() - CLOUD_STREAM_ACTIVE_WINDOW_MS;
    let sources = summary
        .and_then(|summary| summary.get("metricSources"))
        .and_then(Value::as_array);
    let mut read = 0usize;
    for source in sources.into_iter().flatten() {
        let Some(source) = source.as_object() else {
            continue;
        };
        let last_at = source
            .get("lastAt")
            .and_then(Value::as_str)
            .filter(|last_at| !last_at.is_empty())
            .and_then(js_date_parse);
        let account_id = read_stream_name(source.get("accountId"));
        let (Some(last_at), false) = (last_at, account_id.is_empty()) else {
            continue;
        };
        if read >= CLOUD_STREAM_MAX_SOURCES {
            break;
        }
        read += 1;
        if last_at.timestamp_millis() < since {
            continue;
        }
        let region = read_stream_name(source.get("region"));
        let mut unique_namespaces: Vec<String> = Vec::new();
        for item in source
            .get("namespaces")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let ns = read_stream_name(Some(item));
            if !ns.is_empty() && !unique_namespaces.contains(&ns) {
                unique_namespaces.push(ns);
            }
            if unique_namespaces.len() >= CLOUD_STREAM_MAX_NAMESPACES_PER_SOURCE {
                break;
            }
        }
        let stack = match read_template_version(source.get("templateVersion")) {
            Some(template_version) => AwsStreamStack {
                template_version,
                every_metric: source.get("everyMetric").and_then(Value::as_bool) == Some(true),
            },
            None => AwsStreamStack {
                template_version: AWS_STREAM_TEMPLATE_UNVERSIONED,
                every_metric: false,
            },
        };
        coverage.insert(
            aws_place_key(&account_id, &region),
            AwsStreamedSource {
                namespaces: unique_namespaces
                    .into_iter()
                    .map(|ns| js::trim(&ns).to_lowercase())
                    .collect(),
                stack,
            },
        );
    }
    coverage
}

/// `doesAwsStreamStackCarry`.
fn does_aws_stream_stack_carry(stack: AwsStreamStack, metric: &AwsKeyMetric) -> bool {
    if !aws_catalog::is_key_metric_streamable(metric) {
        return false;
    }
    stack.every_metric || aws_catalog::is_key_metric_in_template(metric, stack.template_version)
}

/// `CloudResourceMetrics.isLeftToStream`.
fn is_left_to_stream(
    target: &UnreportedTarget,
    metric: &CloudResourceKeyMetric,
    now: DateTime<Utc>,
) -> bool {
    let Some(connection) = target.connection() else {
        return false;
    };
    let has_stream_summary = connection
        .stream_summary
        .as_ref()
        .is_some_and(|summary| !summary.is_null());
    if connection.stream_key_created_at.is_none() && !has_stream_summary {
        return false;
    }
    match target.provider().as_str() {
        "aws" => {
            let namespace = metric.namespace.as_deref().unwrap_or("");
            let Some(key_metric) = aws_catalog::key_metric(namespace, &metric.name) else {
                return false;
            };
            let coverage = aws_stream_coverage(connection.stream_summary.as_ref(), now);
            let Some(source) = coverage.get(&aws_place_key(&target.account_id, &target.region))
            else {
                return false;
            };
            source
                .namespaces
                .contains(&js::trim(namespace).to_lowercase())
                && does_aws_stream_stack_carry(source.stack, key_metric)
        }
        "azure" => {
            metric.interval_seconds.is_none()
                && is_azure_streamed_key_metric(&target.resource_type, &metric.name)
                && streamed_metric_keys(connection.stream_summary.as_ref(), now).contains(
                    &streamed_metric_key(&target.account_id, &target.region, &target.resource_type),
                )
        }
        _ => false,
    }
}

/// ClickHouse statement for when each of `names` last reported for `attributes` within
/// `[since, until]` (`CloudResourceMetrics.buildLastReportedStatement`).
pub fn last_reported_statement(
    project_id: Uuid,
    attributes: &BTreeMap<String, String>,
    names: &[String],
    since: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Statement {
    let mut statement = Statement::from_sql(format!(
        "SELECT name, toUnixTimestamp64Milli(max(time)) AS lastAtMs FROM {METRIC_TABLE} WHERE projectId = "
    ));
    statement.push_text_param(&project_id.to_string(), ParamOptions::plain());
    statement.push_sql(" AND time >= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
    statement.push_sql(" AND time <= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(until));
    statement.push_sql(" AND retentionDate >= now() AND name IN ");
    let names: Vec<String> = names.iter().map(|name| name.to_lowercase()).collect();
    statement.push_text_in_list(&names, false);
    for (key, value) in attributes {
        statement.push_sql(" AND attributes[");
        statement.push_text_param(key, ParamOptions::plain());
        statement.push_sql("] = ");
        statement.push_text_param(value, ParamOptions::plain());
    }
    statement.push_sql(" GROUP BY name LIMIT 500");
    statement
}

/// When each of `names` last reported for the resource within `[since, until]`
/// (`CloudResourceMetrics.findLastReported`): one ClickHouse read, grouped by lowercased name.
pub async fn find_last_reported(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    attributes: &BTreeMap<String, String>,
    names: &[String],
    since: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Result<HashMap<String, DateTime<Utc>>, ClickHouseError> {
    let mut found = HashMap::new();
    if names.is_empty() {
        return Ok(found);
    }
    let settings = QuerySettings {
        max_execution_time_secs: Some(LAST_REPORTED_TIME_LIMIT_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let rows = clickhouse
        .query_statement_json_values(
            &last_reported_statement(project_id, attributes, names, since, until),
            &settings,
        )
        .await?;
    for row in rows {
        let name = row
            .get("name")
            .filter(|name| !js::is_falsy(Some(name)))
            .map(js::to_string)
            .unwrap_or_default()
            .to_lowercase();
        let at_ms: Option<i64> = row.get("lastAtMs").and_then(|value| match value {
            Value::Number(n) => n
                .as_i64()
                .or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f as i64)),
            Value::String(s) => s.trim().parse::<i64>().ok().or_else(|| {
                s.trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|f| f.is_finite())
                    .map(|f| f as i64)
            }),
            _ => None,
        });
        if let (false, Some(ms)) = (name.is_empty(), at_ms.filter(|&ms| ms > 0)) {
            if let Some(at) = DateTime::<Utc>::from_timestamp_millis(ms) {
                found.insert(name, at);
            }
        }
    }
    Ok(found)
}

/// Pure core of [`explain_unreported`], given pre-fetched `last_reported` timestamps.
pub fn explain_unreported_with(
    target: &UnreportedTarget,
    metrics: &[CloudResourceKeyMetric],
    last_reported: &HashMap<String, DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Vec<CloudUnreportedKeyMetricReport> {
    let attributes = target.attributes();
    let since = now - Duration::days(CLOUD_UNREPORTED_LOOK_BACK_DAYS);
    let created_at_ms = target
        .created_at
        .map_or(0, |created_at| created_at.timestamp_millis());
    let knows_whole_life = created_at_ms >= since.timestamp_millis();
    let connection_state = connection_state_of(target.connection());
    let status = metric_status_of(target, &attributes);

    metrics
        .iter()
        .map(|metric| {
            let mut last: Option<DateTime<Utc>> = None;
            for name in &metric.stored_names {
                if let Some(at) = last_reported.get(&name.to_lowercase()) {
                    if last.is_none_or(|prev| at.timestamp_millis() > prev.timestamp_millis()) {
                        last = Some(*at);
                    }
                }
            }
            let (is_published, is_published_by_type) = publication_of(target, &attributes, metric);
            CloudUnreportedKeyMetricReport {
                key: metric.key.clone(),
                name: metric.name.clone(),
                last_reported_at: last.map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true)),
                is_never_reported: last.is_none() && knows_whole_life,
                reasons: explain_cloud_unreported_key_metric(ExplainUnreportedInput {
                    metric,
                    resource_type: Some(&target.resource_type),
                    connection: connection_state.as_ref(),
                    is_published,
                    is_published_by_type,
                    is_left_to_stream: is_left_to_stream(target, metric, now),
                    resource_failure: status.failed.as_ref(),
                    not_read: status.metrics.get(&metric.key),
                }),
            }
        })
        .collect()
}

/// Filters `target`'s catalog key metrics down to those named in `keys` (first 200, lowercased).
pub fn select_key_metrics_for_keys(
    target: &UnreportedTarget,
    keys: &[String],
) -> Vec<CloudResourceKeyMetric> {
    let wanted: HashSet<String> = keys
        .iter()
        .take(MAX_EXPLAIN_KEYS)
        .map(|key| key.to_lowercase())
        .collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    let attributes = target.attributes();
    let namespace = attributes
        .get(AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE)
        .map(String::as_str);
    get_cloud_key_metrics_of_resource(&target.provider(), &target.resource_type, namespace)
        .into_iter()
        .filter(|metric| wanted.contains(&metric.key))
        .collect()
}

/// `CloudResourceMetrics.explainUnreported`: for each of `keys` that belongs to `target`'s type,
/// when it last reported within 30 days in ClickHouse, whether it never did, and why.
pub async fn explain_unreported(
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    target: &UnreportedTarget,
    keys: &[String],
    now: DateTime<Utc>,
) -> Result<Vec<CloudUnreportedKeyMetricReport>, ClickHouseError> {
    let metrics = select_key_metrics_for_keys(target, keys);
    if metrics.is_empty() {
        return Ok(Vec::new());
    }
    let attributes = target.attributes();
    let since = now - Duration::days(CLOUD_UNREPORTED_LOOK_BACK_DAYS);
    let last_reported = if let (false, Some(ch)) = (attributes.is_empty(), clickhouse) {
        let names: Vec<String> = metrics
            .iter()
            .flat_map(|metric| metric.stored_names.iter().cloned())
            .collect();
        find_last_reported(ch, project_id, &attributes, &names, since, now).await?
    } else {
        HashMap::new()
    };
    Ok(explain_unreported_with(
        target,
        &metrics,
        &last_reported,
        now,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const VM: &str = "Microsoft.Compute/virtualMachines";
    const SITE: &str = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/Web-01";
    const EARLIER_TODAY: &str = "2026-11-19T10:00:00.000Z";
    const TOMORROW: &str = "2026-11-20T12:00:00.000Z";

    fn time(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn metric_of(
        provider: &str,
        resource_type: &str,
        name: &str,
        namespace: Option<&str>,
    ) -> Option<CloudResourceKeyMetric> {
        get_cloud_key_metrics_of_resource(provider, resource_type, namespace)
            .into_iter()
            .find(|metric| metric.name == name)
    }

    #[test]
    fn azure_key_metrics_are_sorted_by_group_and_rank_with_cadence_and_conditions() {
        let metrics = get_cloud_key_metrics_of_resource("azure", VM, None);
        assert_eq!(
            metrics.len(),
            azure_catalog::key_metrics(VM)
                .map(|entry| entry.metrics.len())
                .unwrap_or(0)
        );
        assert_eq!(
            metrics.first().map(|m| (m.key.as_str(), m.group.as_str())),
            Some(("vmavailabilitymetric", "availability"))
        );
        for pair in metrics.windows(2) {
            let before = &pair[0];
            let after = &pair[1];
            assert!(
                group_order(&before.group) < group_order(&after.group)
                    || (before.group == after.group && before.rank < after.rank)
            );
        }
        let cpu = metric_of("azure", VM, "Percentage CPU", None);
        assert_eq!(
            cpu.map(|m| m.stored_names),
            Some(vec![
                "azure_percentage_cpu_average".to_string(),
                "azure_percentage_cpu_total".to_string(),
                "azure_percentage_cpu_maximum".to_string(),
                "azure_percentage_cpu_minimum".to_string(),
                "azure_percentage_cpu_count".to_string(),
            ])
        );
        let credits = metric_of("azure", VM, "CPU Credits Remaining", None);
        assert_eq!(
            credits.and_then(|m| m.only_when),
            Some("burstable".to_string())
        );
        let health = metric_of("azure", "Microsoft.Web/sites", "HealthCheckStatus", None);
        assert_eq!(
            health.map(|m| (
                m.interval_seconds,
                m.read_every_seconds,
                m.cadence,
                m.only_when
            )),
            Some((
                Some(300),
                Some(900),
                Some(CloudKeyMetricCadence::FiveMinutes),
                Some("setup".to_string()),
            ))
        );
        let file_system = metric_of("azure", "Microsoft.Web/sites", "FileSystemUsage", None);
        assert_eq!(
            file_system.map(|m| (m.interval_seconds, m.read_every_seconds, m.cadence)),
            Some((
                Some(21600),
                Some(21600),
                Some(CloudKeyMetricCadence::SixHourly)
            ))
        );
        let used_cap = metric_of(
            "azure",
            "Microsoft.Storage/storageAccounts",
            "UsedCapacity",
            None,
        );
        assert_eq!(
            used_cap.map(|m| (m.interval_seconds, m.read_every_seconds, m.cadence)),
            Some((Some(3600), Some(3600), Some(CloudKeyMetricCadence::Hourly)))
        );
    }

    #[test]
    fn aws_and_gcp_key_metrics_match_catalog_namespaces_types_cadence_and_reporters() {
        let alb = get_cloud_key_metrics_of_resource(
            "aws",
            "AWS::ElasticLoadBalancingV2::LoadBalancer",
            Some("AWS/ApplicationELB"),
        );
        assert!(alb
            .iter()
            .all(|m| m.namespace.as_deref() == Some("AWS/ApplicationELB")));
        let asg_namespaces: HashSet<String> =
            get_cloud_key_metrics_of_resource("aws", "AWS::AutoScaling::AutoScalingGroup", None)
                .into_iter()
                .filter_map(|m| m.namespace)
                .collect();
        assert_eq!(
            asg_namespaces,
            HashSet::from(["AWS/AutoScaling".to_string(), "AWS/EC2".to_string()])
        );
        // onlyTypes filter: ECS service has no CPUReservation; ECS cluster does.
        let ecs_service: Vec<String> =
            get_cloud_key_metrics_of_resource("aws", "AWS::ECS::Service", Some("AWS/ECS"))
                .into_iter()
                .map(|m| m.name)
                .collect();
        assert!(!ecs_service.contains(&"CPUReservation".to_string()));
        let ecs_cluster: Vec<String> =
            get_cloud_key_metrics_of_resource("aws", "AWS::ECS::Cluster", Some("AWS/ECS"))
                .into_iter()
                .map(|m| m.name)
                .collect();
        assert!(ecs_cluster.contains(&"CPUReservation".to_string()));

        // Daily & FewTimesADay cadences.
        let s3 = metric_of("aws", "AWS::S3::Bucket", "BucketSizeBytes", None);
        assert_eq!(
            s3.map(|m| (m.interval_seconds, m.cadence)),
            Some((Some(86400), Some(CloudKeyMetricCadence::Daily)))
        );
        let acm = metric_of(
            "aws",
            "AWS::CertificateManager::Certificate",
            "DaysToExpiry",
            Some("AWS/CertificateManager"),
        );
        assert_eq!(
            acm.map(|m| (m.interval_seconds, m.cadence)),
            Some((Some(3600), Some(CloudKeyMetricCadence::FewTimesADay)))
        );

        // GCP Ops Agent and conditions.
        let gce = get_cloud_key_metrics_of_resource("gcp", "gce_instance", None);
        let agent_names: Vec<String> = gce
            .iter()
            .filter(|m| m.reported_by.as_deref() == Some("ops-agent"))
            .map(|m| m.name.clone())
            .collect();
        assert_eq!(
            agent_names,
            vec![
                "agent.googleapis.com/memory/percent_used".to_string(),
                "agent.googleapis.com/disk/percent_used".to_string(),
            ]
        );
        let lag = metric_of(
            "gcp",
            "cloudsql_database",
            "cloudsql.googleapis.com/database/replication/replica_lag",
            None,
        );
        assert_eq!(lag.and_then(|m| m.only_when), Some("replica".to_string()));

        // Every type of every cloud has unique keys.
        for entry in azure_catalog::all_types() {
            let list = get_cloud_key_metrics_of_resource("azure", &entry.resource_type, None);
            let keys: HashSet<&str> = list.iter().map(|m| m.key.as_str()).collect();
            assert_eq!(keys.len(), list.len(), "{}", entry.resource_type);
        }
        for entry in gcp_catalog::all_type_key_metrics() {
            let list = get_cloud_key_metrics_of_resource("gcp", &entry.resource_type, None);
            let keys: HashSet<&str> = list.iter().map(|m| m.key.as_str()).collect();
            assert_eq!(keys.len(), list.len(), "{}", entry.resource_type);
        }
        for entry in aws_catalog::key_metrics() {
            let list = get_cloud_key_metrics_of_resource("aws", "", Some(&entry.namespace));
            assert_eq!(list.len(), entry.metrics.len(), "{}", entry.namespace);
        }
    }

    #[test]
    fn explain_unreported_produces_exact_reasons_and_order() {
        let now = time("2026-11-19T12:00:00.000Z");
        let target = UnreportedTarget {
            provider: "Azure".to_string(),
            resource_type: VM.to_string(),
            account_id: "11111111-2222-3333-4444-555555555555".to_string(),
            region: "westeurope".to_string(),
            created_at: Some(time("2026-11-10T00:00:00.000Z")),
            provider_resource_id: Some(SITE.to_string()),
            telemetry_attributes: Some(json!({ "azuremonitor.resource_id": SITE })),
            connection: Some(UnreportedConnection {
                provider: "azure".to_string(),
                is_enabled: true,
                last_pull_result: Some(json!({
                    "status": "partial",
                    "warnings": [
                        "Azure Monitor could not read Available Memory Bytes of 1 resource: Throttled"
                    ],
                    "finishedAt": "2026-11-19T12:00:00.000Z"
                })),
                pull_state: Some(json!({
                    "azureResourceMetricDefinitions": {
                        SITE.to_lowercase(): {
                            "metrics": [{ "name": "Percentage CPU" }]
                        }
                    }
                })),
                stream_key_created_at: None,
                stream_summary: None,
            }),
        };
        let keys = vec![
            "cpu credits remaining".to_string(),
            "available memory bytes".to_string(),
            "percentage cpu".to_string(),
            "not a key metric".to_string(),
        ];
        let selected = select_key_metrics_for_keys(&target, &keys);
        let last_reported = HashMap::from([
            (
                "azure_percentage_cpu_maximum".to_string(),
                time("2026-11-19T09:00:00.000Z"),
            ),
            (
                "azure_percentage_cpu_average".to_string(),
                time("2026-11-19T11:00:00.000Z"),
            ),
        ]);
        let reports = explain_unreported_with(&target, &selected, &last_reported, now);
        assert_eq!(reports.len(), 3);
        let by_key: HashMap<&str, &CloudUnreportedKeyMetricReport> = reports
            .iter()
            .map(|report| (report.key.as_str(), report))
            .collect();
        assert_eq!(
            by_key
                .get("percentage cpu")
                .and_then(|r| r.last_reported_at.as_deref()),
            Some("2026-11-19T11:00:00.000Z")
        );
        assert_eq!(
            by_key.get("percentage cpu").map(|r| r.is_never_reported),
            Some(false)
        );
        assert_eq!(
            serde_json::to_value(by_key.get("cpu credits remaining")).unwrap_or_default(),
            json!({
                "key": "cpu credits remaining",
                "name": "CPU Credits Remaining",
                "lastReportedAt": null,
                "isNeverReported": true,
                "reasons": [
                    { "reason": "not-published" },
                    { "reason": "condition", "condition": "burstable" }
                ]
            })
        );
        assert_eq!(
            serde_json::to_value(by_key.get("available memory bytes").map(|r| &r.reasons))
                .unwrap_or_default(),
            json!([
                { "reason": "read-failed", "fix": "cloud-connect" },
                { "reason": "not-published" }
            ])
        );
    }

    #[test]
    fn aws_and_azure_streaming_and_azure_metric_statuses_produce_exact_reasons() {
        let now = time("2026-11-19T12:00:00.000Z");
        // AWS active stream template v2 covers CPUUtilization.
        let aws_target = UnreportedTarget {
            provider: "aws".to_string(),
            resource_type: "AWS::EC2::Instance".to_string(),
            account_id: "123456789012".to_string(),
            region: "us-east-1".to_string(),
            created_at: Some(time("2026-01-01T00:00:00.000Z")),
            provider_resource_id: None,
            telemetry_attributes: Some(json!({
                "Namespace": "AWS/EC2",
                "Dimensions.InstanceId": "i-0aaa"
            })),
            connection: Some(UnreportedConnection {
                provider: "aws".to_string(),
                is_enabled: true,
                last_pull_result: None,
                pull_state: None,
                stream_key_created_at: Some(time("2026-11-01T00:00:00.000Z")),
                stream_summary: Some(json!({
                    "metricSources": [{
                        "accountId": "123456789012",
                        "region": "us-east-1",
                        "namespaces": ["AWS/EC2"],
                        "lastAt": "2026-11-19T11:59:00.000Z",
                        "templateVersion": 2
                    }],
                    "logSources": []
                })),
            }),
        };
        let selected = select_key_metrics_for_keys(&aws_target, &["aws/ec2|cpuutilization".into()]);
        let reports = explain_unreported_with(&aws_target, &selected, &HashMap::new(), now);
        assert_eq!(
            serde_json::to_value(&reports).unwrap_or_default(),
            json!([{
                "key": "aws/ec2|cpuutilization",
                "name": "CPUUtilization",
                "lastReportedAt": null,
                "isNeverReported": false,
                "reasons": [{ "reason": "streamed", "fix": "cloud-connect" }]
            }])
        );

        // Azure metric statuses: throttled -> cloud-busy, unsupported -> not-served.
        let azure_target = UnreportedTarget {
            provider: "azure".to_string(),
            resource_type: VM.to_string(),
            account_id: "11111111-2222-3333-4444-555555555555".to_string(),
            region: "westeurope".to_string(),
            created_at: Some(time("2026-01-01T00:00:00.000Z")),
            provider_resource_id: Some(SITE.to_string()),
            telemetry_attributes: Some(json!({ "azuremonitor.resource_id": SITE })),
            connection: Some(UnreportedConnection {
                provider: "azure".to_string(),
                is_enabled: true,
                last_pull_result: Some(
                    json!({ "status": "partial", "finishedAt": "2026-11-19T12:00:00.000Z" }),
                ),
                pull_state: Some(json!({
                    "azureMetricStatus": {
                        SITE.to_lowercase(): {
                            "metrics": {
                                "available memory bytes": {
                                    "name": "Available Memory Bytes",
                                    "kind": "throttled",
                                    "error": "ServerBusy",
                                    "since": EARLIER_TODAY,
                                    "at": "2026-11-19T12:00:00.000Z"
                                },
                                "percentage cpu": {
                                    "name": "Percentage CPU",
                                    "kind": "unsupported",
                                    "error": "Sampling type is not found.",
                                    "since": EARLIER_TODAY,
                                    "at": "2026-11-19T12:00:00.000Z",
                                    "until": TOMORROW
                                }
                            }
                        }
                    }
                })),
                stream_key_created_at: None,
                stream_summary: None,
            }),
        };
        let selected = select_key_metrics_for_keys(
            &azure_target,
            &["available memory bytes".into(), "percentage cpu".into()],
        );
        let reports = explain_unreported_with(&azure_target, &selected, &HashMap::new(), now);
        let by_key: HashMap<&str, Value> = reports
            .iter()
            .map(|r| {
                (
                    r.key.as_str(),
                    serde_json::to_value(&r.reasons).unwrap_or_default(),
                )
            })
            .collect();
        assert_eq!(
            by_key.get("available memory bytes"),
            Some(&json!([{
                "reason": "cloud-busy",
                "error": "ServerBusy",
                "since": EARLIER_TODAY
            }]))
        );
        assert_eq!(
            by_key.get("percentage cpu"),
            Some(&json!([{
                "reason": "not-served",
                "error": "Sampling type is not found.",
                "since": EARLIER_TODAY,
                "until": TOMORROW
            }]))
        );
    }

    #[test]
    fn last_reported_statement_matches_clickhouse_shape() {
        let project_id = Uuid::nil();
        let attrs = BTreeMap::from([
            ("b".to_string(), "2".to_string()),
            ("a".to_string(), "1".to_string()),
        ]);
        let since = DateTime::<Utc>::UNIX_EPOCH;
        let until = since + Duration::days(30);
        let stmt = last_reported_statement(
            project_id,
            &attrs,
            &["Azure_Percentage_CPU_Average".to_string()],
            since,
            until,
        );
        assert!(
            stmt.sql.starts_with(
                "SELECT name, toUnixTimestamp64Milli(max(time)) AS lastAtMs FROM MetricItemV3 WHERE projectId = {p0:String} AND time >= {p1:DateTime64(9)} AND time <= {p2:DateTime64(9)} AND retentionDate >= now() AND name IN "
            ),
            "{}",
            stmt.sql
        );
        assert!(stmt.sql.ends_with(" GROUP BY name LIMIT 500"));
        assert_eq!(stmt.sql.matches(" AND attributes[").count(), 2);
    }
}
