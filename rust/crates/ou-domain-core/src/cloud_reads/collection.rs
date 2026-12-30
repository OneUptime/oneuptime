//! How a cloud resource's metrics were collected (#10291; Node's
//! `CloudResourceMetrics.getCollection` and `Types/Cloud/CloudResourceMetricCollection`): when
//! its connection last read them, and what that read could not read of it, from what the reads
//! keep on the connection (`azureMetricStatus`, [`super::azure_metric_memory`]) - an Azure
//! resource's only, which its reads keep. None for a resource no connection of its cloud reads,
//! another cloud's, or one Azure Monitor keeps no metrics of.
//!
//! The answer is what the Dashboard reads (`readCloudResourceMetricCollection`):
//! `{ state, lastReadAt, failedSince?, error?, metrics }`, each metric not read as the
//! connection keeps it, the ones that will not pass first.

use super::azure_metric_memory::{read_resources_without_metrics, MetricNotRead, MetricStatus};
use super::azure_metric_reads::NotReadKind;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_security::log_parsers::js::js_date_parse;
use serde_json::{json, Value};

/// The attribute an Azure resource's metrics name it by (`AZURE_MONITOR_RESOURCE_ID_ATTRIBUTE`).
const AZURE_MONITOR_RESOURCE_ID: &str = "azuremonitor.resource_id";

/// `CloudProvider.Azure`.
const AZURE: &str = "azure";

/// What a resource's pages say of how its metrics were collected
/// (`CloudMetricCollectionState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollectionState {
    /// Its connection's last read read every metric it asked for.
    Collected,
    /// It read the resource, but not every metric.
    Partial,
    /// It could not read the resource, or the read failed.
    Failed,
    /// No read has reached it yet.
    Waiting,
    /// Its connection is turned off.
    Off,
}

impl CollectionState {
    /// Its word, as the Dashboard reads it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Collected => "collected",
            Self::Partial => "partial",
            Self::Failed => "failed",
            Self::Waiting => "waiting",
            Self::Off => "off",
        }
    }
}

/// What a resource's connection keeps of its reads.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CollectionConnection {
    /// Its cloud, as stored (`CloudConnection.provider`).
    pub provider: String,
    /// Whether it is read at all.
    pub is_enabled: bool,
    /// Its last read's summary (`lastPullResult`).
    pub last_pull_result: Option<Value>,
    /// When a read last succeeded.
    pub last_successful_pull_at: Option<DateTime<Utc>>,
    /// Why its last read failed.
    pub last_error: Option<String>,
    /// What its reads keep between them (`pullState`).
    pub pull_state: Option<Value>,
}

/// A cloud resource, and the connection that reads it (Node's `CloudResourceTarget`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CollectionTarget {
    /// Its cloud, as stored (`CloudResource.cloudProvider`).
    pub provider: String,
    /// When it was found.
    pub created_at: Option<DateTime<Utc>>,
    /// Its id in its cloud (`providerResourceId`).
    pub provider_resource_id: Option<String>,
    /// The attributes its telemetry names it by (`telemetryAttributes`).
    pub telemetry_attributes: Option<Value>,
    /// The connection it is linked to, when one is.
    pub connection: Option<CollectionConnection>,
}

impl CollectionTarget {
    /// Its cloud in lower case, as `loadTarget` reads it.
    fn provider(&self) -> String {
        self.provider.to_lowercase()
    }

    /// The connection that reads it: none when its cloud is another (`loadTarget`).
    fn connection(&self) -> Option<&CollectionConnection> {
        let provider = self.provider();
        self.connection
            .as_ref()
            .filter(|connection| connection.provider == provider)
    }

    /// Its Azure resource id, in lower case (`azureResourceIdOf`): its metrics' attribute, else
    /// its id in its cloud.
    fn azure_resource_id(&self) -> String {
        self.telemetry_attributes
            .as_ref()
            .and_then(|attributes| attributes.get(AZURE_MONITOR_RESOURCE_ID))
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .or(self.provider_resource_id.as_deref())
            .unwrap_or_default()
            .to_lowercase()
    }
}

/// The order a resource's metrics not read are listed in: what will not pass first
/// (`KIND_ORDER`).
fn kind_order(kind: NotReadKind) -> u8 {
    match kind {
        NotReadKind::Unsupported => 0,
        NotReadKind::Failed => 1,
        NotReadKind::Throttled => 2,
    }
}

/// `sortCloudMetricsNotRead`: by kind, then by name whatever its case.
pub fn sort_metrics_not_read(mut metrics: Vec<MetricNotRead>) -> Vec<MetricNotRead> {
    metrics.sort_by(|a, b| {
        kind_order(a.kind)
            .cmp(&kind_order(b.kind))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    metrics
}

/// A stored read's status and when it finished (`readCloudConnectionReadSummary`): none
/// before the first read, or for a result that is not one.
fn read_summary(value: Option<&Value>) -> Option<(&str, &str)> {
    let summary = value?.as_object()?;
    let status = summary
        .get("status")
        .and_then(Value::as_str)
        .filter(|status| matches!(*status, "success" | "partial" | "failed"))?;
    let finished_at = summary
        .get("finishedAt")
        .and_then(Value::as_str)
        .unwrap_or("");
    Some((status, finished_at))
}

fn iso_ms(at_ms: i64) -> Option<String> {
    DateTime::<Utc>::from_timestamp_millis(at_ms)
        .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn answer(
    state: CollectionState,
    last_read_at: Option<String>,
    metrics: &[MetricNotRead],
) -> Value {
    json!({
        "state": state.as_str(),
        "lastReadAt": last_read_at,
        "metrics": metrics.iter().map(MetricNotRead::to_json).collect::<Vec<_>>(),
    })
}

/// `CloudResourceMetrics.getCollection`: how the resource's metrics were collected, or none
/// where its reads keep nothing to say.
pub fn get_collection(target: &CollectionTarget) -> Option<Value> {
    let connection = target.connection()?;
    if target.provider() != AZURE {
        return None;
    }
    let state = connection.pull_state.as_ref();
    let arm_id = target.azure_resource_id();
    // Azure Monitor keeps no metrics of it - a private endpoint's network interface (#12990) -
    // so the reads never ask: there is nothing to say of how they went.
    if !arm_id.is_empty()
        && read_resources_without_metrics(
            state.and_then(|state| state.get("azureResourcesWithoutMetrics")),
        )
        .contains(&arm_id)
    {
        return None;
    }
    if !connection.is_enabled {
        return Some(answer(CollectionState::Off, None, &[]));
    }
    let created_at = target
        .created_at
        .map_or(0, |created_at| created_at.timestamp_millis());
    let summary = read_summary(connection.last_pull_result.as_ref());
    let finished_at = summary
        .and_then(|(_, finished_at)| js_date_parse(finished_at))
        .map(|at| at.timestamp_millis());
    // No read has finished since it was found: its first is to come.
    let (Some((status, _)), Some(finished_at)) = (summary, finished_at) else {
        return Some(answer(CollectionState::Waiting, None, &[]));
    };
    if finished_at < created_at {
        return Some(answer(CollectionState::Waiting, None, &[]));
    }
    if status == "failed" {
        let last_read_at = connection
            .last_successful_pull_at
            .map(|at| at.timestamp_millis())
            .filter(|at| *at >= created_at)
            .and_then(iso_ms);
        let mut failed = answer(CollectionState::Failed, last_read_at, &[]);
        if let Some(error) = connection
            .last_error
            .as_deref()
            .filter(|error| !error.is_empty())
        {
            failed["error"] = json!(error);
        }
        return Some(failed);
    }
    // What the reads kept of it, by its ARM id (`metricStatusOf`).
    let status = if arm_id.is_empty() {
        MetricStatus::default()
    } else {
        state
            .and_then(|state| state.get("azureMetricStatus"))
            .and_then(|statuses| statuses.get(&arm_id))
            .map(MetricStatus::read)
            .unwrap_or_default()
    };
    let metrics = sort_metrics_not_read(status.metrics.into_values().collect());
    if let Some(failed) = status.failed {
        let mut collection = answer(CollectionState::Failed, None, &metrics);
        collection["failedSince"] = json!(failed.since);
        if !failed.error.is_empty() {
            collection["error"] = json!(failed.error);
        }
        return Some(collection);
    }
    let state = if metrics.is_empty() {
        CollectionState::Collected
    } else {
        CollectionState::Partial
    };
    Some(answer(state, iso_ms(finished_at), &metrics))
}

#[cfg(test)]
mod tests {
    use super::*;

    const VM: &str = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/Web-01";

    fn time(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn connection(pull_state: Value, last_pull_result: Value) -> CollectionConnection {
        CollectionConnection {
            provider: "azure".to_string(),
            is_enabled: true,
            last_pull_result: Some(last_pull_result),
            last_successful_pull_at: Some(time("2026-12-18T10:00:00Z")),
            last_error: None,
            pull_state: Some(pull_state),
        }
    }

    fn target(connection: CollectionConnection) -> CollectionTarget {
        CollectionTarget {
            provider: "Azure".to_string(),
            created_at: Some(time("2026-12-18T09:00:00Z")),
            provider_resource_id: Some(VM.to_string()),
            telemetry_attributes: Some(json!({ "azuremonitor.resource_id": VM })),
            connection: Some(connection),
        }
    }

    fn read(status: &str) -> Value {
        json!({ "status": status, "finishedAt": "2026-12-18T10:05:00.000Z" })
    }

    fn not_read(name: &str, kind: &str) -> Value {
        json!({ "name": name, "kind": kind, "error": format!("{name} was not read."),
                "since": "2026-12-18T08:00:00.000Z", "at": "2026-12-18T10:05:00.000Z" })
    }

    #[test]
    fn a_resource_read_in_full_was_collected_at_its_connection_s_last_read() {
        let collection = get_collection(&target(connection(json!({}), read("success"))));
        assert_eq!(
            collection,
            Some(
                json!({ "state": "collected", "lastReadAt": "2026-12-18T10:05:00.000Z", "metrics": [] })
            )
        );
    }

    #[test]
    fn metrics_a_read_could_not_read_make_it_partial_the_ones_that_will_not_pass_first() {
        let state = json!({ "azureMetricStatus": { VM.to_lowercase(): { "metrics": {
            "zeta": not_read("Zeta", "throttled"),
            "beta": not_read("beta", "failed"),
            "alpha": not_read("Alpha", "unsupported"),
            "gamma": not_read("Gamma", "unsupported"),
            "junk": { "name": "Junk", "kind": "lost" },
        }}}});
        let collection =
            get_collection(&target(connection(state, read("partial")))).unwrap_or_default();
        assert_eq!(collection["state"], "partial");
        assert_eq!(collection["lastReadAt"], "2026-12-18T10:05:00.000Z");
        let names: Vec<&str> = collection["metrics"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|metric| metric["name"].as_str())
            .collect();
        assert_eq!(names, vec!["Alpha", "Gamma", "beta", "Zeta"]);
        assert_eq!(collection["metrics"][0], not_read("Alpha", "unsupported"));
    }

    #[test]
    fn a_resource_no_call_was_answered_for_failed_since_then_with_why() {
        let state = json!({ "azureMetricStatus": { VM.to_lowercase(): {
            "failed": { "error": "The resource could not be resolved.",
                        "since": "2026-12-18T08:00:00Z", "at": "2026-12-18T10:05:00Z" },
            "metrics": { "alpha": not_read("Alpha", "unsupported") },
        }}});
        let collection = get_collection(&target(connection(state, read("success"))));
        assert_eq!(
            collection,
            Some(json!({
                "state": "failed",
                "lastReadAt": null,
                "failedSince": "2026-12-18T08:00:00.000Z",
                "error": "The resource could not be resolved.",
                "metrics": [not_read("Alpha", "unsupported")],
            }))
        );
    }

    #[test]
    fn a_failed_read_says_its_error_and_the_last_success_since_the_resource_was_found() {
        let mut failing = connection(json!({}), read("failed"));
        failing.last_error = Some("The client secret has expired.".to_string());
        assert_eq!(
            get_collection(&target(failing.clone())),
            Some(json!({
                "state": "failed",
                "lastReadAt": "2026-12-18T10:00:00.000Z",
                "error": "The client secret has expired.",
                "metrics": [],
            }))
        );
        // A success from before the resource was found is not one of its reads.
        failing.last_successful_pull_at = Some(time("2026-12-18T08:00:00Z"));
        failing.last_error = None;
        assert_eq!(
            get_collection(&target(failing)),
            Some(json!({ "state": "failed", "lastReadAt": null, "metrics": [] }))
        );
    }

    #[test]
    fn no_read_since_it_was_found_is_waiting_and_a_connection_turned_off_is_off() {
        let mut early = target(connection(json!({}), read("success")));
        early.created_at = Some(time("2026-12-18T10:06:00Z"));
        assert_eq!(
            get_collection(&early).unwrap_or_default()["state"],
            "waiting"
        );
        for result in [
            Value::Null,
            json!({ "status": "skipped" }),
            json!({ "status": "success" }),
        ] {
            let never = target(connection(json!({}), result));
            assert_eq!(
                get_collection(&never),
                Some(json!({ "state": "waiting", "lastReadAt": null, "metrics": [] }))
            );
        }
        let mut off = connection(json!({}), read("success"));
        off.is_enabled = false;
        assert_eq!(
            get_collection(&target(off)),
            Some(json!({ "state": "off", "lastReadAt": null, "metrics": [] }))
        );
    }

    #[test]
    fn another_cloud_s_resource_one_no_connection_reads_or_one_without_metrics_says_nothing() {
        let mut aws = target(connection(json!({}), read("success")));
        aws.provider = "aws".to_string();
        assert_eq!(get_collection(&aws), None);
        let mut unlinked = target(connection(json!({}), read("success")));
        unlinked.connection = None;
        assert_eq!(get_collection(&unlinked), None);
        // Its connection is another cloud's: none reads it.
        let mut elsewhere = connection(json!({}), read("success"));
        elsewhere.provider = "gcp".to_string();
        assert_eq!(get_collection(&target(elsewhere)), None);
        let without = connection(
            json!({ "azureResourcesWithoutMetrics": [VM.to_uppercase()] }),
            read("success"),
        );
        assert_eq!(get_collection(&target(without)), None);
    }

    #[test]
    fn the_resource_is_known_by_its_metrics_attribute_else_its_id_in_its_cloud() {
        let state = json!({ "azureMetricStatus": { VM.to_lowercase(): { "metrics": {
            "alpha": not_read("Alpha", "unsupported"),
        }}}});
        let mut by_id = target(connection(state, read("success")));
        by_id.telemetry_attributes = None;
        assert_eq!(
            get_collection(&by_id).unwrap_or_default()["state"],
            "partial"
        );
        let mut neither = by_id.clone();
        neither.provider_resource_id = None;
        assert_eq!(
            get_collection(&neither).unwrap_or_default()["state"],
            "collected"
        );
    }
}
