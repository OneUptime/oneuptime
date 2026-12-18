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
//! What this read does not do yet, which Node's did (#14927): read the metrics people added
//! to the reads (with their split reads and what they learn of each split's values).

use super::aws_read::{CloudReadResult, DiscoveredResource};
use super::gcp_catalog::{self, GcpReadMetric, OpsAgentAsk};
use super::payload::{
    build_metrics_payloads, connection_resource_attributes, count_points, string_attribute,
    CloudMetric, CloudMetricDatapointSet, CloudMetricGroup, CloudMetricPoint, OtlpAttribute,
};
use super::windows::{metric_window, metric_window_policy, MetricWindow, GCP_METRIC_DELAY_MS};
use crate::cloud_costs::gcp::{
    encode, is_organization, named_projects, read_key, request, resolve_projects, sign_in,
};
use crate::cloud_costs::records::{organization_limit_warning, ReadBudget, ReadError};
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, SecondsFormat, Utc};
use futures::stream::{self, StreamExt};
use ou_telemetry::discovery::cloud_monitored::MonitoredResource;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Calls asked at once (`CONCURRENCY`).
const CONCURRENCY: usize = 6;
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
    let mut parts = vec![format!("metric.type=\"{}\"", metric.metric_type)];
    for (name, value) in &metric.metric_labels {
        parts.push(format!("metric.labels.{name}=\"{value}\""));
    }
    parts.join(" AND ")
}

/// `^[a-z][a-z0-9-]{4,28}[a-z0-9]$`: a Google Cloud project id
/// (`GoogleMonitoringClient.validateProjectId`).
fn is_project_id(value: &str) -> bool {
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
struct Monitoring<'a> {
    clouds: &'a Clouds,
    token: &'a str,
    budget: &'a ReadBudget,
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
        for _ in 0..MAX_PAGES {
            let mut query = vec![
                ("filter", build_filter(metric)),
                ("interval.startTime", iso(window.start)),
                ("interval.endTime", iso(window.end)),
                (
                    "aggregation.alignmentPeriod",
                    format!("{}s", window.period_seconds),
                ),
                ("aggregation.perSeriesAligner", metric.aligner.clone()),
                ("pageSize", PAGE_SIZE.to_string()),
            ];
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
            series.extend(read_series(&answer, metric));
            let next = text(answer.get("nextPageToken"));
            if next.is_empty() || next == page_token {
                break;
            }
            page_token = next;
        }
        Ok(series)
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

/// One project's metric, and what Cloud Monitoring answered for it.
type Asked = (
    (String, &'static GcpReadMetric),
    Result<Vec<TimeSeries>, ReadError>,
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
    } = ask;
    let mut state = state.clone();
    let mut warnings: Vec<String> = Vec::new();
    let key = read_key(settings)?;
    let projects = match resolve_projects(clouds, settings, &key, &mut state, now, budget).await {
        Ok(projects) => projects,
        // Out of budget before the listing: the projects the connection names, and the read
        // stops at its limit.
        Err(ReadError::BudgetSpent) => named_projects(settings),
        Err(ReadError::Cloud(error)) => return Err(error),
    };
    let token = match sign_in(clouds, settings, &key).await {
        Ok(token) => token,
        Err(ReadError::Cloud(error)) => return Err(error),
        // Out of budget before a metric was asked: nothing is read, and the read carries on
        // within a minute from where the last one stopped.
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

    // Per project, the resource types it reported lately: the ones the state kept, less those
    // quiet for a day, plus what this read finds. A project quiet for a day is forgotten.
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

    // Per project, when one of its VMs last reported an Ops Agent metric (kept a day), and when
    // a read last asked it whether one does (kept an hour).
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
        let mut asked_by_project: HashMap<String, HashSet<String>> = HashMap::new();

        // 1. Every resource type's first metric, the others of the types each project has, and
        // the Ops Agent's where a VM runs it.
        let mut next: Vec<(String, &'static GcpReadMetric)> = Vec::new();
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
                next.push((project_id.clone(), metric));
            }
        }

        // 2. What a pass found for the first time, asked whole in a pass of its own.
        let mut passes: Vec<Vec<Asked>> = Vec::new();
        while !next.is_empty() && passes.len() < MAX_READ_PASSES {
            for (project_id, metric) in &next {
                asked_by_project
                    .entry(project_id.clone())
                    .or_default()
                    .insert(metric.stored_name.clone());
            }
            let calls: Vec<_> = next
                .iter()
                .map(|(project_id, metric)| {
                    monitoring.list_time_series(project_id, metric, &window)
                })
                .collect();
            let outcomes: Vec<Result<Vec<TimeSeries>, ReadError>> =
                stream::iter(calls).buffered(CONCURRENCY).collect().await;
            let mut found: BTreeMap<String, (HashSet<String>, bool)> = BTreeMap::new();
            for ((project_id, metric), outcome) in next.iter().zip(&outcomes) {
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
                    ops_agent_ask_for(
                        &project_id,
                        &agent_projects,
                        &mut ops_agent_asked_at,
                        &types,
                        now,
                    )
                } else {
                    OpsAgentAsk::None
                };
                for metric in gcp_catalog::metrics_to_ask(
                    &types,
                    Some(asked_by_project.get(&project_id).unwrap_or(&HashSet::new())),
                    ops_agent,
                ) {
                    next.push((project_id.clone(), metric));
                }
            }
        }

        // 3. What each answer brings: the types each project has, its Ops Agent, the resources
        // and their metrics.
        let mut succeeded = 0usize;
        let mut failed_metrics = 0usize;
        let mut first_error: Option<CloudError> = None;
        for ((project_id, metric), outcome) in passes.into_iter().flatten() {
            let series = match outcome {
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
            for entry in &series {
                if gcp_catalog::is_known_resource_type(&entry.resource_type) {
                    seen_by_project
                        .entry(project_id.clone())
                        .or_default()
                        .insert(entry.resource_type.clone(), json!(iso(now)));
                }
            }
            // A VM of the project runs the Ops Agent: its metrics are asked every read.
            if metric.is_ops_agent() && !series.is_empty() {
                ops_agent_seen.insert(project_id.clone(), json!(iso(now)));
            }
            for entry in &series {
                let Some(resource) = resolve_series(entry) else {
                    continue;
                };
                let identifier = resource.identifier();
                reported.insert(identifier.clone());
                groups.add(
                    &identifier,
                    || resource_attributes(service_name, connection_id, entry),
                    metric,
                    entry,
                );
                if found_resources.insert(identifier) {
                    resources.push(DiscoveredResource {
                        resource,
                        display_name: (!entry.metadata_name.is_empty())
                            .then(|| entry.metadata_name.clone()),
                    });
                }
            }
        }
        match first_error {
            Some(error) if succeeded == 0 => return Err(error),
            Some(error) => warnings.push(format!(
                "Could not read {failed_metrics} metrics this time: {}",
                error.message
            )),
            None => {}
        }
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
    // A read stopped at its limit writes nothing: its window is read again whole.
    let groups = if spent {
        Vec::new()
    } else {
        groups.into_groups()
    };
    if spent {
        warnings.push(GCP_BUDGET_SPENT_WARNING.to_string());
        reported.clear();
    }
    Ok(CloudReadResult {
        accounts: projects,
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
}
