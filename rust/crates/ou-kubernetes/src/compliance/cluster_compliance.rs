//! A Kubernetes cluster's own compliance, read from its inventory (#9627, the pure
//! parts of Node's `Server/Utils/Kubernetes/KubernetesClusterCompliance`).
//!
//! The cluster's pods - each with what it says about its security, kept at ingest -
//! its namespaces and their Pod Security Admission labels, its nodes' Kubernetes
//! version and, when the agent sends them, its RBAC, service accounts and network
//! policies, scored against the Pod Security Standards, the CIS Kubernetes Benchmark
//! and the NSA/CISA guide, with what the cluster's Compliance page turned off, and who
//! turned it off and why. A workload that runs no pod now is scored from its pod
//! template (#9880).
//!
//! The route reads the rows (the SELECTs of Node's `readCompliance`, and the three
//! `DataSecurityComplianceSetting` reads below); everything after them is here.

use crate::cluster_provider::{KUBERNETES_CLOUD_PLATFORM_PROVIDERS, OPENSHIFT_KUBERNETES_PROVIDER};
use crate::compliance::agent_workloads::{get_one_uptime_agent_component, OneUptimeAgentComponent};
use crate::compliance::api_types::{
    DataSecurityResourceRef, DataStoreResourceKind, KubernetesComplianceAcceptanceEntry,
    KubernetesComplianceFrameworkResponse, KubernetesComplianceNamespace,
    KubernetesComplianceResponse, KubernetesComplianceTurnedOff,
};
use crate::compliance::cis_kubernetes_benchmark::find_policy_engine;
use crate::compliance::finding::{get_compliance_object_key, KubernetesComplianceObject};
use crate::compliance::framework::{
    is_cluster_scoped_compliance_object_kind, is_kubernetes_acceptance_in_force,
    is_kubernetes_compliance_object_kind, KubernetesComplianceFramework,
};
use crate::compliance::node_benchmark_scoring::{
    get_node_benchmark_scope_for_provider, summarize_node_benchmark,
};
use crate::compliance::rbac::{
    is_one_uptime_agent_object, KubernetesComplianceBinding, KubernetesComplianceRole,
    KubernetesLabels,
};
use crate::compliance::scoring::{
    score_kubernetes_frameworks, KubernetesComplianceAcceptance,
    KubernetesComplianceFrameworkResult, KubernetesComplianceSetting,
};
use crate::compliance::snapshot::{
    get_templates_to_score, KubernetesComplianceNamespace as SnapshotNamespace,
    KubernetesComplianceNetworkPolicy, KubernetesComplianceNodeBenchmarkRun,
    KubernetesCompliancePod, KubernetesCompliancePodRef, KubernetesComplianceServiceAccount,
    KubernetesComplianceSnapshot, KubernetesComplianceTemplate,
};
use crate::compliance::version::{
    format_kubernetes_version, get_newest_kubernetes_version, get_pod_security_standard_version,
};
use crate::health::{job_cron_job, owners, pod_workload, HealthRow, ObjectRef};
use crate::js_builtins::{locale_compare_default, trim};
use crate::node_benchmark::KubernetesNodeBenchmarkBlock;
use crate::pod_security::to_pod_security;
use crate::policy_objects::{
    to_network_policy_spec, KubernetesRoleBindingSpec, KubernetesRoleSpec,
    KubernetesServiceAccountSpec,
};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// `MAX_COMPLIANCE_PODS`: the most pods one answer scores; a cluster with more says so.
pub const MAX_COMPLIANCE_PODS: usize = 25_000;

/// `MAX_POLICY_OBJECTS`: the most of each kind of policy object one answer reads.
pub const MAX_POLICY_OBJECTS: usize = 20_000;

/// `MAX_SETTINGS`: the most compliance settings one answer reads.
pub const MAX_SETTINGS: usize = 10_000;

/// `MAX_COMPLIANCE_WORKLOADS`: the most workloads one answer reads, their Jobs included.
pub const MAX_COMPLIANCE_WORKLOADS: usize = 25_000;

/// `KUBERNETES_TEMPLATE_KINDS`: the kinds that hold a pod template (#9880).
pub const KUBERNETES_TEMPLATE_KINDS: [&str; 7] = [
    "Deployment",
    "StatefulSet",
    "DaemonSet",
    "ReplicaSet",
    "Job",
    "CronJob",
    "DeploymentConfig",
];

/// `POLICY_KINDS`: the policy objects one answer reads.
pub const POLICY_KINDS: [&str; 6] = [
    "Role",
    "ClusterRole",
    "RoleBinding",
    "ClusterRoleBinding",
    "ServiceAccount",
    "NetworkPolicy",
];

const POD_SECURITY_LABEL_PREFIX: &str = "pod-security.kubernetes.io/";

/// `KubernetesCompliancePodRow`: a pod as the scoring reads it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KubernetesCompliancePodRow {
    /// `namespaceKey`.
    pub namespace_key: Option<String>,
    /// `name`.
    pub name: Option<String>,
    /// `labels`.
    pub labels: Option<Value>,
    /// `ownerReferences`.
    pub owner_references: Option<Value>,
    /// `security`: `"spec"->'security'`, the pod's security block.
    pub security: Option<Value>,
    /// `serviceAccountName`: `"spec"->>'serviceAccountName'`.
    pub service_account_name: Option<String>,
    /// `images`: `jsonb_path_query_array("spec", '$.containers[*].image')`.
    pub images: Option<Value>,
}

/// `KubernetesNodeBenchmarkPodRow`: a pod as kube-bench's runs are read from it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KubernetesNodeBenchmarkPodRow {
    /// `namespaceKey`.
    pub namespace_key: Option<String>,
    /// `name`.
    pub name: Option<String>,
    /// `nodeName`: `"spec"->>'nodeName'`.
    pub node_name: Option<String>,
    /// `nodeBenchmark`: `"spec"->'nodeBenchmark'`.
    pub node_benchmark: Option<Value>,
}

/// `KubernetesComplianceObjectRow`: a workload, a namespace, a node or a policy object,
/// as one of `readCompliance`'s SELECTs reads it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KubernetesComplianceObjectRow {
    /// `kind`.
    pub kind: String,
    /// `namespaceKey`.
    pub namespace_key: Option<String>,
    /// `name`.
    pub name: Option<String>,
    /// `labels`.
    pub labels: Option<Value>,
    /// `ownerReferences` (workloads).
    pub owner_references: Option<Value>,
    /// `spec` (policy objects).
    pub spec: Option<Value>,
    /// `security`: a workload's pod template block, `"spec"->'security'` (#9880).
    pub security: Option<Value>,
}

/// `readLabels`: an object's labels, its text values only.
pub fn read_labels(labels: Option<&Value>) -> KubernetesLabels {
    labels
        .and_then(Value::as_object)
        .map(|labels| {
            labels
                .iter()
                .filter_map(|(key, value)| {
                    value.as_str().map(|value| (key.clone(), value.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The row of the health rules for an object's namespace, owners and labels.
fn health_row(
    namespace: Option<&str>,
    labels: Option<&Value>,
    owner_references: Option<&Value>,
) -> HealthRow {
    HealthRow {
        namespace_key: namespace.map(str::to_string),
        labels: labels.cloned(),
        owner_references: owner_references.cloned(),
        ..HealthRow::default()
    }
}

/// `getCronJobsByJob`: each Job's CronJob, so a CronJob's runs fold into the CronJob a
/// person opens, keyed "<namespace>/<job>".
pub fn get_cron_jobs_by_job(jobs: &[KubernetesComplianceObjectRow]) -> BTreeMap<String, ObjectRef> {
    let mut by_job = BTreeMap::new();
    for job in jobs {
        let cron_job = job_cron_job(&health_row(
            job.namespace_key.as_deref(),
            None,
            job.owner_references.as_ref(),
        ));
        if let (Some(cron_job), Some(name)) = (
            cron_job,
            job.name.as_deref().filter(|name| !name.is_empty()),
        ) {
            by_job.insert(
                format!("{}/{name}", job.namespace_key.as_deref().unwrap_or("")),
                cron_job,
            );
        }
    }
    by_job
}

/// `getUnownedReplicaSets`: the ReplicaSets nothing owns (#9880), keyed
/// "<namespace>/<name>"; their pods are theirs, not a Deployment's.
pub fn get_unowned_replica_sets(rows: &[KubernetesComplianceObjectRow]) -> BTreeSet<String> {
    rows.iter()
        .filter(|row| row.kind == "ReplicaSet")
        .filter_map(|row| {
            let name = row.name.as_deref().filter(|name| !name.is_empty())?;
            owners(row.owner_references.as_ref())
                .is_empty()
                .then(|| format!("{}/{name}", row.namespace_key.as_deref().unwrap_or("")))
        })
        .collect()
}

/// `getWorkloadRowKey`: a workload row's key, as a finding's object names it.
fn get_workload_row_key(row: &KubernetesComplianceObjectRow) -> String {
    get_compliance_object_key(&KubernetesComplianceObject {
        kind: row.kind.clone(),
        namespace: row.namespace_key.clone().unwrap_or_default(),
        name: row.name.clone().unwrap_or_default(),
    })
}

/// `getAgentComponentsByWorkload`: the OneUptime agent's own workloads (#9929), by key,
/// and the agent's component each is.
pub fn get_agent_components_by_workload(
    rows: &[KubernetesComplianceObjectRow],
) -> BTreeMap<String, OneUptimeAgentComponent> {
    let mut components = BTreeMap::new();
    for row in rows {
        if row.name.as_deref().is_none_or(str::is_empty) {
            continue;
        }
        if let Some(component) =
            get_one_uptime_agent_component(&row.kind, Some(&read_labels(row.labels.as_ref())))
        {
            components.insert(get_workload_row_key(row), component);
        }
    }
    components
}

/// Well-known namespaces accepted as OneUptime agent namespaces when cluster RBAC
/// (`ClusterRoleBinding`) is not collected in the inventory.
const TRUSTED_AGENT_FALLBACK_NAMESPACES: [&str; 5] = [
    "oneuptime",
    "oneuptime-agent",
    "kube-system",
    "monitoring",
    "observability",
];

/// `getOneUptimeAgentNamespaces`: the namespaces the OneUptime agent runs in - those of
/// its workloads other than kube-bench's CronJobs, restricted to well-known agent/system
/// namespaces when RBAC bindings are not consulted. Only pods there are read for
/// kube-bench's results (#9873).
pub fn get_one_uptime_agent_namespaces(rows: &[KubernetesComplianceObjectRow]) -> BTreeSet<String> {
    rows.iter()
        .filter_map(|row| {
            let namespace = row
                .namespace_key
                .as_deref()
                .filter(|namespace| !namespace.is_empty())?;
            if !TRUSTED_AGENT_FALLBACK_NAMESPACES.contains(&namespace) {
                return None;
            }
            let component =
                get_one_uptime_agent_component(&row.kind, Some(&read_labels(row.labels.as_ref())))?;
            (component != OneUptimeAgentComponent::NodeBenchmark).then(|| namespace.to_string())
        })
        .collect()
}

/// Resolves trusted OneUptime agent namespaces using cluster-scoped `ClusterRoleBinding`s
/// when cluster RBAC is present (unprivileged tenants cannot forge `ClusterRoleBinding`s),
/// falling back to [`get_one_uptime_agent_namespaces`] only when RBAC objects are absent.
pub fn get_trusted_one_uptime_agent_namespaces(
    workload_rows: &[KubernetesComplianceObjectRow],
    bindings: &[KubernetesComplianceBinding],
    has_policy_objects: bool,
) -> BTreeSet<String> {
    let rbac_namespaces: BTreeSet<String> = bindings
        .iter()
        .filter(|binding| {
            binding.kind == "ClusterRoleBinding" && is_one_uptime_agent_object(binding.meta())
        })
        .flat_map(|binding| binding.spec.subjects.iter())
        .filter(|subject| subject.kind == "ServiceAccount")
        .filter_map(|subject| {
            subject
                .namespace
                .as_deref()
                .filter(|namespace| !namespace.is_empty())
                .map(str::to_string)
        })
        .collect();
    if !rbac_namespaces.is_empty() {
        return rbac_namespaces;
    }
    if has_policy_objects {
        return BTreeSet::new();
    }
    get_one_uptime_agent_namespaces(workload_rows)
}

/// `toNodeBenchmarkRuns`: kube-bench's runs (#9873), from the pods the chart's CronJobs
/// ran - each one's node and what it found. Pods outside the agent's namespaces, on no
/// node, or with no block of this version are left out.
pub fn to_node_benchmark_runs(
    rows: &[KubernetesNodeBenchmarkPodRow],
    agent_namespaces: &BTreeSet<String>,
) -> Vec<KubernetesComplianceNodeBenchmarkRun> {
    rows.iter()
        .filter_map(|row| {
            let namespace = row.namespace_key.clone().unwrap_or_default();
            let result = KubernetesNodeBenchmarkBlock::from_stored(
                row.node_benchmark.as_ref().unwrap_or(&Value::Null),
            )?;
            let name = row.name.clone().filter(|name| !name.is_empty())?;
            let node = row.node_name.clone().filter(|node| !node.is_empty())?;
            if !agent_namespaces.contains(&namespace) {
                return None;
            }
            Some(KubernetesComplianceNodeBenchmarkRun {
                node,
                pod: KubernetesCompliancePodRef { namespace, name },
                result,
            })
        })
        .collect()
}

/// `toCompliancePod`: a pod as the scoring reads it - the workload whose page a person
/// opens for it (a Job's CronJob, when it has one; a ReplicaSet nothing owns), or the
/// pod itself when nothing owns it, and the agent's component that workload is.
pub fn to_compliance_pod(
    row: &KubernetesCompliancePodRow,
    cron_jobs_by_job: &BTreeMap<String, ObjectRef>,
    unowned_replica_sets: &BTreeSet<String>,
    agent_components: &BTreeMap<String, OneUptimeAgentComponent>,
) -> Option<KubernetesCompliancePod> {
    let name = row.name.clone().filter(|name| !name.is_empty())?;
    let namespace = row.namespace_key.clone().unwrap_or_default();
    let replica_set = owners(row.owner_references.as_ref())
        .into_iter()
        .find(|candidate| {
            candidate.kind == "ReplicaSet"
                && unowned_replica_sets.contains(&format!("{namespace}/{}", candidate.name))
        });
    let owner = match replica_set {
        Some(replica_set) => Some(ObjectRef {
            kind: "ReplicaSet".to_string(),
            namespace: namespace.clone(),
            name: replica_set.name,
        }),
        None => pod_workload(&HealthRow {
            kind: Some("Pod".to_string()),
            name: Some(name.clone()),
            ..health_row(
                Some(&namespace),
                row.labels.as_ref(),
                row.owner_references.as_ref(),
            )
        }),
    };
    let from_cron_job = owner
        .as_ref()
        .filter(|owner| owner.kind == "Job")
        .and_then(|owner| cron_jobs_by_job.get(&format!("{namespace}/{}", owner.name)))
        .cloned();
    let workload = from_cron_job.or(owner).unwrap_or_else(|| ObjectRef {
        kind: "Pod".to_string(),
        namespace: namespace.clone(),
        name: name.clone(),
    });
    let workload = KubernetesComplianceObject {
        kind: workload.kind,
        namespace: workload.namespace,
        name: workload.name,
    };
    // The agent's component its workload is; a pod whose workload is not in the
    // inventory yet, by its own labels, which kube-bench's carry whole.
    let agent_component = agent_components
        .get(&get_compliance_object_key(&workload))
        .copied()
        .or_else(|| {
            get_one_uptime_agent_component(&workload.kind, Some(&read_labels(row.labels.as_ref())))
        });
    Some(KubernetesCompliancePod {
        namespace,
        name,
        service_account_name: row
            .service_account_name
            .clone()
            .filter(|account| !account.is_empty())
            .unwrap_or_else(|| "default".to_string()),
        security: to_pod_security(row.security.as_ref().unwrap_or(&Value::Null)),
        images: row
            .images
            .as_ref()
            .and_then(Value::as_array)
            .map(|images| {
                images
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        workload,
        agent_component,
    })
}

/// `toComplianceTemplates`: the workloads' pod templates (#9880) - each workload a pod
/// would be named by. A Job a CronJob runs folds into the CronJob, and a Deployment's
/// ReplicaSet into the Deployment; which of them run no pod is the scoring's to say.
pub fn to_compliance_templates(
    rows: &[KubernetesComplianceObjectRow],
) -> Vec<KubernetesComplianceTemplate> {
    rows.iter()
        .filter_map(|row| {
            let name = row.name.clone().filter(|name| !name.is_empty())?;
            if !KUBERNETES_TEMPLATE_KINDS.contains(&row.kind.as_str()) {
                return None;
            }
            let row_owners = owners(row.owner_references.as_ref());
            if row.kind == "Job" && row_owners.iter().any(|owner| owner.kind == "CronJob") {
                return None;
            }
            if row.kind == "ReplicaSet" && !row_owners.is_empty() {
                return None;
            }
            Some(KubernetesComplianceTemplate {
                workload: KubernetesComplianceObject {
                    kind: row.kind.clone(),
                    namespace: row.namespace_key.clone().unwrap_or_default(),
                    name,
                },
                security: to_pod_security(row.security.as_ref().unwrap_or(&Value::Null)),
                // The agent's own workload says so, from its template too (#9929).
                agent_component: get_one_uptime_agent_component(
                    &row.kind,
                    Some(&read_labels(row.labels.as_ref())),
                ),
            })
        })
        .collect()
}

/// The policy objects of a cluster, as `toPolicySnapshot` gives them to the snapshot.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KubernetesCompliancePolicySnapshot {
    /// `roles`.
    pub roles: Vec<KubernetesComplianceRole>,
    /// `bindings`.
    pub bindings: Vec<KubernetesComplianceBinding>,
    /// `serviceAccounts`.
    pub service_accounts: Vec<KubernetesComplianceServiceAccount>,
    /// `networkPolicies`.
    pub network_policies: Vec<KubernetesComplianceNetworkPolicy>,
}

/// `toPolicySnapshot`: the policy objects of a cluster, as the scoring reads them.
pub fn to_policy_snapshot(
    rows: &[KubernetesComplianceObjectRow],
) -> KubernetesCompliancePolicySnapshot {
    let mut snapshot = KubernetesCompliancePolicySnapshot::default();
    for row in rows {
        let namespace = row.namespace_key.clone().unwrap_or_default();
        let Some(name) = row.name.clone().filter(|name| !name.is_empty()) else {
            continue;
        };
        let spec = row.spec.as_ref().unwrap_or(&Value::Null);
        match row.kind.as_str() {
            "Role" | "ClusterRole" => snapshot.roles.push(KubernetesComplianceRole {
                kind: row.kind.clone(),
                namespace: if row.kind == "Role" {
                    namespace
                } else {
                    String::new()
                },
                name,
                labels: Some(read_labels(row.labels.as_ref())),
                spec: KubernetesRoleSpec::read(spec),
            }),
            "RoleBinding" | "ClusterRoleBinding" => {
                snapshot.bindings.push(KubernetesComplianceBinding {
                    kind: row.kind.clone(),
                    namespace: if row.kind == "RoleBinding" {
                        namespace
                    } else {
                        String::new()
                    },
                    name,
                    labels: Some(read_labels(row.labels.as_ref())),
                    spec: KubernetesRoleBindingSpec::read(spec),
                })
            }
            "ServiceAccount" => {
                snapshot
                    .service_accounts
                    .push(KubernetesComplianceServiceAccount {
                        namespace,
                        name,
                        spec: KubernetesServiceAccountSpec::read(spec),
                    })
            }
            "NetworkPolicy" => snapshot
                .network_policies
                .push(KubernetesComplianceNetworkPolicy {
                    namespace,
                    name,
                    spec: to_network_policy_spec(spec),
                }),
            _ => {}
        }
    }
    snapshot
}

/// `summarizeNamespaces`: every namespace that runs pods, the most pods first (then by
/// name, as `localeCompare` orders it), with its Pod Security Admission levels.
pub fn summarize_namespaces(
    pods: &[KubernetesCompliancePod],
    namespaces: &[(String, KubernetesLabels)],
) -> Vec<KubernetesComplianceNamespace> {
    // The pods' namespaces in the order they came, as a Map keeps them.
    let mut pod_counts: Vec<(&str, u64)> = Vec::new();
    let mut positions: HashMap<&str, usize> = HashMap::new();
    for pod in pods {
        let at = *positions.entry(pod.namespace.as_str()).or_insert_with(|| {
            pod_counts.push((pod.namespace.as_str(), 0));
            pod_counts.len() - 1
        });
        if let Some((_, count)) = pod_counts.get_mut(at) {
            *count += 1;
        }
    }
    let labels_of: BTreeMap<&str, &KubernetesLabels> = namespaces
        .iter()
        .map(|(name, labels)| (name.as_str(), labels))
        .collect();
    let level = |labels: Option<&&KubernetesLabels>, mode: &str| {
        labels
            .and_then(|labels| labels.get(&format!("{POD_SECURITY_LABEL_PREFIX}{mode}")))
            .filter(|level| !level.is_empty())
            .cloned()
    };
    let mut summaries: Vec<KubernetesComplianceNamespace> = pod_counts
        .into_iter()
        .filter(|(name, _)| !name.is_empty())
        .map(|(name, pod_count)| {
            let labels = labels_of.get(name);
            KubernetesComplianceNamespace {
                name: name.to_string(),
                pod_count,
                enforce: level(labels, "enforce"),
                audit: level(labels, "audit"),
                warn: level(labels, "warn"),
            }
        })
        .collect();
    summaries.sort_by(|a, b| {
        b.pod_count
            .cmp(&a.pod_count)
            .then_with(|| locale_compare_default(&a.name, &b.name))
    });
    summaries
}

/// `isManagedControlPlane`: whether a platform runs the cluster's control plane for its
/// owner - a managed Kubernetes platform's label, OpenShift's not among them.
pub fn is_managed_control_plane(provider: Option<&str>) -> bool {
    provider.is_some_and(|provider| {
        !provider.is_empty()
            && KUBERNETES_CLOUD_PLATFORM_PROVIDERS
                .iter()
                .any(|(_, label)| *label != OPENSHIFT_KUBERNETES_PROVIDER && *label == provider)
    })
}

/// `withTurnedOff`: each framework with what is turned off of it and the findings
/// accepted for one object (#9874), each the latest first.
pub fn with_turned_off(
    frameworks: Vec<KubernetesComplianceFrameworkResult>,
    turned_off: &[KubernetesComplianceTurnedOff],
    acceptances: &[KubernetesComplianceAcceptanceEntry],
) -> Vec<KubernetesComplianceFrameworkResponse> {
    frameworks
        .into_iter()
        .map(|result| KubernetesComplianceFrameworkResponse {
            turned_off: turned_off
                .iter()
                .filter(|entry| entry.framework == result.framework)
                .cloned()
                .collect(),
            acceptances: Some(
                acceptances
                    .iter()
                    .filter(|entry| entry.framework == result.framework)
                    .cloned()
                    .collect(),
            ),
            result,
        })
        .collect()
}

/// A `DataSecurityComplianceSetting` row of the cluster, as the three readers below read
/// it: each reads the columns its doc names, and leaves the others `None`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KubernetesComplianceSettingRow {
    /// `_id`.
    pub id: Option<String>,
    /// `framework`.
    pub framework: Option<String>,
    /// `requirement`.
    pub requirement: Option<String>,
    /// `namespace`.
    pub namespace: Option<String>,
    /// `objectKind`.
    pub object_kind: Option<String>,
    /// `objectName`.
    pub object_name: Option<String>,
    /// `isEnabled`.
    pub is_enabled: Option<bool>,
    /// `note`.
    pub note: Option<String>,
    /// `expiresAt`.
    pub expires_at: Option<DateTime<Utc>>,
    /// `turnedOffAt`.
    pub turned_off_at: Option<DateTime<Utc>>,
    /// `turnedOffByUser.name`: the User the row's `turnedOffByUserId` names.
    pub turned_off_by_name: Option<String>,
    /// `turnedOffByUser.email`.
    pub turned_off_by_email: Option<String>,
}

/// `(value || "").trim()`.
fn trimmed(value: Option<&str>) -> &str {
    trim(value.unwrap_or(""))
}

/// `Boolean(text)` of a trimmed value, as an `Option`.
fn non_empty(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_string())
}

/// `new Date(time).toISOString()`.
fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `isAcceptanceSetting`: whether a setting accepts one object's finding (#9874) - it
/// names the object. The settings that turn a framework or a control off name none.
pub fn is_acceptance_setting(object_name: Option<&str>) -> bool {
    !trimmed(object_name).is_empty()
}

/// `readAcceptedObject`: the object an accepted finding names, as a finding names it - a
/// namespaced object in its namespace (a Namespace in its own), a cluster-scoped one in
/// none; `None` for a row that names no object a finding can.
pub fn read_accepted_object(
    object_kind: Option<&str>,
    object_name: Option<&str>,
    namespace: Option<&str>,
) -> Option<KubernetesComplianceObject> {
    let kind = trimmed(object_kind);
    let name = trimmed(object_name);
    if name.is_empty() || !is_kubernetes_compliance_object_kind(kind) {
        return None;
    }
    let namespace = if is_cluster_scoped_compliance_object_kind(kind) {
        ""
    } else {
        match trimmed(namespace) {
            "" if kind == "Namespace" => name,
            namespace => namespace,
        }
    };
    Some(KubernetesComplianceObject {
        kind: kind.to_string(),
        namespace: namespace.to_string(),
        name: name.to_string(),
    })
}

/// `getAcceptancesInForce`: the acceptances in force, as the scoring reads them - expired
/// ones accept nothing, and their findings fail again.
pub fn get_acceptances_in_force(
    entries: &[KubernetesComplianceAcceptanceEntry],
) -> Vec<KubernetesComplianceAcceptance> {
    entries
        .iter()
        .filter(|entry| !entry.is_expired)
        .map(|entry| KubernetesComplianceAcceptance {
            id: entry.id.clone(),
            framework: entry.framework,
            requirement: entry.requirement.clone().unwrap_or_default(),
            object: entry.object.clone(),
        })
        .collect()
}

/// `getObjectsOnCluster`: the objects the inventory holds now, by key - every pod's
/// workload, every workload, every policy object, every namespace and node. An
/// acceptance whose object is none of them names one that is gone from the cluster.
pub fn get_objects_on_cluster<'a>(
    pods: &[KubernetesCompliancePod],
    rows: impl IntoIterator<Item = &'a KubernetesComplianceObjectRow>,
) -> BTreeSet<String> {
    let mut keys: BTreeSet<String> = pods
        .iter()
        .map(|pod| get_compliance_object_key(&pod.workload))
        .collect();
    for row in rows {
        let Some(name) = row.name.as_deref().filter(|name| !name.is_empty()) else {
            continue;
        };
        let namespace = if row.kind == "Namespace" {
            name
        } else if is_cluster_scoped_compliance_object_kind(&row.kind) {
            ""
        } else {
            row.namespace_key.as_deref().unwrap_or("")
        };
        keys.insert(get_compliance_object_key(&KubernetesComplianceObject {
            kind: row.kind.clone(),
            namespace: namespace.to_string(),
            name: name.to_string(),
        }));
    }
    keys
}

/// The framework a setting row names, when it is one of a cluster's own.
fn framework_of(row: &KubernetesComplianceSettingRow) -> Option<KubernetesComplianceFramework> {
    row.framework
        .as_deref()
        .and_then(KubernetesComplianceFramework::parse)
}

/// Who turned a setting off: their name, else their email; `None` for an API key.
fn turned_off_by(row: &KubernetesComplianceSettingRow) -> Option<String> {
    row.turned_off_by_name
        .clone()
        .filter(|name| !name.is_empty())
        .or_else(|| {
            row.turned_off_by_email
                .clone()
                .filter(|email| !email.is_empty())
        })
}

/// `readSettings` after its read: the cluster's settings of its own frameworks, oldest
/// first, the last one wins; an accepted finding turns nothing off.
///
/// Its read (`DataSecurityComplianceSettingService.findBy`, as root): the
/// `DataSecurityComplianceSetting` rows with `projectId` = the project, `resourceType` =
/// `'KubernetesCluster'`, `resourceId` = the cluster, not deleted (`deletedAt IS NULL`),
/// `ORDER BY "createdAt" ASC`, `LIMIT` [`MAX_SETTINGS`]; columns `_id`, `framework`,
/// `requirement`, `namespace`, `objectName`, `isEnabled`.
pub fn read_settings(rows: &[KubernetesComplianceSettingRow]) -> Vec<KubernetesComplianceSetting> {
    rows.iter()
        .filter(|row| !is_acceptance_setting(row.object_name.as_deref()))
        .filter_map(|row| {
            Some(KubernetesComplianceSetting {
                framework: framework_of(row)?,
                requirement: trimmed(row.requirement.as_deref()).to_string(),
                namespace: trimmed(row.namespace.as_deref()).to_string(),
                is_enabled: row.is_enabled != Some(false),
            })
        })
        .collect()
}

/// `readTurnedOff` after its read: what is turned off of the cluster's frameworks, with
/// why and by whom, the latest first.
///
/// Its read: the `DataSecurityComplianceSetting` rows with `projectId` = the project,
/// `resourceType` = `'KubernetesCluster'`, `resourceId` = the cluster, `isEnabled` =
/// false, not deleted, `ORDER BY "updatedAt" DESC`, `LIMIT` [`MAX_SETTINGS`]; columns
/// `_id`, `framework`, `requirement`, `namespace`, `objectName`, `note`, `turnedOffAt`,
/// and the `name` and `email` of the `User` its `turnedOffByUserId` names (a LEFT JOIN).
/// `readAcceptances` reads the same rows (with `objectKind` and `expiresAt` too): one
/// read of the union of their columns serves both.
pub fn read_turned_off(
    rows: &[KubernetesComplianceSettingRow],
    cluster_id: &str,
    cluster_name: &str,
) -> Vec<KubernetesComplianceTurnedOff> {
    let mut entries: Vec<KubernetesComplianceTurnedOff> = rows
        .iter()
        .filter(|row| !is_acceptance_setting(row.object_name.as_deref()))
        .filter_map(|row| {
            let id = row.id.clone().filter(|id| !id.is_empty())?;
            Some(KubernetesComplianceTurnedOff {
                id,
                framework: framework_of(row)?,
                resource: DataSecurityResourceRef {
                    kind: DataStoreResourceKind::KubernetesCluster,
                    id: cluster_id.to_string(),
                    name: cluster_name.to_string(),
                },
                requirement: non_empty(trimmed(row.requirement.as_deref())),
                namespace: non_empty(trimmed(row.namespace.as_deref())),
                note: trimmed(row.note.as_deref()).to_string(),
                turned_off_at: row.turned_off_at.map(iso),
                turned_off_by: turned_off_by(row),
            })
        })
        .collect();
    entries.sort_by(|a, b| {
        locale_compare_default(
            b.turned_off_at.as_deref().unwrap_or(""),
            a.turned_off_at.as_deref().unwrap_or(""),
        )
    });
    entries
}

/// `readAcceptances` after its read: the findings accepted for one object (#9874), with
/// why, who accepted each and when, and until when - the latest first, expired ones too,
/// so they stay listed and can be revoked. Each says whether its object is still on the
/// cluster.
///
/// Its read: the same rows as [`read_turned_off`]'s (`isEnabled` = false, `ORDER BY
/// "updatedAt" DESC`, `LIMIT` [`MAX_SETTINGS`]); columns `_id`, `framework`,
/// `requirement`, `namespace`, `objectKind`, `objectName`, `note`, `expiresAt`,
/// `turnedOffAt`, and the `name` and `email` of the `User` its `turnedOffByUserId` names.
pub fn read_acceptances(
    rows: &[KubernetesComplianceSettingRow],
    now: DateTime<Utc>,
    objects_on_cluster: &BTreeSet<String>,
) -> Vec<KubernetesComplianceAcceptanceEntry> {
    let mut entries: Vec<KubernetesComplianceAcceptanceEntry> = rows
        .iter()
        .filter_map(|row| {
            let object = if is_acceptance_setting(row.object_name.as_deref()) {
                read_accepted_object(
                    row.object_kind.as_deref(),
                    row.object_name.as_deref(),
                    row.namespace.as_deref(),
                )
            } else {
                None
            }?;
            let id = row.id.clone().filter(|id| !id.is_empty())?;
            let framework = framework_of(row)?;
            Some(KubernetesComplianceAcceptanceEntry {
                id,
                framework,
                requirement: non_empty(trimmed(row.requirement.as_deref())),
                is_on_cluster: objects_on_cluster.contains(&get_compliance_object_key(&object)),
                object,
                note: trimmed(row.note.as_deref()).to_string(),
                accepted_at: row.turned_off_at.map(iso),
                accepted_by: turned_off_by(row),
                expires_at: row.expires_at.map(iso),
                is_expired: !is_kubernetes_acceptance_in_force(row.expires_at, now),
            })
        })
        .collect();
    entries.sort_by(|a, b| {
        locale_compare_default(
            b.accepted_at.as_deref().unwrap_or(""),
            a.accepted_at.as_deref().unwrap_or(""),
        )
    });
    entries
}

// ---------------------------------------------------------------------------
// What `readCompliance` reads: its statements, verbatim, and the rows they return
// ---------------------------------------------------------------------------

/// The pods, each one's spec read once (#12345): its security block, service account
/// and images, and the node and block kube-bench's pods carry (#9873), all from one copy
/// made in the subquery (each `->` on the stored column would fetch the whole spec from
/// its TOAST table again); `OFFSET 0` keeps the planner from folding the subquery back
/// in. `$1` the project, `$2` the cluster, `$3` [`MAX_COMPLIANCE_PODS`] + 1. Its rows are
/// [`KubernetesCompliancePodScanRow`]s.
pub const POD_ROWS_SQL: &str = r#"SELECT "namespaceKey", "name", "labels", "ownerReferences",
              "spec"->'security' AS "security",
              "spec"->>'serviceAccountName' AS "serviceAccountName",
              jsonb_path_query_array("spec", '$.containers[*].image') AS "images",
              "spec"->>'nodeName' AS "nodeName",
              "spec"->'nodeBenchmark' AS "nodeBenchmark"
         FROM (SELECT "namespaceKey", "name", "labels", "ownerReferences",
                      COALESCE("spec", '{}'::jsonb) || '{}'::jsonb AS "spec"
                 FROM "KubernetesResource"
                WHERE "projectId" = $1 AND "kubernetesClusterId" = $2
                  AND "kind" = 'Pod' AND "deletedAt" IS NULL
               OFFSET 0) AS "pod"
        ORDER BY "namespaceKey", "name"
        LIMIT $3"#;

/// The workloads, with their pod templates' blocks (#9880), and the Jobs. `$1` the
/// project, `$2` the cluster, `$3` [`KUBERNETES_TEMPLATE_KINDS`] (a text array), `$4`
/// [`MAX_COMPLIANCE_WORKLOADS`]. Its rows are [`KubernetesComplianceObjectRow`]s.
pub const WORKLOAD_ROWS_SQL: &str = r#"SELECT "kind", "namespaceKey", "name", "labels", "ownerReferences",
                "spec"->'security' AS "security"
           FROM "KubernetesResource"
          WHERE "projectId" = $1 AND "kubernetesClusterId" = $2
            AND "kind" = ANY($3) AND "deletedAt" IS NULL
          ORDER BY "kind", "namespaceKey", "name"
          LIMIT $4"#;

/// The namespaces. `$1` the project, `$2` the cluster, `$3` [`MAX_POLICY_OBJECTS`]. Its
/// rows are [`KubernetesComplianceObjectRow`]s.
pub const NAMESPACE_ROWS_SQL: &str = r#"SELECT "kind", "namespaceKey", "name", "labels"
           FROM "KubernetesResource"
          WHERE "projectId" = $1 AND "kubernetesClusterId" = $2
            AND "kind" = 'Namespace' AND "deletedAt" IS NULL
          LIMIT $3"#;

/// The nodes and their kubelets' versions. `$1` the project, `$2` the cluster, `$3`
/// [`MAX_POLICY_OBJECTS`]. Its rows are [`KubernetesComplianceNodeVersionRow`]s.
pub const NODE_VERSION_ROWS_SQL: &str = r#"SELECT "name", "status"->'nodeInfo'->>'kubeletVersion' AS "kubeletVersion"
           FROM "KubernetesResource"
          WHERE "projectId" = $1 AND "kubernetesClusterId" = $2
            AND "kind" = 'Node' AND "deletedAt" IS NULL
          LIMIT $3"#;

/// kube-bench's runs read on their own (#9873), only when [`POD_ROWS_SQL`] returned more
/// than [`MAX_COMPLIANCE_PODS`] rows, so none past the cap is missed. `$1` the project,
/// `$2` the cluster, `$3` [`MAX_POLICY_OBJECTS`]. Its rows are
/// [`KubernetesNodeBenchmarkPodRow`]s.
pub const NODE_BENCHMARK_ROWS_SQL: &str = r#"SELECT "namespaceKey", "name",
                    "spec"->>'nodeName' AS "nodeName",
                    "spec"->'nodeBenchmark' AS "nodeBenchmark"
               FROM "KubernetesResource"
              WHERE "projectId" = $1 AND "kubernetesClusterId" = $2
                AND "kind" = 'Pod' AND "deletedAt" IS NULL
                AND "spec"->'nodeBenchmark' IS NOT NULL
              LIMIT $3"#;

/// The policy objects. `$1` the project, `$2` the cluster, `$3` [`POLICY_KINDS`] (a text
/// array), `$4` [`MAX_POLICY_OBJECTS`] times the six kinds. Its rows are
/// [`KubernetesComplianceObjectRow`]s.
pub const POLICY_ROWS_SQL: &str = r#"SELECT "kind", "namespaceKey", "name", "labels", "spec"
         FROM "KubernetesResource"
        WHERE "projectId" = $1 AND "kubernetesClusterId" = $2
          AND "kind" = ANY($3) AND "deletedAt" IS NULL
        LIMIT $4"#;

/// Whether [`NODE_BENCHMARK_ROWS_SQL`] is read: the pods read past the cap.
pub fn needs_node_benchmark_rows(pod_rows: usize) -> bool {
    pod_rows > MAX_COMPLIANCE_PODS
}

/// A row of [`POD_ROWS_SQL`] (Node's `KubernetesCompliancePodScanRow`): a pod as the
/// scoring reads it, with kube-bench's node and block.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KubernetesCompliancePodScanRow {
    /// The pod's columns.
    #[serde(flatten)]
    pub pod: KubernetesCompliancePodRow,
    /// `nodeName`.
    pub node_name: Option<String>,
    /// `nodeBenchmark`.
    pub node_benchmark: Option<Value>,
}

impl KubernetesCompliancePodScanRow {
    /// The row as kube-bench's runs are read from it.
    pub fn node_benchmark_row(&self) -> KubernetesNodeBenchmarkPodRow {
        KubernetesNodeBenchmarkPodRow {
            namespace_key: self.pod.namespace_key.clone(),
            name: self.pod.name.clone(),
            node_name: self.node_name.clone(),
            node_benchmark: self.node_benchmark.clone(),
        }
    }
}

/// A row of [`NODE_VERSION_ROWS_SQL`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KubernetesComplianceNodeVersionRow {
    /// `name`.
    pub name: Option<String>,
    /// `kubeletVersion`.
    pub kubelet_version: Option<String>,
}

/// The cluster an answer is of (`readCompliance`'s `cluster`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KubernetesComplianceCluster {
    /// `id`.
    pub id: String,
    /// `name`.
    pub name: String,
    /// `provider`: as the cluster's record holds it.
    pub provider: Option<String>,
}

/// Everything `readCompliance` read, from which [`compliance_response`] works out the
/// answer: the rows of its statements above, and the cluster's
/// `DataSecurityComplianceSetting` rows as [`read_settings`] and [`read_turned_off`] /
/// [`read_acceptances`] read them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KubernetesComplianceInputs {
    /// The cluster.
    pub cluster: KubernetesComplianceCluster,
    /// The time an accepted finding's expiry is read against.
    pub now: DateTime<Utc>,
    /// [`POD_ROWS_SQL`]'s rows, at most [`MAX_COMPLIANCE_PODS`] + 1.
    pub pod_rows: Vec<KubernetesCompliancePodScanRow>,
    /// [`WORKLOAD_ROWS_SQL`]'s rows.
    pub workload_rows: Vec<KubernetesComplianceObjectRow>,
    /// [`NAMESPACE_ROWS_SQL`]'s rows.
    pub namespace_rows: Vec<KubernetesComplianceObjectRow>,
    /// [`NODE_VERSION_ROWS_SQL`]'s rows.
    pub node_version_rows: Vec<KubernetesComplianceNodeVersionRow>,
    /// [`NODE_BENCHMARK_ROWS_SQL`]'s rows, read only when
    /// [`needs_node_benchmark_rows`]; otherwise `None`, and they come from the pod rows.
    pub node_benchmark_rows: Option<Vec<KubernetesNodeBenchmarkPodRow>>,
    /// [`POLICY_ROWS_SQL`]'s rows.
    pub policy_rows: Vec<KubernetesComplianceObjectRow>,
    /// The rows [`read_settings`] reads.
    pub setting_rows: Vec<KubernetesComplianceSettingRow>,
    /// The rows [`read_turned_off`] and [`read_acceptances`] read (one read serves both).
    pub turned_off_rows: Vec<KubernetesComplianceSettingRow>,
}

/// `readCompliance` after its reads: how the cluster stands against each framework, as
/// the cluster's Compliance page and its API read it - exactly what Node's
/// `readCompliance` answered from the same rows.
///
/// Each pod is folded into its workload ([`to_compliance_pod`]); the workloads that run
/// no pod are read from their templates; kube-bench's runs come from the pod rows, or
/// from [`NODE_BENCHMARK_ROWS_SQL`]'s when the pods passed the cap; the cluster's version
/// is its newest kubelet's; every framework is scored with the settings in force, the
/// acceptances in force and what is turned off listed, the latest first.
pub fn compliance_response(inputs: &KubernetesComplianceInputs) -> KubernetesComplianceResponse {
    let cluster = &inputs.cluster;
    let provider = cluster.provider.as_deref();
    let pod_rows = &inputs.pod_rows;
    let workload_rows = &inputs.workload_rows;
    let job_rows: Vec<KubernetesComplianceObjectRow> = workload_rows
        .iter()
        .filter(|row| row.kind == "Job")
        .cloned()
        .collect();
    // kube-bench's runs (#9873): read with the pods, or past the cap by a query of their own.
    let node_benchmark_rows: Vec<KubernetesNodeBenchmarkPodRow> =
        if needs_node_benchmark_rows(pod_rows.len()) {
            inputs.node_benchmark_rows.clone().unwrap_or_default()
        } else {
            pod_rows
                .iter()
                .filter(|row| {
                    row.node_benchmark
                        .as_ref()
                        .is_some_and(|block| !block.is_null())
                })
                .take(MAX_POLICY_OBJECTS)
                .map(KubernetesCompliancePodScanRow::node_benchmark_row)
                .collect()
        };
    let cron_jobs_by_job = get_cron_jobs_by_job(&job_rows);
    let unowned_replica_sets = get_unowned_replica_sets(workload_rows);
    let agent_components = get_agent_components_by_workload(workload_rows);
    let pods: Vec<KubernetesCompliancePod> = pod_rows
        .iter()
        .take(MAX_COMPLIANCE_PODS)
        .filter_map(|row| {
            to_compliance_pod(
                &row.pod,
                &cron_jobs_by_job,
                &unowned_replica_sets,
                &agent_components,
            )
        })
        .collect();
    let namespaces: Vec<(String, KubernetesLabels)> = inputs
        .namespace_rows
        .iter()
        .filter_map(|row| {
            let name = row.name.clone().filter(|name| !name.is_empty())?;
            Some((name, read_labels(row.labels.as_ref())))
        })
        .collect();
    let cluster_version = get_newest_kubernetes_version(
        inputs
            .node_version_rows
            .iter()
            .map(|row| row.kubelet_version.as_deref()),
    );
    let node_rows: Vec<KubernetesComplianceObjectRow> = inputs
        .node_version_rows
        .iter()
        .map(|row| KubernetesComplianceObjectRow {
            kind: "Node".to_string(),
            name: row.name.clone(),
            ..KubernetesComplianceObjectRow::default()
        })
        .collect();
    let policies = to_policy_snapshot(&inputs.policy_rows);
    // Every cluster has ClusterRoles: none means the agent does not send them.
    let has_policy_objects = policies.roles.iter().any(|role| role.kind == "ClusterRole");
    let trusted_agent_namespaces = get_trusted_one_uptime_agent_namespaces(
        workload_rows,
        &policies.bindings,
        has_policy_objects,
    );
    let snapshot = KubernetesComplianceSnapshot {
        version: get_pod_security_standard_version(cluster_version),
        provider: cluster.provider.clone(),
        pods,
        templates: Some(to_compliance_templates(workload_rows)),
        namespaces: namespaces
            .iter()
            .map(|(name, labels)| SnapshotNamespace {
                name: name.clone(),
                labels: labels.clone(),
            })
            .collect(),
        roles: policies.roles,
        bindings: policies.bindings,
        service_accounts: policies.service_accounts,
        network_policies: policies.network_policies,
        has_policy_objects,
        node_benchmarks: Some(to_node_benchmark_runs(
            &node_benchmark_rows,
            &trusted_agent_namespaces,
        )),
    };
    let settings = read_settings(&inputs.setting_rows);
    let turned_off = read_turned_off(&inputs.turned_off_rows, &cluster.id, &cluster.name);
    let objects_on_cluster = get_objects_on_cluster(
        &snapshot.pods,
        workload_rows
            .iter()
            .chain(&inputs.namespace_rows)
            .chain(&inputs.policy_rows)
            .chain(&node_rows),
    );
    let acceptances = read_acceptances(&inputs.turned_off_rows, inputs.now, &objects_on_cluster);
    let node_scope =
        get_node_benchmark_scope_for_provider(snapshot.node_benchmarks.as_deref(), provider);

    KubernetesComplianceResponse {
        cluster_id: cluster.id.clone(),
        kubernetes_version: cluster_version.map(|version| format_kubernetes_version(&version)),
        standard_version: format_kubernetes_version(&snapshot.version),
        provider: cluster.provider.clone(),
        is_managed_control_plane: is_managed_control_plane(provider),
        pod_count: snapshot.pods.len() as u64,
        pods_read: snapshot
            .pods
            .iter()
            .filter(|pod| pod.security.is_some())
            .count() as u64,
        template_count: Some(
            get_templates_to_score(&snapshot)
                .iter()
                .filter(|template| template.security.is_some())
                .count() as u64,
        ),
        has_policy_objects: snapshot.has_policy_objects,
        policy_engine: find_policy_engine(&snapshot).map(str::to_string),
        is_truncated: pod_rows.len() > MAX_COMPLIANCE_PODS,
        namespaces: summarize_namespaces(&snapshot.pods, &namespaces),
        node_benchmark: summarize_node_benchmark(node_scope.as_ref(), provider),
        frameworks: with_turned_off(
            score_kubernetes_frameworks(
                &snapshot,
                &settings,
                &get_acceptances_in_force(&acceptances),
            ),
            &turned_off,
            &acceptances,
        ),
    }
}

#[cfg(test)]
mod tests;
