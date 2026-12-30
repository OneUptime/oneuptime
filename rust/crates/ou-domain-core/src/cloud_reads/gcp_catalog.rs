//! What a read of a Google Cloud project reads from Cloud Monitoring (Node's
//! `Types/Cloud/CloudKeyMetrics.ts`, Google Cloud part, and the selection in
//! `GcpCloudConnector`): every metric a read may ask a project for, once by the name it is
//! stored under, with the resource types it is listed under.
//!
//! One call per metric answers it for every resource of a project, whether the project has
//! such a resource or not. So a read asks each resource type's first metric of every project
//! (it is how a new resource is found), and a type's other metrics only of the projects that
//! reported one of its metrics in the last day ([`metrics_to_ask`]). The Ops Agent's metrics
//! are asked while one of a project's VMs reported one lately, and once an hour to find out
//! whether one does now ([`ops_agent_ask`]).
//!
//! The catalog is `gcp_catalog.json`, written from the TypeScript the Dashboard reads by
//! `Scripts/RustCodegen/GenerateCloudReadCatalog.js`. Which resource a series is about is the
//! metrics ingest's own resolver's to say (`ou_telemetry::discovery::cloud_monitored`).

use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::LazyLock;

/// How long a project counts as having a resource type after it last reported a key metric of
/// it (`GCP_RESOURCE_TYPE_SEEN_MS`): a day, so a quiet night or a paused service does not drop
/// its metrics from the reads.
pub const RESOURCE_TYPE_SEEN: Duration = Duration::days(1);
/// How long a project counts as running the Ops Agent after one of its VMs last reported an
/// agent metric (`GCP_OPS_AGENT_SEEN_MS`).
pub const OPS_AGENT_SEEN: Duration = Duration::days(1);
/// How often a project none of whose VMs runs the Ops Agent is asked whether one does now
/// (`GCP_OPS_AGENT_ASK_EVERY_MS`).
pub const OPS_AGENT_ASK_EVERY: Duration = Duration::hours(1);

/// A metric a read asks a project for (`GcpReadMetric`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GcpReadMetric {
    /// Cloud Monitoring's metric type.
    pub metric_type: String,
    /// The aligner each period is read with (`ALIGN_MEAN`, `ALIGN_RATE`, ...).
    pub aligner: String,
    /// The unit of the aligned value.
    pub unit: String,
    /// What it is about, for a resource's Metrics card.
    pub group: String,
    /// `count`: a distribution read for how many values each period holds.
    #[serde(default)]
    pub read_as: Option<String>,
    /// Only the series whose metric labels hold these values (an Ops Agent's memory "used").
    #[serde(default)]
    pub metric_labels: BTreeMap<String, String>,
    /// Who reports it, when Google Cloud does not: the Ops Agent on a VM.
    #[serde(default)]
    pub reported_by: Option<String>,
    /// What it is stored under: one call each.
    pub stored_name: String,
    /// Every resource type it is listed under, in the catalog's order.
    pub resource_types: Vec<String>,
    /// A deprecated metric read for the monitors built on it.
    #[serde(default)]
    pub is_retired: bool,
}

impl GcpReadMetric {
    /// Whether the read takes each point's distribution count (`readAs: "count"`).
    pub fn reads_count(&self) -> bool {
        self.read_as.as_deref() == Some("count")
    }

    /// Whether the Ops Agent reports it (`reportedBy === GCP_OPS_AGENT`).
    pub fn is_ops_agent(&self) -> bool {
        self.reported_by.as_deref() == Some(CATALOG.ops_agent.as_str())
    }
}

/// One key metric of a Google Cloud resource type (`GcpKeyMetric`), as its type lists it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GcpTypeKeyMetric {
    /// What it is stored under (`getGcpStoredMetricName`).
    pub stored_name: String,
    /// What it is about (`CloudKeyMetricGroup`).
    pub group: String,
    /// Only some resources of the type report it (`CloudKeyMetricCondition`).
    #[serde(default)]
    pub only_when: Option<String>,
    /// Who reports it, when Google Cloud does not: the Ops Agent on a VM.
    #[serde(default)]
    pub reported_by: Option<String>,
}

/// A Google Cloud resource type's key metrics, in catalog order (`GcpTypeKeyMetrics`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GcpTypeKeyMetrics {
    /// The monitored resource type.
    pub resource_type: String,
    /// Its key metrics, in order (excluding retired metrics).
    pub metrics: Vec<GcpTypeKeyMetric>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Catalog {
    alignment_period_seconds: i64,
    ops_agent: String,
    resource_types: Vec<String>,
    probe_metrics: Vec<String>,
    #[serde(default)]
    types: Vec<GcpTypeKeyMetrics>,
    read_metrics: Vec<GcpReadMetric>,
}

static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    serde_json::from_str(include_str!("gcp_catalog.json")).unwrap_or_else(|error| {
        tracing::error!("The Google Cloud read catalog could not be read: {error}");
        Catalog::default()
    })
});

/// Every Google Cloud resource type's key metrics, in catalog order (`GCP_KEY_METRICS`).
#[cfg(test)]
pub(super) fn all_type_key_metrics() -> &'static [GcpTypeKeyMetrics] {
    &CATALOG.types
}

/// A resource type's key metrics, whatever case it is spelled in (`getGcpKeyMetricsOfResource`).
pub fn type_key_metrics(resource_type: &str) -> Option<&'static GcpTypeKeyMetrics> {
    let wanted = resource_type.trim().to_lowercase();
    CATALOG
        .types
        .iter()
        .find(|entry| entry.resource_type.to_lowercase() == wanted)
}

/// Every metric a read may ask a project for, the key metrics in the catalog's order, then the
/// deprecated ones still read (`getGcpReadMetrics`).
pub fn read_metrics() -> &'static [GcpReadMetric] {
    &CATALOG.read_metrics
}

/// The period every metric is aligned to, in seconds (`GCP_ALIGNMENT_PERIOD_SECONDS`).
pub fn alignment_period_seconds() -> i64 {
    CATALOG.alignment_period_seconds.max(1)
}

/// Whether the catalog lists a resource type (`knownResourceTypes`).
pub fn is_known_resource_type(resource_type: &str) -> bool {
    CATALOG
        .resource_types
        .iter()
        .any(|known| known == resource_type)
}

/// Whether a metric is a resource type's first one, asked of every project every read
/// (`GCP_PROBE_METRICS`).
fn is_probe(stored_name: &str) -> bool {
    CATALOG.probe_metrics.iter().any(|name| name == stored_name)
}

/// The Ops Agent's metrics (`GCP_OPS_AGENT_METRICS`).
fn ops_agent_metrics() -> impl Iterator<Item = &'static GcpReadMetric> {
    read_metrics().iter().filter(|metric| metric.is_ops_agent())
}

/// Whether a project has a resource of a type the Ops Agent reports for (a VM,
/// `hasGcpOpsAgentResources`).
pub fn has_ops_agent_resources(resource_types: &HashSet<String>) -> bool {
    ops_agent_metrics()
        .flat_map(|metric| metric.resource_types.iter())
        .any(|resource_type| resource_types.contains(resource_type))
}

/// What a read asks a project of the Ops Agent's metrics (`GcpOpsAgentAsk`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpsAgentAsk {
    /// All of them: one of its VMs reported one lately.
    All,
    /// The first alone, to find out whether one does now.
    First,
    /// None.
    None,
}

/// `getGcpOpsAgentAsk`: all of the agent's metrics while one of the project's VMs reported one
/// lately; the first alone once an hour while it has VMs, to find out whether one does now;
/// else none. So a project whose VMs run no agent costs a call an hour, not two calls a read.
pub fn ops_agent_ask(
    is_reporting: bool,
    asked_at: Option<&str>,
    has_resources: bool,
    now: DateTime<Utc>,
) -> OpsAgentAsk {
    if is_reporting {
        return OpsAgentAsk::All;
    }
    if has_resources && is_older_than(asked_at, OPS_AGENT_ASK_EVERY, now) {
        OpsAgentAsk::First
    } else {
        OpsAgentAsk::None
    }
}

/// `getGcpMetricTypesToAsk`: which metrics a read asks one project for - each resource type's
/// first metric, the others of the types it reported lately (`seen`), the Ops Agent's as
/// `ops_agent` says. `asked`: the metrics this read asked the project already, by stored name;
/// a later pass for what an earlier one found asks only the rest.
pub fn metrics_to_ask(
    seen: &HashSet<String>,
    asked: Option<&HashSet<String>>,
    ops_agent: OpsAgentAsk,
) -> Vec<&'static GcpReadMetric> {
    let first_agent_metric = ops_agent_metrics().next().map(|metric| &metric.stored_name);
    read_metrics()
        .iter()
        .filter(|metric| {
            if asked.is_some_and(|asked| asked.contains(&metric.stored_name)) {
                return false;
            }
            if metric.is_ops_agent() {
                return match ops_agent {
                    OpsAgentAsk::All => true,
                    OpsAgentAsk::First => first_agent_metric == Some(&metric.stored_name),
                    OpsAgentAsk::None => false,
                };
            }
            (asked.is_none() && is_probe(&metric.stored_name))
                || metric
                    .resource_types
                    .iter()
                    .any(|resource_type| seen.contains(resource_type))
        })
        .collect()
}

/// `getGcpSeenResourceTypes`: the resource types a project reported within a day of `now`,
/// from the read state's per-type times.
pub fn seen_resource_types(
    seen: Option<&Map<String, Value>>,
    now: DateTime<Utc>,
) -> BTreeSet<String> {
    seen.map(|seen| {
        seen.iter()
            .filter(|(_, at)| !is_older_than(at.as_str(), RESOURCE_TYPE_SEEN, now))
            .map(|(resource_type, _)| resource_type.clone())
            .collect()
    })
    .unwrap_or_default()
}

/// Whether `at` is `age` or more before `now`, or no time at all (`isOlderThan`).
pub fn is_older_than(at: Option<&str>, age: Duration, now: DateTime<Utc>) -> bool {
    at.and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .is_none_or(|at| now - at.with_timezone(&Utc) >= age)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn time(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|time| time.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn names(metrics: &[&GcpReadMetric]) -> Vec<String> {
        metrics
            .iter()
            .map(|metric| metric.stored_name.clone())
            .collect()
    }

    #[test]
    fn the_catalog_is_read() {
        assert_eq!(alignment_period_seconds(), 60);
        assert!(is_known_resource_type("gce_instance"));
        assert!(!is_known_resource_type("k8s_container"));
        let cpu = read_metrics()
            .iter()
            .find(|metric| metric.stored_name == "compute.googleapis.com/instance/cpu/utilization");
        assert_eq!(
            cpu.map(|metric| metric.aligner.as_str()),
            Some("ALIGN_MEAN")
        );
        assert!(read_metrics().iter().any(GcpReadMetric::reads_count));
        assert!(ops_agent_metrics().count() >= 1);
    }

    #[test]
    fn a_project_is_asked_each_types_first_metric_and_the_rest_of_the_types_it_has() {
        let none = HashSet::new();
        let first = metrics_to_ask(&none, None, OpsAgentAsk::None);
        // One per resource type (a type's first metric two types share is one call).
        assert!(!first.is_empty());
        assert!(first.iter().all(|metric| is_probe(&metric.stored_name)));
        assert!(first.iter().all(|metric| !metric.is_ops_agent()));

        let vms: HashSet<String> = ["gce_instance".to_string()].into_iter().collect();
        let with_vms = metrics_to_ask(&vms, None, OpsAgentAsk::None);
        assert!(names(&with_vms)
            .contains(&"compute.googleapis.com/instance/network/received_bytes_count".to_string()));
        // A later pass asks only what was not asked.
        let asked: HashSet<String> = names(&first).into_iter().collect();
        let rest = metrics_to_ask(&vms, Some(&asked), OpsAgentAsk::None);
        assert!(rest
            .iter()
            .all(|metric| !asked.contains(&metric.stored_name)));
        assert!(rest
            .iter()
            .all(|metric| metric.resource_types.iter().any(|t| t == "gce_instance")));

        // The Ops Agent: its first metric alone, or all of them.
        let agent_first = metrics_to_ask(&vms, Some(&asked), OpsAgentAsk::First);
        assert_eq!(
            agent_first
                .iter()
                .filter(|metric| metric.is_ops_agent())
                .count(),
            1
        );
        let agent_all = metrics_to_ask(&vms, Some(&asked), OpsAgentAsk::All);
        assert_eq!(
            agent_all
                .iter()
                .filter(|metric| metric.is_ops_agent())
                .count(),
            ops_agent_metrics().count()
        );
    }

    #[test]
    fn the_ops_agent_is_asked_hourly_while_no_vm_runs_it() {
        let now = time("2026-12-18T10:00:00Z");
        assert_eq!(ops_agent_ask(true, None, true, now), OpsAgentAsk::All);
        assert_eq!(ops_agent_ask(false, None, true, now), OpsAgentAsk::First);
        assert_eq!(
            ops_agent_ask(false, Some("2026-12-18T09:30:00.000Z"), true, now),
            OpsAgentAsk::None
        );
        assert_eq!(
            ops_agent_ask(false, Some("2026-12-18T09:00:00.000Z"), true, now),
            OpsAgentAsk::First
        );
        assert_eq!(ops_agent_ask(false, None, false, now), OpsAgentAsk::None);
        let vms: HashSet<String> = ["gce_instance".to_string()].into_iter().collect();
        assert!(has_ops_agent_resources(&vms));
        assert!(!has_ops_agent_resources(&HashSet::new()));
    }

    #[test]
    fn a_type_quiet_for_a_day_is_no_longer_seen() {
        let now = time("2026-12-18T10:00:00Z");
        let seen: Map<String, Value> = serde_json::from_value(serde_json::json!({
            "gce_instance": "2026-12-18T09:00:00.000Z",
            "gcs_bucket": "2026-12-17T09:00:00.000Z",
            "cloudsql_database": "never"
        }))
        .unwrap_or_default();
        assert_eq!(
            seen_resource_types(Some(&seen), now),
            ["gce_instance".to_string()].into_iter().collect()
        );
        assert!(seen_resource_types(None, now).is_empty());
    }
}
