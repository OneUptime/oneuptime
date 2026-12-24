//! Google Cloud: a connection's projects, read from Cloud Monitoring (Node's
//! `GcpCloudConnector.read` and `GcpMonitoring.listTimeSeries`).
//!
//! Signs the service account in, finds the projects (the ones the connection names, or the
//! key's own, or every project of the organization, listed once a day), then for the window
//! since the last read:
//!
//! 1. asks each project for every resource type's first key metric, the other key metrics of
//!    the types it reported in the last day, and the Ops Agent's as [`gcp_catalog::ops_agent_ask`]
//!    says ([`gcp_catalog::metrics_to_ask`]) - one `timeSeries.list` call per metric, which
//!    answers it for every resource of the project;
//! 2. asks what a pass found for the first time - a resource type a project had not reported
//!    in a day, an Ops Agent on one of its VMs - in a pass of its own, for the same window, so
//!    its first minutes are read whole (three passes at most);
//! 3. files each series with the metrics ingest's own resolver and builds the export the
//!    collector's `googlecloudmonitoring` receiver sends ([`payload`]).
//!
//! A refused credential or a setting to change fails the read; any other failure of a metric
//! is a warning, unless no metric could be read. The window moves on only when the read was
//! not stopped by its limit, so nothing is written twice.
//!
//! The metrics people added to the reads ride in the first pass ([`super::gcp_added`]): a
//! type's of every project that reported the type lately, a resource's own of its project, in
//! as few calls as their resources' labels allow.
//!
//! An addition split by one of its labels is read for each resource's busiest values, learned
//! by a PromQL `topk` an hour at a time ([`super::gcp_split`]).

use super::aws_read::{CloudReadResult, DiscoveredResource};
use super::gcp_added::{
    added_metrics_to_ask, is_series_of_resources, plan_resource_batches, AddedAsk,
};
use super::gcp_catalog::{self, GcpReadMetric, OpsAgentAsk};
use super::gcp_split::{
    add_resources_learned, cap_split_series, is_learn_due, is_promql_rank_refusal, is_rank_skipped,
    learn_from_read, learn_key, plan_split_reads, rank_key, read_promql_vector, resources_checked,
    resources_to_learn, resources_unseen, split_parameters, to_learned, top_split_values_query,
    top_values_of, values_of_series, values_per_resource, Learned, SplitValue, Unranked,
    GCP_SPLIT_LEARN_LOOK_BACK_SECONDS,
};
use super::payload::{
    build_metrics_payloads, connection_resource_attributes, count_points, string_attribute,
    CloudMetric, CloudMetricDatapointSet, CloudMetricGroup, CloudMetricPoint, OtlpAttribute,
};
use super::windows::{metric_window, metric_window_policy, MetricWindow, GCP_METRIC_DELAY_MS};
use crate::cloud_costs::gcp::{
    classify, encode, google_reason, is_organization, named_projects, read_key, request,
    resolve_projects, sign_in,
};
use crate::cloud_costs::records::{organization_limit_warning, ReadBudget, ReadError};
use crate::cloud_parity::CloudAddedMetric;
use crate::cloud_parity::CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES;
use crate::cloud_savings::cloud::scrub;
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, SecondsFormat, Utc};
use futures::stream::{self, StreamExt};
use ou_telemetry::discovery::cloud_monitored::MonitoredResource;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Calls asked at once (`CONCURRENCY`).
pub(super) const CONCURRENCY: usize = 6;
/// Passes one read makes at most: the first, one for what it found (a resource type, a VM's
/// Ops Agent), and one for what that found (the agent on a VM found in the second).
const MAX_READ_PASSES: usize = 3;
/// Series of one page, and pages of one call at most.
const PAGE_SIZE: &str = "10000";
const MAX_PAGES: usize = 20;
/// The API a disabled project is told to turn on.
const MONITORING_API: &str = "monitoring.googleapis.com";

/// What a read says when it stopped at its limit.
pub const GCP_BUDGET_SPENT_WARNING: &str = "This read stopped at its limit and carries on within a minute. Name fewer projects to read them in one go.";

/// What a read of a Google Cloud connection is asked with.
#[derive(Debug, Clone, Copy)]
pub struct GcpReadAsk<'a> {
    /// The clouds' clients and endpoints.
    pub clouds: &'a Clouds,
    /// The connection's decrypted settings.
    pub settings: &'a ConnectionSettings,
    /// Where the last read got to (`pullState`).
    pub state: &'a Map<String, Value>,
    /// The connection's telemetry service, the `service.name` of what it writes.
    pub service_name: &'a str,
    /// The connection's id, on every resource it writes.
    pub connection_id: &'a str,
    /// The read's time: its window is reckoned from it.
    pub now: DateTime<Utc>,
    /// What the read may take.
    pub budget: &'a ReadBudget,
    /// What people added to the reads, beyond the key metrics (`CloudConnection.addedMetrics`).
    pub added_metrics: &'a [CloudAddedMetric],
}

/// One series Cloud Monitoring answered (`GcpTimeSeries`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TimeSeries {
    /// Its metric type.
    pub metric_type: String,
    /// Its metric's labels.
    pub metric_labels: BTreeMap<String, String>,
    /// Its monitored resource's type.
    pub resource_type: String,
    /// Its monitored resource's labels.
    pub resource_labels: BTreeMap<String, String>,
    /// What Cloud Monitoring calls the resource, when its metadata says (a VM's name).
    pub metadata_name: String,
    /// Its points, oldest first.
    pub points: Vec<CloudMetricPoint>,
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_default()
}

/// `readLabels`: a labels object, each string as it is and each number or boolean as text.
fn read_labels(value: Option<&Value>) -> BTreeMap<String, String> {
    value
        .and_then(Value::as_object)
        .map(|labels| {
            labels
                .iter()
                .filter_map(|(key, value)| {
                    let text = match value {
                        Value::String(text) => text.clone(),
                        Value::Number(number) => number.to_string(),
                        Value::Bool(flag) => flag.to_string(),
                        _ => return None,
                    };
                    Some((key.clone(), text))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A JSON number or an int64 Cloud Monitoring writes as text (`Number(...)`).
fn number_of(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// `readDistributionCount`: how many values a point's distribution holds - its `count`, or 0
/// when the distribution leaves it out, as a proto3 answer leaves out a zero; none for a point
/// that is no distribution.
fn distribution_count(value: &Value) -> Option<f64> {
    let distribution = value.get("distributionValue")?.as_object()?;
    match distribution.get("count") {
        None | Some(Value::Null) => Some(0.0),
        count => number_of(count),
    }
}

/// `GcpMonitoring.readSeries`: the series of one answer, each with the points it has, oldest
/// first; one with no resource type or no point is left out.
pub fn read_series(answer: &Value, metric: &GcpReadMetric) -> Vec<TimeSeries> {
    let mut series = Vec::new();
    for entry in answer
        .get("timeSeries")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        let mut points: Vec<CloudMetricPoint> = entry
            .get("points")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|point| {
                let value = point.get("value")?;
                let numeric = if metric.reads_count() {
                    distribution_count(value)?
                } else {
                    number_of(value.get("doubleValue").or_else(|| value.get("int64Value")))?
                };
                let end = text(
                    point
                        .get("interval")
                        .and_then(|interval| interval.get("endTime")),
                );
                let time = DateTime::parse_from_rfc3339(&end).ok()?;
                numeric.is_finite().then_some(CloudMetricPoint {
                    time_ms: time.timestamp_millis(),
                    value: numeric,
                })
            })
            .collect();
        let resource = entry.get("resource");
        let resource_type = text(resource.and_then(|resource| resource.get("type")));
        if resource_type.is_empty() || points.is_empty() {
            continue;
        }
        points.sort_by_key(|point| point.time_ms);
        let metric_type = text(entry.get("metric").and_then(|of| of.get("type")));
        series.push(TimeSeries {
            metric_type: if metric_type.is_empty() {
                metric.metric_type.clone()
            } else {
                metric_type
            },
            metric_labels: read_labels(entry.get("metric").and_then(|of| of.get("labels"))),
            resource_type,
            resource_labels: read_labels(resource.and_then(|resource| resource.get("labels"))),
            metadata_name: text(
                entry
                    .get("metadata")
                    .and_then(|metadata| metadata.get("systemLabels"))
                    .and_then(|labels| labels.get("name")),
            ),
            points,
        });
    }
    series
}

/// `GcpMonitoring.buildFilter`: the metric type, and each metric label it is read with, in
/// name order. Values come from the catalog, never from what a person typed.
pub fn build_filter(metric: &GcpReadMetric) -> String {
    super::gcp_added::build_filter(metric, None)
}

/// `^[a-z][a-z0-9-]{4,28}[a-z0-9]$`: a Google Cloud project id
/// (`GoogleMonitoringClient.validateProjectId`).
pub(crate) fn is_project_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    let [first, middle @ .., last] = bytes else {
        return false;
    };
    (6..=30).contains(&bytes.len())
        && first.is_ascii_lowercase()
        && (last.is_ascii_lowercase() || last.is_ascii_digit())
        && middle
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// `GcpMonitoring.classify`: a project whose Cloud Monitoring API is off is a setting to turn
/// on, said in Node's words, not a missing role.
fn monitoring_error(mut error: CloudError) -> CloudError {
    let suffix = format!(" Turn it on for the project: gcloud services enable {MONITORING_API}");
    if error.kind == FailureKind::Settings {
        if let Some(message) = error.message.strip_suffix(&suffix) {
            error.message = format!(
                "{message} Turn on the Cloud Monitoring API for the project: gcloud services enable {MONITORING_API}"
            );
        }
    }
    error
}

/// A connection's Cloud Monitoring client (`GcpMonitoring`).
pub(super) struct Monitoring<'a> {
    pub(super) clouds: &'a Clouds,
    pub(super) token: &'a str,
    pub(super) budget: &'a ReadBudget,
}

impl Monitoring<'_> {
    /// `listTimeSeries`: a metric of every resource of a project over the window, aligned to
    /// one point a period. A metric type the project has never had answers with nothing, not
    /// an error.
    async fn list_time_series(
        &self,
        project_id: &str,
        metric: &GcpReadMetric,
        window: &MetricWindow,
        added: Option<&AddedAsk>,
    ) -> Result<Vec<TimeSeries>, ReadError> {
        self.list_time_series_over(
            project_id,
            metric,
            window,
            window.period_seconds,
            added,
            MAX_PAGES,
        )
        .await
    }

    /// The same, aligned to `alignment_seconds` a point, and `max_pages` pages of it at most: a
    /// split's learning reads its hour as one, and a test of a connection one page.
    pub(super) async fn list_time_series_over(
        &self,
        project_id: &str,
        metric: &GcpReadMetric,
        window: &MetricWindow,
        alignment_seconds: i64,
        added: Option<&AddedAsk>,
        max_pages: usize,
    ) -> Result<Vec<TimeSeries>, ReadError> {
        let project_id = project_id.trim();
        if !is_project_id(project_id) {
            let mut error = CloudError::settings(
                "Project ID must be a Google Cloud project id: 6-30 lowercase letters, digits and hyphens, such as my-project-123456.",
            );
            // Node's BadDataException: one call's failure, not the read's.
            error.kind = FailureKind::Other;
            return Err(error.into());
        }
        let step = format!("{} request", metric.metric_type);
        let mut series = Vec::new();
        let mut page_token = String::new();
        for _ in 0..max_pages {
            let mut query = vec![
                ("filter", super::gcp_added::build_filter(metric, added)),
                ("interval.startTime", iso(window.start)),
                ("interval.endTime", iso(window.end)),
                (
                    "aggregation.alignmentPeriod",
                    format!("{alignment_seconds}s"),
                ),
                ("aggregation.perSeriesAligner", metric.aligner.clone()),
            ];
            if let Some(split) = added.and_then(|added| added.split.as_ref()) {
                query.extend(split_parameters(split));
            }
            query.push(("pageSize", PAGE_SIZE.to_string()));
            if !page_token.is_empty() {
                query.push(("pageToken", page_token.clone()));
            }
            let query = query
                .iter()
                .map(|(name, value)| format!("{name}={}", encode(value)))
                .collect::<Vec<_>>()
                .join("&");
            let url = format!(
                "{}/projects/{}/timeSeries?{query}",
                self.clouds.endpoints.gcp_monitoring(),
                encode(project_id)
            );
            let answer = match request(
                self.clouds,
                self.token,
                &url,
                None,
                &step,
                MONITORING_API,
                self.budget,
            )
            .await
            {
                Ok(answer) => answer,
                // A metric type this project has no descriptor for: nothing to read.
                Err(ReadError::Cloud(error)) if error.status == Some(404) => return Ok(series),
                Err(ReadError::Cloud(error)) => return Err(monitoring_error(error).into()),
                Err(spent) => return Err(spent),
            };
            series.extend(
                read_series(&answer, metric)
                    .into_iter()
                    // A batch's answer keeps its own resources' series alone.
                    .filter(|entry| {
                        added
                            .and_then(|added| added.resources.as_deref())
                            .is_none_or(|resources| is_series_of_resources(entry, resources))
                    }),
            );
            let next = text(answer.get("nextPageToken"));
            if next.is_empty() || next == page_token {
                break;
            }
            page_token = next;
        }
        Ok(series)
    }
}

impl Monitoring<'_> {
    /// `queryPromQl`: one PromQL instant query of the project at `at`, through Cloud
    /// Monitoring's Prometheus API: each series of the answer's vector, its labels and its value.
    async fn query_promql(
        &self,
        project_id: &str,
        query: &str,
        at: DateTime<Utc>,
        step: &str,
    ) -> Result<Vec<(BTreeMap<String, String>, f64)>, ReadError> {
        if !is_project_id(project_id.trim()) {
            let mut error = CloudError::settings(
                "Project ID must be a Google Cloud project id: 6-30 lowercase letters, digits and hyphens, such as my-project-123456.",
            );
            error.kind = FailureKind::Other;
            return Err(error.into());
        }
        self.budget.spend()?;
        let url = format!(
            "{}/projects/{}/location/global/prometheus/api/v1/query",
            self.clouds.endpoints.gcp_prometheus(),
            encode(project_id.trim())
        );
        let time = format!("{}", at.timestamp_millis() as f64 / 1000.0);
        let form = format!("query={}&time={}", encode(query), encode(&time));
        let response = self
            .clouds
            .http
            .post(&url)
            .bearer_auth(self.token)
            .header(reqwest::header::ACCEPT, "application/json")
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(form)
            .send()
            .await
            .map_err(|error| CloudError::unreachable("Google Cloud Monitoring", step, &error))?;
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        if !(200..300).contains(&status) {
            let error = CloudError::from_status(
                scrub(
                    &format!(
                        "Google Cloud Monitoring {step} failed with HTTP {status}: {}",
                        google_reason(&text)
                    ),
                    &[self.token],
                ),
                status,
                scrub(&text, &[self.token]),
            );
            return Err(classify(error, MONITORING_API).into());
        }
        let answer: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        Ok(read_promql_vector(&answer, step)?)
    }

    /// `learnSplit`: a split ask's busiest values of each resource over the hour before `end` -
    /// from PromQL's `topk`, or, where PromQL cannot rank them, from a `timeSeries.list` of the
    /// hour aligned to one point - and what the learning changes of what is remembered of the
    /// metrics PromQL could not rank.
    async fn learn_split(
        &self,
        project_id: &str,
        ask: &AddedAsk,
        end: DateTime<Utc>,
        now: DateTime<Utc>,
        unranked: &BTreeMap<String, Unranked>,
    ) -> (
        Result<Learned, ReadError>,
        Option<(String, Option<Unranked>)>,
    ) {
        let Some(split) = ask.split.as_ref() else {
            return (Ok(Learned::default()), None);
        };
        let key = rank_key(
            project_id,
            &ask.metric.metric_type,
            &ask.metric.aligner,
            &split.label,
        );
        let of_ask = |values: Vec<SplitValue>| -> Vec<SplitValue> {
            match &ask.resources {
                Some(resources) => values
                    .into_iter()
                    .filter(|value| {
                        resources.iter().any(|labels| {
                            labels.iter().all(|(name, wanted)| {
                                value.resource_labels.get(name) == Some(wanted)
                            })
                        })
                    })
                    .collect(),
                None => values,
            }
        };
        let mut remembered: Option<Unranked> = unranked.get(&key).cloned();
        let mut update: Option<(String, Option<Unranked>)> = None;
        // PromQL refused to rank it within the day: straight to the list.
        if !is_rank_skipped(remembered.as_ref(), now) {
            let query = top_split_values_query(
                project_id,
                ask,
                split,
                CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES,
                GCP_SPLIT_LEARN_LOOK_BACK_SECONDS,
            );
            let step = format!("{} values request", ask.metric.metric_type);
            match self.query_promql(project_id, &query, end, &step).await {
                Ok(vector) => {
                    let learned = to_learned(
                        &of_ask(top_values_of(&vector, split)),
                        &split.label,
                        now,
                        "promql",
                    );
                    // Ranked: whatever was remembered of it no longer holds.
                    let forget = remembered.is_some().then(|| (key.clone(), None));
                    return (Ok(learned), forget);
                }
                Err(ReadError::BudgetSpent) => return (Err(ReadError::BudgetSpent), None),
                Err(ReadError::Cloud(error)) => {
                    // Refused: remembered afresh, its lists counted again from here.
                    if is_promql_rank_refusal(&error) {
                        let fresh = Unranked {
                            at: iso(now),
                            values_per_resource: None,
                            metric_type: ask.metric.metric_type.clone(),
                            aligner: ask.metric.aligner.clone(),
                            label: split.label.clone(),
                            project_id: project_id.to_string(),
                        };
                        remembered = Some(fresh.clone());
                        update = Some((key.clone(), Some(fresh)));
                    }
                    tracing::debug!(
                        "Cloud reads: PromQL could not rank {} by {}; learning from timeSeries.list: {}",
                        ask.metric.metric_type,
                        split.label,
                        error.message
                    );
                }
            }
        }
        let window = MetricWindow {
            period_seconds: GCP_SPLIT_LEARN_LOOK_BACK_SECONDS,
            start: end - chrono::Duration::seconds(GCP_SPLIT_LEARN_LOOK_BACK_SECONDS),
            end,
        };
        let series = match self
            .list_time_series_over(
                project_id,
                &ask.metric,
                &window,
                GCP_SPLIT_LEARN_LOOK_BACK_SECONDS,
                Some(ask),
                MAX_PAGES,
            )
            .await
        {
            Ok(series) => series,
            Err(error) => return (Err(error), update),
        };
        let values = of_ask(values_of_series(&series, split));
        // What a list bills each resource, for More Metrics to say: the most of the day's lists.
        if let (Some(kept), Some(count)) = (remembered, values_per_resource(&values)) {
            update = Some((
                key,
                Some(Unranked {
                    values_per_resource: Some(kept.values_per_resource.unwrap_or(0).max(count)),
                    ..kept
                }),
            ));
        }
        (Ok(to_learned(&values, &split.label, now, "list")), update)
    }
}

/// `resourceAttributes`: the attributes of a series' resource, as the receiver writes them -
/// the connection's, the resource type, each resource label in name order, and the resource's
/// name when its metadata says it and its labels do not.
fn resource_attributes(
    service_name: &str,
    connection_id: &str,
    series: &TimeSeries,
) -> Vec<OtlpAttribute> {
    let mut attributes = connection_resource_attributes(service_name, connection_id, "gcp");
    attributes.push(string_attribute("gcp.resource_type", &series.resource_type));
    for (key, value) in &series.resource_labels {
        attributes.push(string_attribute(key, value));
    }
    if !series.metadata_name.is_empty() && !series.resource_labels.contains_key("name") {
        attributes.push(string_attribute("name", &series.metadata_name));
    }
    attributes
}

/// `datapointAttributes`: a series' metric labels, in name order.
fn datapoint_attributes(series: &TimeSeries) -> Vec<OtlpAttribute> {
    series
        .metric_labels
        .iter()
        .map(|(key, value)| string_attribute(key, value))
        .collect()
}

/// `resolve`: the resource a series is about, as the metrics ingest files the receiver's
/// series of it - its resource's attributes under `resource.`, its metric labels as they are.
pub fn resolve_series(series: &TimeSeries) -> Option<MonitoredResource> {
    let mut attributes: BTreeMap<String, String> = BTreeMap::new();
    attributes.insert("resource.service.name".to_string(), String::new());
    attributes.insert("resource.cloud.provider".to_string(), "gcp".to_string());
    attributes.insert(
        "resource.gcp.resource_type".to_string(),
        series.resource_type.clone(),
    );
    for (key, value) in &series.resource_labels {
        attributes.insert(format!("resource.{key}"), value.clone());
    }
    if !series.metadata_name.is_empty() && !series.resource_labels.contains_key("name") {
        attributes.insert("resource.name".to_string(), series.metadata_name.clone());
    }
    for (key, value) in &series.metric_labels {
        attributes.insert(key.clone(), value.clone());
    }
    MonitoredResource::of(&series.metric_type, &attributes)
}

/// The metric groups of a read, one per resource, in the order their resources were found.
#[derive(Default)]
struct Groups {
    order: Vec<String>,
    groups: HashMap<String, CloudMetricGroup>,
}

impl Groups {
    fn add(
        &mut self,
        identifier: &str,
        attributes: impl FnOnce() -> Vec<OtlpAttribute>,
        metric: &GcpReadMetric,
        series: &TimeSeries,
    ) {
        let group = self
            .groups
            .entry(identifier.to_string())
            .or_insert_with(|| {
                self.order.push(identifier.to_string());
                CloudMetricGroup {
                    resource_attributes: attributes(),
                    metrics: Vec::new(),
                }
            });
        // Stored as the catalog names it: a distribution's count as its own.
        let index = match group
            .metrics
            .iter()
            .position(|candidate| candidate.name == metric.stored_name)
        {
            Some(index) => index,
            None => {
                group.metrics.push(CloudMetric {
                    name: metric.stored_name.clone(),
                    unit: metric.unit.clone(),
                    datapoint_sets: Vec::new(),
                });
                group.metrics.len() - 1
            }
        };
        if let Some(entry) = group.metrics.get_mut(index) {
            entry.datapoint_sets.push(CloudMetricDatapointSet {
                attributes: datapoint_attributes(series),
                points: series.points.clone(),
            });
        }
    }

    fn into_groups(mut self) -> Vec<CloudMetricGroup> {
        self.order
            .iter()
            .filter_map(|key| self.groups.remove(key))
            .collect()
    }
}

/// One call of a read: a project's metric - a key metric, or an addition narrowed to its
/// resources (`GcpAsk`).
#[derive(Debug, Clone)]
struct Ask {
    project_id: String,
    metric: GcpReadMetric,
    added: Option<AddedAsk>,
}

impl Ask {
    fn of(project_id: &str, metric: &GcpReadMetric) -> Self {
        Self {
            project_id: project_id.to_string(),
            metric: metric.clone(),
            added: None,
        }
    }
}

/// One call, and what Cloud Monitoring answered for it.
type Asked = (Ask, Result<Vec<TimeSeries>, ReadError>);

/// A split's learning: its project, its ask, its learning's key, and - for the resources of a
/// type's addition it does not know yet - their own labels, the learning narrowed to them.
type Learning = (
    String,
    AddedAsk,
    String,
    Option<Vec<BTreeMap<String, String>>>,
);

/// How a project is asked for the Ops Agent's metrics now; a "first" ask is kept.
fn ops_agent_ask_for(
    project_id: &str,
    agent_projects: &HashSet<String>,
    asked_at: &mut Map<String, Value>,
    resource_types: &HashSet<String>,
    now: DateTime<Utc>,
) -> OpsAgentAsk {
    let ask = gcp_catalog::ops_agent_ask(
        agent_projects.contains(project_id),
        asked_at.get(project_id).and_then(Value::as_str),
        gcp_catalog::has_ops_agent_resources(resource_types),
        now,
    );
    if ask == OpsAgentAsk::First {
        asked_at.insert(project_id.to_string(), json!(iso(now)));
    }
    ask
}

/// The read state's per-project times of one field, as an object.
fn times_of<'a>(state: &'a Map<String, Value>, field: &str) -> Option<&'a Map<String, Value>> {
    state.get(field).and_then(Value::as_object)
}

type SplitAskEntry = (String, AddedAsk, String);
type FoundByType = HashMap<String, Vec<BTreeMap<String, String>>>;
type ReadWholeSplit = (String, super::gcp_split::SplitRead, Vec<TimeSeries>);

struct GcpSplitLearningState {
    split_values: BTreeMap<String, Learned>,
    learned_now: HashSet<String>,
    unranked: BTreeMap<String, Unranked>,
}

async fn learn_gcp_split_values(
    monitoring: &Monitoring<'_>,
    split_asks: &[SplitAskEntry],
    state: &Map<String, Value>,
    window_end: DateTime<Utc>,
    now: DateTime<Utc>,
    warnings: &mut Vec<String>,
) -> GcpSplitLearningState {
    let mut split_values: BTreeMap<String, Learned> = BTreeMap::new();
    let mut learned_now: HashSet<String> = HashSet::new();
    let kept_values = state.get("gcpSplitValues").and_then(Value::as_object);
    for (_, _, key) in split_asks {
        if let Some(learned) = kept_values
            .and_then(|kept| kept.get(key))
            .and_then(Learned::read)
        {
            split_values.insert(key.clone(), learned);
        }
    }
    let mut learnings: Vec<Learning> = Vec::new();
    for (project_id, ask, key) in split_asks {
        if is_learn_due(split_values.get(key), now) {
            learnings.push((project_id.clone(), ask.clone(), key.clone(), None));
            continue;
        }
        for batch in plan_resource_batches(
            &ask.metric.metric_type,
            &ask.resource_type,
            &resources_to_learn(split_values.get(key)),
        ) {
            learnings.push((
                project_id.clone(),
                AddedAsk {
                    resource_labels: batch.labels,
                    resource_label_in: batch.label_in,
                    resources: Some(batch.resources.clone()),
                    ..ask.clone()
                },
                key.clone(),
                Some(batch.resources),
            ));
        }
    }
    let mut unranked: BTreeMap<String, Unranked> = state
        .get("gcpSplitUnranked")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| Some((key.clone(), Unranked::read(value)?)))
        .collect();
    let calls: Vec<_> = learnings
        .iter()
        .map(|(project_id, ask, _, _)| {
            monitoring.learn_split(project_id, ask, window_end, now, &unranked)
        })
        .collect();
    let outcomes: Vec<_> = stream::iter(calls).buffered(CONCURRENCY).collect().await;
    let mut warned_splits: HashSet<String> = HashSet::new();
    for ((_, ask, key, new_resources), (outcome, update)) in learnings.iter().zip(outcomes) {
        match update {
            Some((rank, Some(entry))) => {
                unranked.insert(rank, entry);
            }
            Some((rank, None)) => {
                unranked.remove(&rank);
            }
            None => {}
        }
        let label = ask
            .split
            .as_ref()
            .map(|split| split.label.as_str())
            .unwrap_or("");
        let warning = match outcome {
            Ok(learned) => {
                let via_list = learned.via == "list";
                match new_resources {
                    None => {
                        split_values.insert(key.clone(), learned);
                        learned_now.insert(key.clone());
                    }
                    Some(resources) => {
                        if let Some(known) = split_values.get(key) {
                            let merged = add_resources_learned(known, resources, &learned);
                            split_values.insert(key.clone(), merged);
                        }
                    }
                }
                (via_list && new_resources.is_none()).then(|| format!(
                    "Cloud Monitoring could not rank the values of {} by {label} with PromQL, so its busiest values were learned from all of them this hour.",
                    ask.metric.metric_type
                ))
            }
            Err(ReadError::BudgetSpent) => None,
            Err(ReadError::Cloud(error)) => Some(format!(
                "Could not learn which values of {} by {label} to read{}: {}",
                ask.metric.metric_type,
                if split_values.contains_key(key) {
                    ", so the last ones learned were read"
                } else {
                    ""
                },
                error.message
            )),
        };
        if let Some(warning) = warning {
            if warned_splits.insert(key.clone()) {
                warnings.push(warning);
            }
        }
    }
    GcpSplitLearningState {
        split_values,
        learned_now,
        unranked,
    }
}

async fn run_gcp_metric_passes(
    monitoring: &Monitoring<'_>,
    window: &MetricWindow,
    mut next: Vec<Ask>,
    types_by_project: &mut HashMap<String, HashSet<String>>,
    agent_projects: &mut HashSet<String>,
    ops_agent_asked_at: &mut Map<String, Value>,
    now: DateTime<Utc>,
) -> Vec<Vec<Asked>> {
    let mut asked_by_project: HashMap<String, HashSet<String>> = HashMap::new();
    let mut passes: Vec<Vec<Asked>> = Vec::new();
    while !next.is_empty() && passes.len() < MAX_READ_PASSES {
        for asked in next.iter().filter(|asked| asked.added.is_none()) {
            asked_by_project
                .entry(asked.project_id.clone())
                .or_default()
                .insert(asked.metric.stored_name.clone());
        }
        let calls: Vec<_> = next
            .iter()
            .map(|asked| {
                monitoring.list_time_series(
                    &asked.project_id,
                    &asked.metric,
                    window,
                    asked.added.as_ref(),
                )
            })
            .collect();
        let outcomes: Vec<Result<Vec<TimeSeries>, ReadError>> =
            stream::iter(calls).buffered(CONCURRENCY).collect().await;
        let mut found: BTreeMap<String, (HashSet<String>, bool)> = BTreeMap::new();
        for (asked, outcome) in next.iter().zip(&outcomes) {
            let (project_id, metric) = (&asked.project_id, &asked.metric);
            let Ok(series) = outcome else {
                continue;
            };
            if series.is_empty() {
                continue;
            }
            let what = found.entry(project_id.clone()).or_default();
            for entry in series {
                if gcp_catalog::is_known_resource_type(&entry.resource_type)
                    && !types_by_project
                        .get(project_id)
                        .is_some_and(|types| types.contains(&entry.resource_type))
                {
                    what.0.insert(entry.resource_type.clone());
                }
            }
            if metric.is_ops_agent() && !agent_projects.contains(project_id) {
                what.1 = true;
            }
        }
        passes.push(next.into_iter().zip(outcomes).collect());
        next = Vec::new();
        for (project_id, (types, is_agent)) in found {
            types_by_project
                .entry(project_id.clone())
                .or_default()
                .extend(types.iter().cloned());
            if is_agent {
                agent_projects.insert(project_id.clone());
            }
            let ops_agent = if is_agent {
                OpsAgentAsk::All
            } else if gcp_catalog::has_ops_agent_resources(&types) {
                ops_agent_ask_for(&project_id, agent_projects, ops_agent_asked_at, &types, now)
            } else {
                OpsAgentAsk::None
            };
            for metric in gcp_catalog::metrics_to_ask(
                &types,
                Some(asked_by_project.get(&project_id).unwrap_or(&HashSet::new())),
                ops_agent,
            ) {
                next.push(Ask::of(&project_id, metric));
            }
        }
    }
    passes
}

struct GcpReadCollector<'a> {
    service_name: &'a str,
    connection_id: &'a str,
    now: DateTime<Utc>,
    seen_by_project: &'a mut BTreeMap<String, Map<String, Value>>,
    ops_agent_seen: &'a mut Map<String, Value>,
    resources: &'a mut Vec<DiscoveredResource>,
    found_resources: &'a mut HashSet<String>,
    groups: &'a mut Groups,
    reported: &'a mut HashSet<String>,
    /// The projects that gave an answer.
    accounts_read: &'a mut BTreeSet<String>,
    warnings: &'a mut Vec<String>,
}

fn fold_gcp_metric_passes(
    passes: Vec<Vec<Asked>>,
    out: &mut GcpReadCollector<'_>,
) -> Result<(FoundByType, Vec<ReadWholeSplit>), CloudError> {
    let mut succeeded = 0usize;
    let mut failed_metrics = 0usize;
    let mut first_error: Option<CloudError> = None;
    let mut found_by_type: FoundByType = HashMap::new();
    let mut read_whole: Vec<ReadWholeSplit> = Vec::new();
    for (asked, outcome) in passes.into_iter().flatten() {
        let Ask {
            project_id,
            metric,
            added,
        } = asked;
        let metric = &metric;
        let series = match outcome.map(|series| {
            let Some(split) = added.as_ref().and_then(|added| added.split.clone()) else {
                return series;
            };
            if let Some(key) = added
                .as_ref()
                .filter(|added| added.metric_label_in.is_none())
                .and_then(|added| added.split_learn_key.clone())
            {
                read_whole.push((key, split, series.clone()));
            }
            cap_split_series(series)
        }) {
            Ok(series) => series,
            Err(ReadError::BudgetSpent) => continue,
            Err(ReadError::Cloud(error)) => {
                if matches!(
                    error.kind,
                    FailureKind::Authentication | FailureKind::Settings
                ) {
                    return Err(error);
                }
                failed_metrics += 1;
                first_error.get_or_insert(error);
                continue;
            }
        };
        succeeded += 1;
        out.accounts_read.insert(project_id.clone());
        if added.is_none() {
            for entry in &series {
                found_by_type
                    .entry(format!("{project_id}\n{}", entry.resource_type))
                    .or_default()
                    .push(entry.resource_labels.clone());
            }
        }
        for entry in &series {
            if gcp_catalog::is_known_resource_type(&entry.resource_type) {
                out.seen_by_project
                    .entry(project_id.clone())
                    .or_default()
                    .insert(entry.resource_type.clone(), json!(iso(out.now)));
            }
        }
        if metric.is_ops_agent() && !series.is_empty() {
            out.ops_agent_seen
                .insert(project_id.clone(), json!(iso(out.now)));
        }
        for entry in &series {
            let Some(resource) = resolve_series(entry) else {
                continue;
            };
            let identifier = resource.identifier();
            out.reported.insert(identifier.clone());
            out.groups.add(
                &identifier,
                || resource_attributes(out.service_name, out.connection_id, entry),
                metric,
                entry,
            );
            if out.found_resources.insert(identifier) {
                out.resources.push(DiscoveredResource {
                    resource,
                    display_name: (!entry.metadata_name.is_empty())
                        .then(|| entry.metadata_name.clone()),
                });
            }
        }
    }
    match first_error {
        Some(error) if succeeded == 0 => return Err(error),
        Some(error) => out.warnings.push(format!(
            "Could not read {failed_metrics} metrics this time: {}",
            error.message
        )),
        None => {}
    }
    Ok((found_by_type, read_whole))
}

fn persist_gcp_split_learnings(
    split_asks: &[SplitAskEntry],
    mut split_state: GcpSplitLearningState,
    found_by_type: &FoundByType,
    read_whole: &[ReadWholeSplit],
    state: &mut Map<String, Value>,
) {
    for (key, split, series) in read_whole {
        if let Some(updated) = split_state
            .split_values
            .get(key)
            .and_then(|learned| learn_from_read(learned, series, split))
        {
            split_state.split_values.insert(key.clone(), updated);
        }
    }
    for (project_id, ask, key) in split_asks {
        let (Some(learned), None, Some(split)) = (
            split_state.split_values.get(key).cloned(),
            &ask.resources,
            ask.split.as_ref(),
        ) else {
            continue;
        };
        let found = found_by_type
            .get(&format!("{project_id}\n{}", ask.resource_type))
            .cloned()
            .unwrap_or_default();
        if split_state.learned_now.contains(key) {
            let checked = resources_checked(&learned, split, &found);
            if !checked.is_empty() {
                split_state
                    .split_values
                    .insert(key.clone(), Learned { checked, ..learned });
            }
            continue;
        }
        let unseen = resources_unseen(&learned, split, &found);
        if !unseen.is_empty() {
            let mut pending = learned.pending.clone();
            pending.extend(unseen);
            split_state
                .split_values
                .insert(key.clone(), Learned { pending, ..learned });
        }
    }
    let mut kept_values = Map::new();
    let mut kept_unranked = Map::new();
    for (project_id, ask, key) in split_asks {
        if let Some(learned) = split_state.split_values.get(key) {
            kept_values.insert(key.clone(), learned.to_json());
        }
        if let Some(split) = &ask.split {
            let rank = rank_key(
                project_id,
                &ask.metric.metric_type,
                &ask.metric.aligner,
                &split.label,
            );
            if let Some(entry) = split_state.unranked.get(&rank) {
                kept_unranked.insert(rank, entry.to_json());
            }
        }
    }
    state.insert("gcpSplitValues".to_string(), Value::Object(kept_values));
    if kept_unranked.is_empty() {
        state.remove("gcpSplitUnranked");
    } else {
        state.insert("gcpSplitUnranked".to_string(), Value::Object(kept_unranked));
    }
}

/// Reads a Google Cloud connection's projects (`GcpCloudConnector.read`): their resources'
/// key metrics since the last read, from Cloud Monitoring. A refused credential, a setting to
/// change, or no metric read at all fails the read; anything else is a warning.
pub async fn read_projects(ask: GcpReadAsk<'_>) -> Result<CloudReadResult, CloudError> {
    let GcpReadAsk {
        clouds,
        settings,
        state,
        service_name,
        connection_id,
        now,
        budget,
        added_metrics,
    } = ask;
    let mut state = state.clone();
    let mut warnings: Vec<String> = Vec::new();
    let key = read_key(settings)?;
    let projects = match resolve_projects(clouds, settings, &key, &mut state, now, budget).await {
        Ok(projects) => projects,
        Err(ReadError::BudgetSpent) => named_projects(settings),
        Err(ReadError::Cloud(error)) => return Err(error),
    };
    let token = match sign_in(clouds, settings, &key).await {
        Ok(token) => token,
        Err(ReadError::Cloud(error)) => return Err(error),
        Err(ReadError::BudgetSpent) => {
            return Ok(CloudReadResult {
                accounts: projects,
                warnings: vec![GCP_BUDGET_SPENT_WARNING.to_string()],
                complete: false,
                next_state: state,
                ..CloudReadResult::default()
            })
        }
    };
    let monitoring = Monitoring {
        clouds,
        token: &token,
        budget,
    };

    let period = gcp_catalog::alignment_period_seconds();
    let mut cursors: Map<String, Value> = times_of(&state, "cursors").cloned().unwrap_or_default();
    let policy = metric_window_policy(period, GCP_METRIC_DELAY_MS, None);
    let window = metric_window(
        &policy,
        cursors.get(&period.to_string()).and_then(Value::as_str),
        now,
    );

    let previous_seen = times_of(&state, "gcpResourceTypesSeen");
    let mut seen_by_project: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    let mut project_ids: Vec<String> = projects.clone();
    for project_id in previous_seen.map(|seen| seen.keys()).into_iter().flatten() {
        if !project_ids.contains(project_id) {
            project_ids.push(project_id.clone());
        }
    }
    for project_id in &project_ids {
        let kept_of = previous_seen
            .and_then(|seen| seen.get(project_id))
            .and_then(Value::as_object);
        let kept: Map<String, Value> = gcp_catalog::seen_resource_types(kept_of, now)
            .into_iter()
            .filter_map(|resource_type| {
                let at = kept_of?.get(&resource_type)?.clone();
                Some((resource_type, at))
            })
            .collect();
        if !kept.is_empty() || projects.contains(project_id) {
            seen_by_project.insert(project_id.clone(), kept);
        }
    }

    let mut ops_agent_seen: Map<String, Value> = times_of(&state, "gcpOpsAgentSeen")
        .map(|seen| {
            seen.iter()
                .filter(|(_, at)| {
                    !gcp_catalog::is_older_than(at.as_str(), gcp_catalog::OPS_AGENT_SEEN, now)
                })
                .map(|(project, at)| (project.clone(), at.clone()))
                .collect()
        })
        .unwrap_or_default();
    let mut ops_agent_asked_at: Map<String, Value> = times_of(&state, "gcpOpsAgentAskedAt")
        .map(|asked| {
            asked
                .iter()
                .filter(|(project, at)| {
                    projects.contains(project)
                        && !gcp_catalog::is_older_than(
                            at.as_str(),
                            gcp_catalog::OPS_AGENT_ASK_EVERY,
                            now,
                        )
                })
                .map(|(project, at)| (project.clone(), at.clone()))
                .collect()
        })
        .unwrap_or_default();

    let mut resources: Vec<DiscoveredResource> = Vec::new();
    let mut found_resources: HashSet<String> = HashSet::new();
    let mut groups = Groups::default();
    let mut reported: HashSet<String> = HashSet::new();
    let mut accounts_read: BTreeSet<String> = BTreeSet::new();
    if let Some(window) = window {
        let mut types_by_project: HashMap<String, HashSet<String>> = projects
            .iter()
            .map(|project_id| {
                let types = seen_by_project
                    .get(project_id)
                    .map(|seen| seen.keys().cloned().collect())
                    .unwrap_or_default();
                (project_id.clone(), types)
            })
            .collect();
        let mut agent_projects: HashSet<String> = ops_agent_seen.keys().cloned().collect();

        // 1. Every resource type's first metric, the others of the types each project has, and
        // the Ops Agent's where a VM runs it.
        let mut next: Vec<Ask> = Vec::new();
        let mut split_asks: Vec<SplitAskEntry> = Vec::new();
        for project_id in &projects {
            let types = types_by_project
                .get(project_id)
                .cloned()
                .unwrap_or_default();
            let ops_agent = ops_agent_ask_for(
                project_id,
                &agent_projects,
                &mut ops_agent_asked_at,
                &types,
                now,
            );
            for metric in gcp_catalog::metrics_to_ask(&types, None, ops_agent) {
                next.push(Ask::of(project_id, metric));
            }
            for added in added_metrics_to_ask(added_metrics, project_id, &types) {
                if added.split.is_some() {
                    let key = learn_key(project_id, &added);
                    split_asks.push((project_id.clone(), added, key));
                    continue;
                }
                next.push(Ask {
                    project_id: project_id.clone(),
                    metric: added.metric.clone(),
                    added: Some(added),
                });
            }
        }

        let split_state = learn_gcp_split_values(
            &monitoring,
            &split_asks,
            &state,
            window.end,
            now,
            &mut warnings,
        )
        .await;
        for (project_id, ask, key) in &split_asks {
            let Some(learned) = split_state.split_values.get(key) else {
                continue;
            };
            for planned in plan_split_reads(ask, learned) {
                next.push(Ask {
                    project_id: project_id.clone(),
                    metric: planned.metric.clone(),
                    added: Some(AddedAsk {
                        split_learn_key: Some(key.clone()),
                        ..planned
                    }),
                });
            }
        }

        // 2. What a pass found for the first time, asked whole in a pass of its own.
        let passes = run_gcp_metric_passes(
            &monitoring,
            &window,
            next,
            &mut types_by_project,
            &mut agent_projects,
            &mut ops_agent_asked_at,
            now,
        )
        .await;

        // 3. What each answer brings: the types each project has, its Ops Agent, the resources
        // and their metrics.
        let mut collector = GcpReadCollector {
            service_name,
            connection_id,
            now,
            seen_by_project: &mut seen_by_project,
            ops_agent_seen: &mut ops_agent_seen,
            resources: &mut resources,
            found_resources: &mut found_resources,
            groups: &mut groups,
            reported: &mut reported,
            accounts_read: &mut accounts_read,
            warnings: &mut warnings,
        };
        let (found_by_type, read_whole) = fold_gcp_metric_passes(passes, &mut collector)?;
        persist_gcp_split_learnings(
            &split_asks,
            split_state,
            &found_by_type,
            &read_whole,
            &mut state,
        );
        if !budget.is_spent() {
            cursors.insert(period.to_string(), json!(iso(window.end)));
        }
    }

    let spent = budget.is_spent();
    state.insert("cursors".to_string(), Value::Object(cursors));
    state.insert("accounts".to_string(), json!(projects));
    state.insert("inventoryAt".to_string(), json!(iso(now)));
    state.insert(
        "gcpResourceTypesSeen".to_string(),
        Value::Object(
            seen_by_project
                .into_iter()
                .map(|(project_id, seen)| (project_id, Value::Object(seen)))
                .collect(),
        ),
    );
    state.insert("gcpOpsAgentSeen".to_string(), Value::Object(ops_agent_seen));
    if !spent {
        state.insert(
            "gcpOpsAgentAskedAt".to_string(),
            Value::Object(ops_agent_asked_at),
        );
    }
    if is_organization(settings) {
        let total = state
            .get("organizationAccountCount")
            .and_then(Value::as_u64)
            .and_then(|count| usize::try_from(count).ok())
            .filter(|count| *count > 0)
            .unwrap_or(projects.len());
        if let Some(warning) = organization_limit_warning(total, "projects") {
            warnings.insert(0, warning);
        }
    }
    let groups = if spent {
        Vec::new()
    } else {
        groups.into_groups()
    };
    if spent {
        warnings.push(GCP_BUDGET_SPENT_WARNING.to_string());
        reported.clear();
        accounts_read.clear();
    }
    Ok(CloudReadResult {
        accounts: projects,
        accounts_read: accounts_read.into_iter().collect(),
        resources,
        completely_listed_accounts: Vec::new(),
        payloads: build_metrics_payloads(&groups),
        points_written: count_points(&groups),
        reported,
        request_count: budget.used(),
        warnings,
        complete: !spent,
        next_state: state,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_parity::CloudAddedMetric;
    use crate::cloud_savings::aws::AwsKeys;
    use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
    use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
    use axum::extract::{Path, Query};
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::Router;
    use base64::Engine as _;
    use std::collections::HashMap;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    fn metric(stored_name: &str) -> GcpReadMetric {
        gcp_catalog::read_metrics()
            .iter()
            .find(|metric| metric.stored_name == stored_name)
            .cloned()
            .unwrap_or_else(|| GcpReadMetric {
                metric_type: stored_name.to_string(),
                aligner: "ALIGN_MEAN".to_string(),
                unit: "1".to_string(),
                group: "compute".to_string(),
                read_as: None,
                metric_labels: BTreeMap::new(),
                reported_by: None,
                stored_name: stored_name.to_string(),
                resource_types: vec!["gce_instance".to_string()],
                is_retired: false,
            })
    }

    #[test]
    fn a_filter_names_the_metric_and_its_labels_in_order() {
        let mut custom = metric("custom.googleapis.com/demo/metric");
        custom.metric_labels = [("env".to_string(), "prod".to_string())]
            .into_iter()
            .collect();
        assert!(build_filter(&custom).contains("custom.googleapis.com/demo/metric"));
        let mut memory = metric("agent.googleapis.com/memory/percent_used");
        memory.metric_labels = [
            ("state".to_string(), "used".to_string()),
            ("device".to_string(), "sda".to_string()),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            build_filter(&memory),
            "metric.type=\"agent.googleapis.com/memory/percent_used\" AND metric.labels.device=\"sda\" AND metric.labels.state=\"used\""
        );
    }

    #[test]
    fn series_are_read_with_their_points_oldest_first() {
        let cpu = metric("compute.googleapis.com/instance/cpu/utilization");
        let answer = json!({ "timeSeries": [
            {
                "metric": { "type": "compute.googleapis.com/instance/cpu/utilization", "labels": { "instance_name": "web-1" } },
                "resource": { "type": "gce_instance", "labels": { "project_id": "shop-prod", "instance_id": "123", "zone": "europe-west1-b" } },
                "metadata": { "systemLabels": { "name": "web-1" } },
                "points": [
                    { "interval": { "endTime": "2026-12-18T10:02:00Z" }, "value": { "doubleValue": 0.5 } },
                    { "interval": { "endTime": "2026-12-18T10:01:00Z" }, "value": { "int64Value": "3" } },
                    { "interval": { "endTime": "2026-12-18T10:03:00Z" }, "value": { "boolValue": true } }
                ]
            },
            { "resource": { "type": "gce_instance" }, "points": [] },
            { "points": [{ "interval": { "endTime": "2026-12-18T10:01:00Z" }, "value": { "doubleValue": 1.0 } }] }
        ]});
        let series = read_series(&answer, &cpu);
        assert_eq!(series.len(), 1);
        let first = &series[0];
        assert_eq!(first.metadata_name, "web-1");
        assert_eq!(
            first
                .points
                .iter()
                .map(|point| point.value)
                .collect::<Vec<_>>(),
            vec![3.0, 0.5]
        );
        assert_eq!(
            first.resource_labels.get("zone").map(String::as_str),
            Some("europe-west1-b")
        );
        let resource = resolve_series(first);
        assert_eq!(
            resource
                .as_ref()
                .map(|resource| resource.account_id.as_str()),
            Some("shop-prod")
        );
    }

    #[test]
    fn a_distribution_is_read_for_its_count() {
        let mut sizes = metric("pubsub.googleapis.com/topic/message_sizes_count");
        sizes.read_as = Some("count".to_string());
        let answer = json!({ "timeSeries": [{
            "resource": { "type": "pubsub_topic", "labels": { "topic_id": "orders" } },
            "points": [
                { "interval": { "endTime": "2026-12-18T10:01:00Z" }, "value": { "distributionValue": { "count": "7" } } },
                { "interval": { "endTime": "2026-12-18T10:02:00Z" }, "value": { "distributionValue": {} } },
                { "interval": { "endTime": "2026-12-18T10:03:00Z" }, "value": { "doubleValue": 2.0 } }
            ]
        }]});
        let series = read_series(&answer, &sizes);
        assert_eq!(
            series[0]
                .points
                .iter()
                .map(|point| point.value)
                .collect::<Vec<_>>(),
            vec![7.0, 0.0]
        );
    }

    #[test]
    fn a_disabled_api_is_said_in_nodes_words() {
        let mut error = CloudError::settings(format!(
            "Google Cloud x request failed with HTTP 403: Cloud Monitoring API has not been used. Turn it on for the project: gcloud services enable {MONITORING_API}"
        ));
        error.status = Some(403);
        assert!(monitoring_error(error)
            .message
            .ends_with("Turn on the Cloud Monitoring API for the project: gcloud services enable monitoring.googleapis.com"));
        assert!(is_project_id("shop-prod"));
        assert!(!is_project_id("Shop"));
        assert!(!is_project_id("shop-"));
    }

    #[tokio::test]
    async fn gcp_read_projects_reads_time_series_ops_agent_and_split_learnings_against_local_axum(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
        let der: Pkcs8V1Der<'_> = key.as_der()?;
        let b64 = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
        let pem = format!("-----BEGIN PRIVATE KEY-----\n{b64}\n-----END PRIVATE KEY-----\n");
        let sa = json!({
            "type": "service_account",
            "project_id": "shop-prod",
            "private_key_id": "kid-gcp-read-1",
            "private_key": pem,
            "client_email": "reader@shop-prod.iam.gserviceaccount.com",
            "token_uri": "https://oauth2.googleapis.com/token"
        })
        .to_string();

        let app = Router::new().route(
            "/{*rest}",
            post(|| async move {
                (
                    StatusCode::OK,
                    json!({"access_token": "gcp-read-tok", "expires_in": 3600}).to_string(),
                )
            })
            .get(
                |Path(rest): Path<String>, Query(q): Query<HashMap<String, String>>| async move {
                    if rest.contains("timeSeries") {
                        let filter = q.get("filter").map(String::as_str).unwrap_or("");
                        if filter.contains("compute.googleapis.com/instance/cpu/utilization") {
                            return (
                                StatusCode::OK,
                                json!({
                                    "timeSeries": [{
                                        "metric": { "type": "compute.googleapis.com/instance/cpu/utilization" },
                                        "resource": {
                                            "type": "gce_instance",
                                            "labels": {
                                                "project_id": "shop-prod",
                                                "instance_id": "1001",
                                                "zone": "us-central1-a"
                                            }
                                        },
                                        "metadata": { "systemLabels": { "name": "api-vm-1" } },
                                        "points": [{
                                            "interval": { "endTime": "2026-12-18T10:00:00Z" },
                                            "value": { "doubleValue": 0.42 }
                                        }]
                                    }]
                                })
                                .to_string(),
                            );
                        }
                        if filter.contains("agent.googleapis.com/memory/percent_used") {
                            return (
                                StatusCode::OK,
                                json!({
                                    "timeSeries": [{
                                        "metric": {
                                            "type": "agent.googleapis.com/memory/percent_used",
                                            "labels": { "state": "used" }
                                        },
                                        "resource": {
                                            "type": "gce_instance",
                                            "labels": {
                                                "project_id": "shop-prod",
                                                "instance_id": "1001",
                                                "zone": "us-central1-a"
                                            }
                                        },
                                        "points": [{
                                            "interval": { "endTime": "2026-12-18T10:00:00Z" },
                                            "value": { "doubleValue": 65.0 }
                                        }]
                                    }]
                                })
                                .to_string(),
                            );
                        }
                        if filter.contains("custom.googleapis.com/http/requests") {
                            return (
                                StatusCode::OK,
                                json!({
                                    "timeSeries": [{
                                        "metric": {
                                            "type": "custom.googleapis.com/http/requests",
                                            "labels": { "route": "/health" }
                                        },
                                        "resource": {
                                            "type": "gce_instance",
                                            "labels": {
                                                "project_id": "shop-prod",
                                                "instance_id": "1001",
                                                "zone": "us-central1-a"
                                            }
                                        },
                                        "points": [{
                                            "interval": { "endTime": "2026-12-18T10:00:00Z" },
                                            "value": { "int64Value": "12" }
                                        }]
                                    }]
                                })
                                .to_string(),
                            );
                        }
                        return (StatusCode::OK, json!({ "timeSeries": [] }).to_string());
                    }
                    (StatusCode::OK, json!({}).to_string())
                },
            ),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let clouds = Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "k".into(),
                secret_access_key: "s".into(),
                session_token: None,
            },
        )?;
        let settings = ConnectionSettings {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            provider: "gcp".into(),
            config: Map::from_iter([("projectId".into(), json!("shop-prod"))]),
            secrets: Map::from_iter([("serviceAccountJson".into(), json!(sa))]),
        };
        let added = vec![CloudAddedMetric {
            key: "k-gcp-split".into(),
            provider: "gcp".into(),
            scope: "type".into(),
            resource_type: "gce_instance".into(),
            cloud_resource_id: None,
            azure_resource_id: None,
            account_id: Some("shop-prod".into()),
            region: None,
            dimensions: None,
            resource_labels: None,
            namespace: None,
            name: "custom.googleapis.com/http/requests".into(),
            aggregation: "ALIGN_MEAN".into(),
            grain: None,
            unit: "1".into(),
            split_by: Some("route".into()),
            resource_label_keys: None,
            added_at: "2026-12-01T00:00:00Z".into(),
            added_by_user_id: None,
        }];
        let now = DateTime::parse_from_rfc3339("2026-12-18T10:05:00Z")?.with_timezone(&Utc);
        let budget = ReadBudget::new(400, std::time::Duration::from_secs(10));
        let initial_state = Map::from_iter([(
            "gcpResourceTypesSeen".to_string(),
            json!({ "shop-prod": { "gce_instance": "2026-12-18T10:00:00Z" } }),
        )]);
        let res = read_projects(GcpReadAsk {
            clouds: &clouds,
            settings: &settings,
            state: &initial_state,
            service_name: "gcp-prod",
            connection_id: "conn-1",
            now,
            budget: &budget,
            added_metrics: &added,
        })
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert!(!res.reported.is_empty());
        assert!(res.points_written >= 2);
        assert!(res.next_state.contains_key("gcpOpsAgentSeen"));
        assert!(res.next_state.contains_key("gcpSplitValues"));

        // Zero-budget read_projects hits ReadError::BudgetSpent at sign_in/resolve_projects
        let empty_budget = ReadBudget::new(0, std::time::Duration::from_secs(10));
        let spent = read_projects(GcpReadAsk {
            clouds: &clouds,
            settings: &settings,
            state: &initial_state,
            service_name: "gcp-prod",
            connection_id: "conn-1",
            now,
            budget: &empty_budget,
            added_metrics: &added,
        })
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert!(!spent.complete);
        assert!(spent.warnings.iter().any(|w| w == GCP_BUDGET_SPENT_WARNING));

        // Dead server with fresh connection_id exercises sign_in ReadError::Cloud return (line 1131)
        let dead_clouds = Clouds::local(
            "http://127.0.0.1:1",
            AwsKeys {
                access_key_id: "k".into(),
                secret_access_key: "s".into(),
                session_token: None,
            },
        )?;
        let fresh_settings = ConnectionSettings {
            connection_id: Uuid::new_v4(),
            ..settings.clone()
        };
        assert!(read_projects(GcpReadAsk {
            clouds: &dead_clouds,
            settings: &fresh_settings,
            state: &initial_state,
            service_name: "gcp-dead",
            connection_id: "conn-dead",
            now,
            budget: &budget,
            added_metrics: &added,
        })
        .await
        .is_err());
        Ok(())
    }

    #[tokio::test]
    async fn gcp_read_coverage_push_promql_unranked_404_org_warning_and_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
        let der: Pkcs8V1Der<'static> = key.as_der()?;
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            base64::engine::general_purpose::STANDARD.encode(der.as_ref())
        );
        let sa = json!({
            "client_email": "reader@shop-prod.iam.gserviceaccount.com",
            "private_key": pem
        })
        .to_string();

        // Local mock covering: PromQL rank refusal (400 -> gcpSplitUnranked fallback to list_time_series_over),
        // PromQL vector hit, 404 metric descriptor skip, partial 500 metric warning, nextPageToken pagination,
        // and multi-pass resource type + Ops Agent discovery
        let page_hit = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let page_hit_srv = std::sync::Arc::clone(&page_hit);
        let app = Router::new().route(
            "/{*rest}",
            post(|Path(rest): Path<String>, body: String| async move {
                if rest.contains("api/v1/query") {
                    if body.contains("unranked_metric") {
                        return (
                            StatusCode::BAD_REQUEST,
                            json!({"error": {"message": "invalid PromQL expression"}}).to_string(),
                        );
                    }
                    return (
                        StatusCode::OK,
                        json!({
                            "status": "success",
                            "data": {
                                "resultType": "vector",
                                "result": [{
                                    "metric": {
                                        "route": "/api/v1",
                                        "instance_id": "1001",
                                        "zone": "us-central1-a"
                                    },
                                    "value": [1766052000, "42"]
                                }]
                            }
                        })
                        .to_string(),
                    );
                }
                (
                    StatusCode::OK,
                    json!({ "access_token": "gcp-tok-2", "expires_in": 3600 }).to_string(),
                )
            })
            .get(
                move |Path(rest): Path<String>, Query(q): Query<HashMap<String, String>>| {
                    let page_hit_srv = std::sync::Arc::clone(&page_hit_srv);
                    async move {
                        if rest.contains("timeSeries") {
                            let filter = q.get("filter").map(String::as_str).unwrap_or("");
                            if filter.contains("compute.googleapis.com/instance/cpu/utilization") {
                                if !q.contains_key("pageToken")
                                    && !page_hit_srv.swap(true, std::sync::atomic::Ordering::SeqCst)
                                {
                                    return (
                                        StatusCode::OK,
                                        json!({
                                            "timeSeries": [{
                                                "metric": {
                                                    "type": "compute.googleapis.com/instance/cpu/utilization",
                                                    "labels": { "instance_name": "vm-alpha" }
                                                },
                                                "resource": {
                                                    "type": "gce_instance",
                                                    "labels": {
                                                        "project_id": "shop-prod",
                                                        "instance_id": "1001",
                                                        "zone": "us-central1-a"
                                                    }
                                                },
                                                "metadata": {
                                                    "systemLabels": { "name": "vm-alpha" }
                                                },
                                                "points": [{
                                                    "interval": { "endTime": "2026-12-18T10:00:00Z" },
                                                    "value": { "doubleValue": 0.42 }
                                                }]
                                            }],
                                            "nextPageToken": "page-2"
                                        })
                                        .to_string(),
                                    );
                                }
                                return (
                                    StatusCode::OK,
                                    json!({
                                        "timeSeries": [{
                                            "metric": {
                                                "type": "compute.googleapis.com/instance/cpu/utilization",
                                                "labels": { "instance_name": "vm-beta" }
                                            },
                                            "resource": {
                                                "type": "gce_instance",
                                                "labels": {
                                                    "project_id": "shop-prod",
                                                    "instance_id": "1002",
                                                    "zone": "us-central1-a"
                                                }
                                            },
                                            "points": [{
                                                "interval": { "endTime": "2026-12-18T10:00:00Z" },
                                                "value": { "doubleValue": 0.55 }
                                            }]
                                        }]
                                    })
                                    .to_string(),
                                );
                            }
                            if filter.contains("compute.googleapis.com/instance/network/received_bytes_count") {
                                // 404 metric descriptor not found -> treated as empty
                                return (
                                    StatusCode::NOT_FOUND,
                                    json!({"error": {"message": "Cannot find metric"}}).to_string(),
                                );
                            }
                            if filter.contains("compute.googleapis.com/instance/disk/read_bytes_count") {
                                // 500 -> recorded as warning (not fatal since other metrics succeeded)
                                return (
                                    StatusCode::INTERNAL_SERVER_ERROR,
                                    json!({"error": {"message": "backend transient"}}).to_string(),
                                );
                            }
                            if filter.contains("custom.googleapis.com/unranked_metric") {
                                return (
                                    StatusCode::OK,
                                    json!({
                                        "timeSeries": [{
                                            "metric": {
                                                "type": "custom.googleapis.com/unranked_metric",
                                                "labels": { "code": "200" }
                                            },
                                            "resource": {
                                                "type": "gce_instance",
                                                "labels": {
                                                    "project_id": "shop-prod",
                                                    "instance_id": "1001",
                                                    "zone": "us-central1-a"
                                                }
                                            },
                                            "points": [{
                                                "interval": { "endTime": "2026-12-18T10:00:00Z" },
                                                "value": { "int64Value": "7" }
                                            }]
                                        }]
                                    })
                                    .to_string(),
                                );
                            }
                            if filter.contains("custom.googleapis.com/ranked_metric") {
                                return (
                                    StatusCode::OK,
                                    json!({
                                        "timeSeries": [{
                                            "metric": {
                                                "type": "custom.googleapis.com/ranked_metric",
                                                "labels": { "route": "/api/v1" }
                                            },
                                            "resource": {
                                                "type": "gce_instance",
                                                "labels": {
                                                    "project_id": "shop-prod",
                                                    "instance_id": "1001",
                                                    "zone": "us-central1-a"
                                                }
                                            },
                                            "points": [{
                                                "interval": { "endTime": "2026-12-18T10:00:00Z" },
                                                "value": { "int64Value": "15" }
                                            }]
                                        }]
                                    })
                                    .to_string(),
                                );
                            }
                            return (StatusCode::OK, json!({ "timeSeries": [] }).to_string());
                        }
                        (StatusCode::OK, json!({}).to_string())
                    }
                },
            ),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let clouds = Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "k".into(),
                secret_access_key: "s".into(),
                session_token: None,
            },
        )?;
        let now = DateTime::parse_from_rfc3339("2026-12-18T10:05:00Z")?.with_timezone(&Utc);
        let settings = ConnectionSettings {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            provider: "gcp".into(),
            config: Map::from_iter([
                ("readScope".into(), json!("organization")),
                ("organizationId".into(), json!("123456789")),
            ]),
            secrets: Map::from_iter([("serviceAccountJson".into(), json!(sa))]),
        };
        let initial_state = Map::from_iter([
            (
                "organizationListedAt".into(),
                json!("2026-12-18T09:00:00.000Z"),
            ),
            (
                "organizationAccounts".into(),
                json!([{"id": "shop-prod", "name": "Shop Prod"}]),
            ),
            ("organizationAccountCount".into(), json!(200)),
            (
                "gcpResourceTypesSeen".into(),
                json!({ "shop-prod": { "gce_instance": "2026-12-18T09:50:00.000Z" } }),
            ),
        ]);
        let added = vec![
            CloudAddedMetric {
                key: "k-unranked".into(),
                provider: "gcp".into(),
                scope: "type".into(),
                resource_type: "gce_instance".into(),
                cloud_resource_id: None,
                azure_resource_id: None,
                account_id: Some("shop-prod".into()),
                region: None,
                dimensions: None,
                resource_labels: None,
                namespace: None,
                name: "custom.googleapis.com/unranked_metric".into(),
                aggregation: "ALIGN_MEAN".into(),
                grain: None,
                unit: "1".into(),
                split_by: Some("code".into()),
                resource_label_keys: Some(vec!["instance_id".into(), "zone".into()]),
                added_at: "2026-12-01T00:00:00Z".into(),
                added_by_user_id: None,
            },
            CloudAddedMetric {
                key: "k-ranked".into(),
                provider: "gcp".into(),
                scope: "type".into(),
                resource_type: "gce_instance".into(),
                cloud_resource_id: None,
                azure_resource_id: None,
                account_id: Some("shop-prod".into()),
                region: None,
                dimensions: None,
                resource_labels: None,
                namespace: None,
                name: "custom.googleapis.com/ranked_metric".into(),
                aggregation: "ALIGN_MEAN".into(),
                grain: None,
                unit: "1".into(),
                split_by: Some("route".into()),
                resource_label_keys: Some(vec!["instance_id".into(), "zone".into()]),
                added_at: "2026-12-01T00:00:00Z".into(),
                added_by_user_id: None,
            },
        ];

        let budget = ReadBudget::new(400, std::time::Duration::from_secs(10));
        let res = read_projects(GcpReadAsk {
            clouds: &clouds,
            settings: &settings,
            state: &initial_state,
            service_name: "gcp-org",
            connection_id: "conn-org",
            now,
            budget: &budget,
            added_metrics: &added,
        })
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert!(res.resources.len() >= 2);
        assert!(res.next_state.contains_key("gcpSplitUnranked"));
        assert!(!res.warnings.is_empty());

        // Second pass with already-learned split values + budget exhausted path
        let tiny_budget = ReadBudget::new(1, std::time::Duration::from_secs(10));
        let res2 = read_projects(GcpReadAsk {
            clouds: &clouds,
            settings: &settings,
            state: &res.next_state,
            service_name: "gcp-org",
            connection_id: "conn-org",
            now: now + chrono::Duration::minutes(10),
            budget: &tiny_budget,
            added_metrics: &added,
        })
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert!(!res2.complete);
        assert!(res2.warnings.iter().any(|w| w == GCP_BUDGET_SPENT_WARNING));

        // 0-call budget exhausts inside sign_in (hits BudgetSpent sign_in early return)
        let zero_budget = ReadBudget::new(0, std::time::Duration::from_secs(10));
        let res_zero = read_projects(GcpReadAsk {
            clouds: &clouds,
            settings: &settings,
            state: &res.next_state,
            service_name: "gcp-org",
            connection_id: "conn-org",
            now,
            budget: &zero_budget,
            added_metrics: &[],
        })
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert!(!res_zero.complete);
        assert!(res_zero
            .warnings
            .iter()
            .any(|w| w == GCP_BUDGET_SPENT_WARNING));

        // Resource-scoped split-by addition filters learned values to the named resource (hits of_ask Some(resources))
        let res_scoped = vec![CloudAddedMetric {
            key: "k-res-split".into(),
            provider: "gcp".into(),
            scope: "resource".into(),
            resource_type: "gce_instance".into(),
            cloud_resource_id: Some("res-1".into()),
            azure_resource_id: None,
            account_id: Some("shop-prod".into()),
            region: None,
            dimensions: None,
            resource_labels: Some(BTreeMap::from([
                ("instance_id".into(), "1001".into()),
                ("zone".into(), "us-central1-a".into()),
            ])),
            namespace: None,
            name: "custom.googleapis.com/ranked_metric".into(),
            aggregation: "ALIGN_MEAN".into(),
            grain: None,
            unit: "1".into(),
            split_by: Some("route".into()),
            resource_label_keys: Some(vec!["instance_id".into(), "zone".into()]),
            added_at: "2026-12-01T00:00:00Z".into(),
            added_by_user_id: None,
        }];
        let res_scoped_out = read_projects(GcpReadAsk {
            clouds: &clouds,
            settings: &settings,
            state: &initial_state,
            service_name: "gcp-org",
            connection_id: "conn-org",
            now,
            budget: &budget,
            added_metrics: &res_scoped,
        })
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert!(res_scoped_out.next_state.contains_key("gcpSplitValues"));

        srv.abort();
        Ok(())
    }
}
