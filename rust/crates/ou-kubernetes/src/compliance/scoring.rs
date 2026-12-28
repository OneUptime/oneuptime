//! How a cluster stands against each framework (#9627, Node's
//! `KubernetesComplianceScoring`): its controls scored from the snapshot, with what is
//! turned off and what is accepted left out.

use crate::cluster_provider::KUBERNETES_CLOUD_PLATFORM_PROVIDERS;
use crate::compliance::agent_workloads::{get_node_collector_reads, OneUptimeAgentComponent};
use crate::compliance::api_types::ComplianceRequirementStatus;
use crate::compliance::catalog::{
    get_kubernetes_compliance_controls, kubernetes_compliance_framework_info, to_node_control_info,
    KubernetesComplianceControlInfo, CIS_SCOPE_WITH_NODE_BENCHMARK,
};
use crate::compliance::cis_kubernetes_benchmark::{
    check_cis_pod_control, cis_scored_control, evaluate_cis_cluster_control, CisEvaluation,
    CisPodCheckContext,
};
use crate::compliance::finding::{
    get_compliance_detail_key, get_compliance_object_key, KubernetesComplianceAcceptedFinding,
    KubernetesComplianceAgentObject, KubernetesComplianceDetail, KubernetesComplianceFinding,
    KubernetesComplianceObject,
};
use crate::compliance::framework::{
    KubernetesComplianceFramework, ALL_KUBERNETES_COMPLIANCE_FRAMEWORKS,
};
use crate::compliance::node_benchmark_catalog::get_node_benchmark_control_info;
use crate::compliance::node_benchmark_scoring::{
    get_node_benchmark_check_result, get_node_benchmark_scope_for_provider, get_node_finding,
    is_managed_node_benchmark_family, NodeBenchmarkScope,
};
use crate::compliance::nsa_cisa_hardening::{find_nsa_cisa_control, NsaCisaControl, NsaCisaSource};
use crate::compliance::pod_security_standards::{
    check_pod_security_control, get_pod_security_controls, PodSecurityControl, PodSecurityLevel,
    PodSecurityOptions,
};
use crate::compliance::snapshot::{
    get_templates_to_score, KubernetesCompliancePod, KubernetesComplianceSnapshot,
    KubernetesComplianceTemplate,
};
use crate::js_builtins::{
    locale_compare_default, math_round, serialize_optional_number, sort_code_units, trim, JsRecord,
};
use crate::meaning_keys::with_meaning_key_as_its_word;
use crate::node_benchmark::{
    get_node_benchmark_requirement, read_node_benchmark_requirement, NodeBenchmarkFamily,
};
use crate::pod_security::PodSecurity;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// `MAX_FINDINGS_PER_CONTROL`: the most objects one control's answer lists; how many fail
/// is still counted.
pub const MAX_FINDINGS_PER_CONTROL: usize = 200;

/// `KubernetesComplianceNotEvaluatedReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KubernetesComplianceNotEvaluatedReason {
    /// The agent has reported no pod of the cluster.
    NoPods,
    /// Every namespace that runs pods is turned off for the framework.
    NoPodsInScope,
    /// Its pods were stored before their security fields were kept.
    PodsNotRead,
    /// The agent does not send RBAC, service accounts and network policies.
    PolicyObjectsNotRead,
    /// kube-bench does not run on the cluster: compliance.nodeBenchmark is off (#9873).
    NodeBenchmarkNotRun,
    /// kube-bench ran, but checked it on no node.
    NodeBenchmarkNotChecked,
    /// The benchmark kube-bench ran leaves it to a person's review.
    NodeBenchmarkManual,
    /// The provider runs the cluster's control plane, which no pod reaches.
    ManagedControlPlane,
}

/// `KubernetesComplianceSetting`: a compliance setting as the scoring reads one, oldest
/// first, the last wins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceSetting {
    /// `framework`.
    pub framework: KubernetesComplianceFramework,
    /// `requirement`: a control of the framework; "" for the whole framework.
    pub requirement: String,
    /// `namespace`: a namespace of the cluster; "" for the whole cluster.
    pub namespace: String,
    /// `isEnabled`.
    pub is_enabled: bool,
}

/// `KubernetesComplianceAcceptance`: a finding accepted for an object (#9874).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceAcceptance {
    /// `id`: the setting that accepts it, which the page revokes it by.
    pub id: String,
    /// `framework`.
    pub framework: KubernetesComplianceFramework,
    /// `requirement`: a control of the framework; "" for every control of it.
    pub requirement: String,
    /// `object`.
    pub object: KubernetesComplianceObject,
}

/// `KubernetesComplianceRequirementResult`: one control's result. Its fields are in the
/// order Node's object literal wrote them (`{...base, status, ...}`), which its JSON
/// keeps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceRequirementResult {
    /// `requirement`.
    pub requirement: String,
    /// `title`.
    pub title: String,
    /// `turnedOffNamespaces`: the namespaces it is turned off for.
    pub turned_off_namespaces: Vec<String>,
    /// `status`.
    pub status: ComplianceRequirementStatus,
    /// `notEvaluatedReason`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_evaluated_reason: Option<KubernetesComplianceNotEvaluatedReason>,
    /// `failingCount`: how many objects fail it, what is turned off or accepted left out.
    pub failing_count: u64,
    /// `findings`: the objects that fail it, at most [`MAX_FINDINGS_PER_CONTROL`].
    pub findings: Vec<KubernetesComplianceFinding>,
    /// `acceptedCount`: how many objects are accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_count: Option<u64>,
    /// `accepted`: the objects that fail it but are accepted (#9874), at most
    /// [`MAX_FINDINGS_PER_CONTROL`]; they count as passing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted: Option<Vec<KubernetesComplianceAcceptedFinding>>,
}

/// `KubernetesComplianceFrameworkResult`: how the cluster stands against one framework.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceFrameworkResult {
    /// `framework`.
    pub framework: KubernetesComplianceFramework,
    /// `fullName`.
    pub full_name: String,
    /// `scope`.
    pub scope: String,
    /// `score`: 0 to 100, or `null` when nothing could be evaluated.
    #[serde(serialize_with = "serialize_optional_number")]
    pub score: Option<f64>,
    /// `isTurnedOff`: turned off for the whole cluster.
    pub is_turned_off: bool,
    /// `turnedOffRequirements`: controls turned off for the whole cluster.
    pub turned_off_requirements: Vec<String>,
    /// `turnedOffNamespaces`: namespaces the whole framework is turned off for.
    pub turned_off_namespaces: Vec<String>,
    /// `workloadsEvaluated`: workloads whose pods - or, running none, whose pod template
    /// (#9880) - were read, outside the namespaces turned off.
    pub workloads_evaluated: u64,
    /// `workloadsPassing`: of those, the ones no pod control fails, what is accepted left
    /// out.
    pub workloads_passing: u64,
    /// `workloadsFromTemplates`: of those, the ones read from their pod template.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workloads_from_templates: Option<u64>,
    /// `acceptedCount`: findings accepted, over every control (#9874).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_count: Option<u64>,
    /// `podsNotRead`: pods stored before their security fields were kept.
    pub pods_not_read: u64,
    /// `failingByNamespace`: failing objects by namespace, in the order JavaScript wrote
    /// the object (as each namespace first held a failing object).
    pub failing_by_namespace: JsRecord<u64>,
    /// `requirements`.
    pub requirements: Vec<KubernetesComplianceRequirementResult>,
}

/// `MAX_DETAILS_PER_FINDING`: the most details one object of a control keeps.
const MAX_DETAILS_PER_FINDING: usize = 25;

// ---------------------------------------------------------------------------
// What a framework's settings turn off
// ---------------------------------------------------------------------------

/// `Exclusions`: what one framework's settings turn off. Node holds them in sets whose
/// order never shows (each is sorted, or only asked whether it holds something).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KubernetesComplianceExclusions {
    /// `isTurnedOff`: the framework is turned off for the whole cluster.
    pub is_turned_off: bool,
    /// `turnedOffRequirements`: the controls turned off for the whole cluster.
    pub turned_off_requirements: BTreeSet<String>,
    /// `turnedOffNamespaces`: the namespaces the whole framework is turned off for.
    pub turned_off_namespaces: BTreeSet<String>,
    /// `requirementNamespaces`: each control, and the namespaces it is turned off for.
    pub requirement_namespaces: BTreeMap<String, BTreeSet<String>>,
}

/// `getSettingKey`: what a setting is about, joined as Node joins it (so two settings
/// whose words make the same key are about the same thing, as they were in Node).
fn get_setting_key(setting: &KubernetesComplianceSetting) -> String {
    [
        setting.framework.as_str(),
        trim(&setting.requirement),
        trim(&setting.namespace),
    ]
    .join("|")
}

/// `getKubernetesComplianceExclusions`: what one framework's settings turn off, the last
/// setting for each thing winning.
pub fn get_kubernetes_compliance_exclusions(
    framework: KubernetesComplianceFramework,
    settings: &[KubernetesComplianceSetting],
) -> KubernetesComplianceExclusions {
    let mut effective: BTreeMap<String, &KubernetesComplianceSetting> = BTreeMap::new();
    for setting in settings
        .iter()
        .filter(|setting| setting.framework == framework)
    {
        effective.insert(get_setting_key(setting), setting);
    }
    let mut exclusions = KubernetesComplianceExclusions::default();
    for setting in effective.values().filter(|setting| !setting.is_enabled) {
        let requirement = trim(&setting.requirement).to_string();
        let namespace = trim(&setting.namespace).to_string();
        match (requirement.is_empty(), namespace.is_empty()) {
            (true, true) => exclusions.is_turned_off = true,
            (false, true) => {
                exclusions.turned_off_requirements.insert(requirement);
            }
            (true, false) => {
                exclusions.turned_off_namespaces.insert(namespace);
            }
            (false, false) => {
                exclusions
                    .requirement_namespaces
                    .entry(requirement)
                    .or_default()
                    .insert(namespace);
            }
        }
    }
    exclusions
}

/// `isLeftOut`: whether what a namespace holds is left out of a control - the framework
/// or the control is turned off for it. A cluster-wide object belongs to no namespace.
fn is_left_out(
    exclusions: &KubernetesComplianceExclusions,
    requirement: &str,
    namespace: &str,
) -> bool {
    !namespace.is_empty()
        && (exclusions.turned_off_namespaces.contains(namespace)
            || exclusions
                .requirement_namespaces
                .get(requirement)
                .is_some_and(|namespaces| namespaces.contains(namespace)))
}

/// `getPodSecurityLevel`: the Pod Security Standards level a framework is, or `None`
/// for any other.
fn get_pod_security_level(framework: KubernetesComplianceFramework) -> Option<PodSecurityLevel> {
    match framework {
        KubernetesComplianceFramework::PssBaseline => Some(PodSecurityLevel::Baseline),
        KubernetesComplianceFramework::PssRestricted => Some(PodSecurityLevel::Restricted),
        KubernetesComplianceFramework::CisKubernetes
        | KubernetesComplianceFramework::NsaCisaHardening => None,
    }
}

/// `KUBERNETES_CLOUD_PLATFORM_PROVIDERS[platform]`.
fn cloud_platform_provider(platform: &str) -> Option<&'static str> {
    KUBERNETES_CLOUD_PLATFORM_PROVIDERS
        .iter()
        .find(|(key, _)| *key == platform)
        .map(|(_, provider)| *provider)
}

/// `getProviderNodeBenchmarkFamily`: the family of a managed platform's own benchmark, by
/// the provider the agent names - its control plane is the provider's.
fn get_provider_node_benchmark_family(provider: Option<&str>) -> Option<NodeBenchmarkFamily> {
    let provider = provider?;
    [
        ("aws_eks", NodeBenchmarkFamily::Eks),
        ("gcp_kubernetes_engine", NodeBenchmarkFamily::Gke),
        ("azure_aks", NodeBenchmarkFamily::Aks),
    ]
    .into_iter()
    .find(|(platform, _)| cloud_platform_provider(platform) == Some(provider))
    .map(|(_, family)| family)
}

/// `getScoredControls`: the controls a framework is scored on, at the cluster's version -
/// for the CIS benchmark, its API controls and then the node and control plane controls
/// kube-bench scored, in the benchmark's order.
fn get_scored_controls(
    framework: KubernetesComplianceFramework,
    snapshot: &KubernetesComplianceSnapshot,
    node_scope: Option<&NodeBenchmarkScope>,
) -> Vec<KubernetesComplianceControlInfo> {
    let controls = get_kubernetes_compliance_controls(framework);
    if framework == KubernetesComplianceFramework::CisKubernetes {
        return match node_scope {
            Some(scope) => controls
                .into_iter()
                .chain(scope.checks.iter().map(|check_id| {
                    to_node_control_info(&get_node_benchmark_control_info(scope.family, check_id))
                }))
                .collect(),
            None => controls,
        };
    }
    let Some(level) = get_pod_security_level(framework) else {
        return controls;
    };
    let at_version = get_pod_security_controls(level, &snapshot.version);
    controls
        .into_iter()
        .filter(|control| {
            PodSecurityControl::parse(&control.requirement)
                .is_some_and(|control| at_version.contains(&control))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// The pod controls: one finding per workload
// ---------------------------------------------------------------------------

/// `PodCheck`: what a pod - or a pod template - of a namespace fails a pod control by.
type PodCheck<'a> = dyn Fn(&PodSecurity, &str) -> Vec<KubernetesComplianceDetail> + 'a;

/// `getStandardPodCheck`: a Pod Security Standards control, or a CIS pod control, as a
/// pod check - the pod's own fields, read as the standard reads them, at the cluster's
/// version.
fn get_standard_pod_check<'a>(
    framework: KubernetesComplianceFramework,
    requirement: &'a str,
    snapshot: &KubernetesComplianceSnapshot,
) -> impl Fn(&PodSecurity, &str) -> Vec<KubernetesComplianceDetail> + 'a {
    let level = get_pod_security_level(framework);
    let control = PodSecurityControl::parse(requirement);
    let version = snapshot.version;
    move |security: &PodSecurity, namespace: &str| match level {
        Some(level) => control
            .map(|control| {
                check_pod_security_control(
                    control,
                    security,
                    &PodSecurityOptions { level, version },
                )
            })
            .unwrap_or_default(),
        None => check_cis_pod_control(
            requirement,
            security,
            &CisPodCheckContext { namespace, version },
        ),
    }
}

/// `details.set(getComplianceDetailKey(detail), detail)`: a detail kept once by its key,
/// a later one of the same key in the earlier's place.
fn set_detail(
    details: &mut Vec<(String, KubernetesComplianceDetail)>,
    detail: KubernetesComplianceDetail,
) {
    let key = get_compliance_detail_key(&detail);
    match details.iter_mut().find(|(each, _)| *each == key) {
        Some(entry) => entry.1 = detail,
        None => details.push((key, detail)),
    }
}

/// `WorkloadFinding`: what a workload's failing pods fail a control by.
struct WorkloadFinding {
    object: KubernetesComplianceObject,
    details: Vec<(String, KubernetesComplianceDetail)>,
    pod_count: u64,
    agent_component: Option<OneUptimeAgentComponent>,
    /// The node paths its failing pods mount, for what the node collector reads (#12522).
    host_paths: BTreeSet<String>,
}

/// `getHostPaths`: the paths of the node a pod mounts with hostPath volumes.
fn get_host_paths(security: &PodSecurity) -> Vec<String> {
    security
        .volumes
        .iter()
        .filter(|volume| volume.volume_type == "hostPath")
        .filter_map(|volume| volume.host_path.as_deref().filter(|path| !path.is_empty()))
        .map(str::to_string)
        .collect()
}

/// `withAgentComponent`: a workload the agent's chart made says whose it is (#9929), and
/// the node collector what its pods read from the node, by the paths they mount (#12522).
fn with_agent_component(
    mut finding: KubernetesComplianceFinding,
    component: Option<OneUptimeAgentComponent>,
    host_paths: &[String],
) -> KubernetesComplianceFinding {
    let Some(component) = component else {
        return finding;
    };
    finding.one_uptime_agent = Some(KubernetesComplianceAgentObject {
        nodes_proxy_reasons: Vec::new(),
        installed_as: None,
        component: Some(component),
        node_reads: (component == OneUptimeAgentComponent::NodeCollector)
            .then(|| get_node_collector_reads(host_paths.iter().map(|path| Some(path.as_str())))),
    });
    finding
}

/// `getPodControlFindings`: the failures of one pod check, one finding per workload - its
/// pods', or for a workload that runs none, its pod template's (#9880), said to be so.
fn get_pod_control_findings(
    check: &PodCheck<'_>,
    pods: &[&KubernetesCompliancePod],
    templates: &[&KubernetesComplianceTemplate],
) -> Vec<KubernetesComplianceFinding> {
    let mut by_workload: Vec<WorkloadFinding> = Vec::new();
    let mut positions: HashMap<String, usize> = HashMap::new();
    for pod in pods {
        let Some(security) = &pod.security else {
            continue;
        };
        let mut details = check(security, &pod.namespace);
        if security.truncated == Some(true) {
            details.push(KubernetesComplianceDetail {
                field: "spec.truncated".to_string(),
                value: Some("true".to_string()),
                ..KubernetesComplianceDetail::default()
            });
        }
        if details.is_empty() {
            continue;
        }
        let at = *positions
            .entry(get_compliance_object_key(&pod.workload))
            .or_insert_with(|| {
                by_workload.push(WorkloadFinding {
                    object: pod.workload.clone(),
                    details: Vec::new(),
                    pod_count: 0,
                    agent_component: pod.agent_component,
                    host_paths: BTreeSet::new(),
                });
                by_workload.len() - 1
            });
        let Some(finding) = by_workload.get_mut(at) else {
            continue;
        };
        finding.pod_count += 1;
        finding.host_paths.extend(get_host_paths(security));
        for detail in details {
            if finding.details.len() < MAX_DETAILS_PER_FINDING {
                set_detail(&mut finding.details, detail);
            }
        }
    }
    let mut findings: Vec<KubernetesComplianceFinding> = by_workload
        .into_iter()
        .map(|finding| {
            let host_paths: Vec<String> = finding.host_paths.into_iter().collect();
            with_agent_component(
                KubernetesComplianceFinding {
                    object: finding.object,
                    details: finding
                        .details
                        .into_iter()
                        .map(|(_, detail)| detail)
                        .collect(),
                    pod_count: Some(finding.pod_count),
                    ..KubernetesComplianceFinding::default()
                },
                finding.agent_component,
                &host_paths,
            )
        })
        .collect();
    for template in templates {
        let Some(security) = &template.security else {
            continue;
        };
        let mut details: Vec<(String, KubernetesComplianceDetail)> = Vec::new();
        for detail in check(security, &template.workload.namespace) {
            if details.len() < MAX_DETAILS_PER_FINDING {
                set_detail(&mut details, detail);
            }
        }
        if security.truncated == Some(true) && details.len() < MAX_DETAILS_PER_FINDING {
            set_detail(
                &mut details,
                KubernetesComplianceDetail {
                    field: "spec.truncated".to_string(),
                    value: Some("true".to_string()),
                    ..KubernetesComplianceDetail::default()
                },
            );
        }
        if !details.is_empty() {
            findings.push(with_agent_component(
                KubernetesComplianceFinding {
                    object: template.workload.clone(),
                    details: details.into_iter().map(|(_, detail)| detail).collect(),
                    is_from_template: Some(true),
                    ..KubernetesComplianceFinding::default()
                },
                template.agent_component,
                &get_host_paths(security),
            ));
        }
    }
    findings
}

// ---------------------------------------------------------------------------
// What is accepted (#9874)
// ---------------------------------------------------------------------------

/// `AcceptancesOfObject`: the acceptances of one object - each control's own, and the one
/// for every control of the framework.
#[derive(Default)]
struct AcceptancesOfObject<'a> {
    by_requirement: HashMap<String, &'a KubernetesComplianceAcceptance>,
    whole_framework: Option<&'a KubernetesComplianceAcceptance>,
}

/// `indexAcceptances`: the acceptances of one framework, by the object each is for.
fn index_acceptances(
    framework: KubernetesComplianceFramework,
    acceptances: &[KubernetesComplianceAcceptance],
) -> HashMap<String, AcceptancesOfObject<'_>> {
    let mut by_object: HashMap<String, AcceptancesOfObject<'_>> = HashMap::new();
    for acceptance in acceptances
        .iter()
        .filter(|acceptance| acceptance.framework == framework)
    {
        let entry = by_object
            .entry(get_compliance_object_key(&acceptance.object))
            .or_default();
        let requirement = trim(&acceptance.requirement);
        if requirement.is_empty() {
            entry.whole_framework = Some(acceptance);
        } else {
            entry
                .by_requirement
                .insert(requirement.to_string(), acceptance);
        }
    }
    by_object
}

/// `findAcceptance`: what accepts an object's finding of a control - the control's own
/// first.
fn find_acceptance<'a>(
    index: &HashMap<String, AcceptancesOfObject<'a>>,
    requirement: &str,
    object: &KubernetesComplianceObject,
) -> Option<&'a KubernetesComplianceAcceptance> {
    let entry = index.get(&get_compliance_object_key(object))?;
    entry
        .by_requirement
        .get(requirement)
        .copied()
        .or(entry.whole_framework)
}

/// `compareFindings`: by namespace, kind and name, as `localeCompare` orders them.
fn compare_findings(a: &KubernetesComplianceFinding, b: &KubernetesComplianceFinding) -> Ordering {
    locale_compare_default(&a.object.namespace, &b.object.namespace)
        .then_with(|| locale_compare_default(&a.object.kind, &b.object.kind))
        .then_with(|| locale_compare_default(&a.object.name, &b.object.name))
}

// ---------------------------------------------------------------------------
// Evaluating one control
// ---------------------------------------------------------------------------

/// `PodCounts`: the pods a framework covers, and how many of them were read.
#[derive(Debug, Clone, Copy)]
struct PodCounts {
    all: usize,
    in_scope: usize,
    read: usize,
}

/// `getSourceNotEvaluatedReason`: why a control read from one source cannot be scored
/// yet, or `None` when it can - the pods, the policy objects, or the namespaces pods run
/// in.
fn get_source_not_evaluated_reason(
    evaluation: CisEvaluation,
    needs_pods: bool,
    snapshot: &KubernetesComplianceSnapshot,
    pods: PodCounts,
) -> Option<KubernetesComplianceNotEvaluatedReason> {
    if evaluation == CisEvaluation::PolicyObjects && !snapshot.has_policy_objects {
        return Some(KubernetesComplianceNotEvaluatedReason::PolicyObjectsNotRead);
    }
    if needs_pods && pods.all == 0 {
        return Some(KubernetesComplianceNotEvaluatedReason::NoPods);
    }
    if needs_pods && pods.in_scope == 0 {
        return Some(KubernetesComplianceNotEvaluatedReason::NoPodsInScope);
    }
    if evaluation == CisEvaluation::Pods && pods.read == 0 {
        return Some(KubernetesComplianceNotEvaluatedReason::PodsNotRead);
    }
    None
}

/// `ControlEvaluation`: what evaluating one control found - why it cannot be scored, or
/// what fails it.
struct ControlEvaluation {
    not_evaluated_reason: Option<KubernetesComplianceNotEvaluatedReason>,
    findings: Vec<KubernetesComplianceFinding>,
    /// Its findings are workloads: they count toward "workloads passing".
    is_pod_control: bool,
}

impl ControlEvaluation {
    fn not_evaluated(reason: KubernetesComplianceNotEvaluatedReason, is_pod_control: bool) -> Self {
        Self {
            not_evaluated_reason: Some(reason),
            findings: Vec::new(),
            is_pod_control,
        }
    }

    fn found(findings: Vec<KubernetesComplianceFinding>, is_pod_control: bool) -> Self {
        Self {
            not_evaluated_reason: None,
            findings,
            is_pod_control,
        }
    }
}

/// `EvaluationContext`: what one framework's controls are evaluated over.
struct EvaluationContext<'a> {
    framework: KubernetesComplianceFramework,
    snapshot: &'a KubernetesComplianceSnapshot,
    exclusions: &'a KubernetesComplianceExclusions,
    /// The pods and templates of the namespaces the framework is not turned off for.
    pods: Vec<&'a KubernetesCompliancePod>,
    templates: Vec<&'a KubernetesComplianceTemplate>,
    pod_counts: PodCounts,
    workload_counts: PodCounts,
    node_scope: Option<NodeBenchmarkScope>,
}

/// `evaluatePodCheck`: a pod check over the pods and templates a control covers - those
/// of the namespaces it is not turned off for, and of them, those whose block holds what
/// the check reads.
fn evaluate_pod_check(
    context: &EvaluationContext<'_>,
    requirement: &str,
    check: &PodCheck<'_>,
    is_read: Option<fn(&PodSecurity) -> bool>,
) -> ControlEvaluation {
    let is_read_pod = |security: Option<&PodSecurity>| {
        security.is_some_and(|security| is_read.is_none_or(|is_read| is_read(security)))
    };
    let read = context
        .pods
        .iter()
        .filter(|pod| is_read_pod(pod.security.as_ref()))
        .count()
        + context
            .templates
            .iter()
            .filter(|template| is_read_pod(template.security.as_ref()))
            .count();
    let counts = PodCounts {
        read,
        ..context.workload_counts
    };
    if let Some(reason) =
        get_source_not_evaluated_reason(CisEvaluation::Pods, true, context.snapshot, counts)
    {
        return ControlEvaluation::not_evaluated(reason, true);
    }
    let pods: Vec<&KubernetesCompliancePod> = context
        .pods
        .iter()
        .copied()
        .filter(|pod| {
            is_read_pod(pod.security.as_ref())
                && !is_left_out(context.exclusions, requirement, &pod.namespace)
        })
        .collect();
    let templates: Vec<&KubernetesComplianceTemplate> = context
        .templates
        .iter()
        .copied()
        .filter(|template| {
            is_read_pod(template.security.as_ref())
                && !is_left_out(
                    context.exclusions,
                    requirement,
                    &template.workload.namespace,
                )
        })
        .collect();
    ControlEvaluation::found(get_pod_control_findings(check, &pods, &templates), true)
}

/// `evaluateClusterCheck`: a cluster check's findings, outside the namespaces the control
/// is turned off for.
fn evaluate_cluster_check(
    context: &EvaluationContext<'_>,
    requirement: &str,
    evaluation: CisEvaluation,
    needs_pods: bool,
    evaluate: impl FnOnce() -> Vec<KubernetesComplianceFinding>,
) -> ControlEvaluation {
    if let Some(reason) = get_source_not_evaluated_reason(
        evaluation,
        needs_pods,
        context.snapshot,
        context.pod_counts,
    ) {
        return ControlEvaluation::not_evaluated(reason, false);
    }
    ControlEvaluation::found(
        evaluate()
            .into_iter()
            .filter(|finding| {
                !is_left_out(context.exclusions, requirement, &finding.object.namespace)
            })
            .collect(),
        false,
    )
}

/// `evaluateNodeControl`: one CIS node or control plane control (#9873) - failing by each
/// node kube-bench failed it on, passing when it passed it on some and failed it on none,
/// and not evaluated when it could check it on none.
fn evaluate_node_control(context: &EvaluationContext<'_>, requirement: &str) -> ControlEvaluation {
    let (Some(scope), Some((_, check_id))) = (
        &context.node_scope,
        read_node_benchmark_requirement(requirement),
    ) else {
        return ControlEvaluation::not_evaluated(
            KubernetesComplianceNotEvaluatedReason::NodeBenchmarkNotRun,
            false,
        );
    };
    let result = get_node_benchmark_check_result(scope, &check_id);
    if result.failing.is_empty() && result.passing.is_empty() {
        return ControlEvaluation::not_evaluated(
            KubernetesComplianceNotEvaluatedReason::NodeBenchmarkNotChecked,
            false,
        );
    }
    ControlEvaluation::found(
        result
            .failing
            .iter()
            .map(|node| get_node_finding(node, Vec::new()))
            .collect(),
        false,
    )
}

/// `evaluateNodeChecks`: a guide control kube-bench's checks answer (#9875) - failing by
/// each node that fails one of them, said by the check's number; not evaluated when
/// kube-bench does not run, when the provider runs the control plane they read, when its
/// benchmark leaves them to a person, or when no node checked them.
fn evaluate_node_checks(
    context: &EvaluationContext<'_>,
    control: &NsaCisaControl,
) -> ControlEvaluation {
    let not_evaluated = |reason| ControlEvaluation::not_evaluated(reason, false);
    let scope = context.node_scope.as_ref();
    let provider_family = get_provider_node_benchmark_family(context.snapshot.provider.as_deref());
    let family = scope
        .map(|scope| scope.family)
        .or(provider_family)
        .unwrap_or(NodeBenchmarkFamily::Cis);
    let checks: &[&str] = control.node_checks_of(family).unwrap_or(&[]);
    let is_providers = is_managed_node_benchmark_family(family) || provider_family.is_some();
    // What only the control plane answers, on a control plane the provider runs.
    if checks.is_empty() && is_providers {
        return not_evaluated(KubernetesComplianceNotEvaluatedReason::ManagedControlPlane);
    }
    let Some(scope) = scope else {
        return not_evaluated(KubernetesComplianceNotEvaluatedReason::NodeBenchmarkNotRun);
    };
    let scored: Vec<&str> = checks
        .iter()
        .copied()
        .filter(|check_id| scope.checks.iter().any(|each| each.as_str() == *check_id))
        .collect();
    if scored.is_empty() {
        if checks
            .iter()
            .any(|check_id| scope.manual.iter().any(|each| each.as_str() == *check_id))
        {
            return not_evaluated(KubernetesComplianceNotEvaluatedReason::NodeBenchmarkManual);
        }
        return not_evaluated(if provider_family.is_some() {
            KubernetesComplianceNotEvaluatedReason::ManagedControlPlane
        } else {
            KubernetesComplianceNotEvaluatedReason::NodeBenchmarkNotChecked
        });
    }
    let mut failing_by_node: Vec<(String, Vec<&str>)> = Vec::new();
    let mut positions: HashMap<String, usize> = HashMap::new();
    let mut is_checked = false;
    for check_id in scored {
        let result = get_node_benchmark_check_result(scope, check_id);
        is_checked = is_checked || !result.failing.is_empty() || !result.passing.is_empty();
        for node in result.failing {
            let at = *positions.entry(node.clone()).or_insert_with(|| {
                failing_by_node.push((node, Vec::new()));
                failing_by_node.len() - 1
            });
            if let Some((_, failed)) = failing_by_node.get_mut(at) {
                failed.push(check_id);
            }
        }
    }
    if !is_checked {
        return not_evaluated(KubernetesComplianceNotEvaluatedReason::NodeBenchmarkNotChecked);
    }
    ControlEvaluation::found(
        failing_by_node
            .into_iter()
            .map(|(node, failed)| {
                get_node_finding(
                    &node,
                    failed
                        .into_iter()
                        .map(|check_id| KubernetesComplianceDetail {
                            field: get_node_benchmark_check_label(family, check_id),
                            ..KubernetesComplianceDetail::default()
                        })
                        .collect(),
                )
            })
            .collect(),
        false,
    )
}

/// `getNodeBenchmarkCheckLabel`: a kube-bench check as a guide control's finding names it
/// - by the CIS benchmark it is of, "CIS 4.2.1", or a managed platform's, "EKS 3.2.1".
pub fn get_node_benchmark_check_label(family: NodeBenchmarkFamily, check_id: &str) -> String {
    if family == NodeBenchmarkFamily::Cis {
        format!("CIS {check_id}")
    } else {
        get_node_benchmark_requirement(family, check_id)
    }
}

/// `evaluateNsaCisaControl`: one of the NSA/CISA guide's controls, from the source it is
/// answered from (#9875).
fn evaluate_nsa_cisa_control(
    context: &EvaluationContext<'_>,
    control: &NsaCisaControl,
) -> ControlEvaluation {
    // `NSA_CISA_SOURCE_EVALUATIONS`.
    let evaluation = match control.source {
        NsaCisaSource::Nodes => return evaluate_node_checks(context, control),
        NsaCisaSource::Pods => {
            if let Some(check_pod) = control.check_pod {
                let version = context.snapshot.version;
                let check = move |security: &PodSecurity, namespace: &str| {
                    check_pod(security, &CisPodCheckContext { namespace, version })
                };
                return evaluate_pod_check(
                    context,
                    control.requirement,
                    &check,
                    control.is_pod_read,
                );
            }
            CisEvaluation::Pods
        }
        NsaCisaSource::PolicyObjects => CisEvaluation::PolicyObjects,
        NsaCisaSource::Namespaces => CisEvaluation::Namespaces,
    };
    evaluate_cluster_check(
        context,
        control.requirement,
        evaluation,
        control.source == NsaCisaSource::Namespaces || control.needs_pods == Some(true),
        || {
            control
                .evaluate
                .map(|evaluate| evaluate(context.snapshot))
                .unwrap_or_default()
        },
    )
}

/// `evaluateControl`: one control of a framework, from what it reads.
fn evaluate_control(
    context: &EvaluationContext<'_>,
    control: &KubernetesComplianceControlInfo,
) -> ControlEvaluation {
    let requirement = control.requirement.as_str();
    if control.is_node_control == Some(true) {
        return evaluate_node_control(context, requirement);
    }
    if context.framework == KubernetesComplianceFramework::NsaCisaHardening {
        return match find_nsa_cisa_control(requirement) {
            Some(control) => evaluate_nsa_cisa_control(context, control),
            None => ControlEvaluation::found(Vec::new(), false),
        };
    }
    let evaluation = if get_pod_security_level(context.framework).is_some() {
        Some(CisEvaluation::Pods)
    } else {
        cis_scored_control(requirement)
    };
    if evaluation == Some(CisEvaluation::Pods) {
        let check = get_standard_pod_check(context.framework, requirement, context.snapshot);
        return evaluate_pod_check(context, requirement, &check, None);
    }
    // What there is to look at: for 5.3.2 and 5.2.1, the namespaces running pods.
    evaluate_cluster_check(
        context,
        requirement,
        evaluation.unwrap_or(CisEvaluation::PolicyObjects),
        evaluation != Some(CisEvaluation::PolicyObjects) || requirement == "5.3.2",
        || evaluate_cis_cluster_control(requirement, context.snapshot),
    )
}

// ---------------------------------------------------------------------------
// A framework's score
// ---------------------------------------------------------------------------

/// The result of a control that is not scored: turned off, or not evaluated.
fn unscored_result(
    requirement: String,
    title: String,
    turned_off_namespaces: Vec<String>,
    status: ComplianceRequirementStatus,
    not_evaluated_reason: Option<KubernetesComplianceNotEvaluatedReason>,
) -> KubernetesComplianceRequirementResult {
    KubernetesComplianceRequirementResult {
        requirement,
        title,
        turned_off_namespaces,
        status,
        not_evaluated_reason,
        failing_count: 0,
        findings: Vec::new(),
        accepted_count: None,
        accepted: None,
    }
}

/// `scoreKubernetesFramework`: one framework, over the cluster, with what is turned off
/// of it and the findings accepted for one object (#9874).
pub fn score_kubernetes_framework(
    framework: KubernetesComplianceFramework,
    snapshot: &KubernetesComplianceSnapshot,
    settings: &[KubernetesComplianceSetting],
    acceptances: &[KubernetesComplianceAcceptance],
) -> KubernetesComplianceFrameworkResult {
    let exclusions = get_kubernetes_compliance_exclusions(framework, settings);
    let accepting = index_acceptances(framework, acceptances);
    // The pods the framework covers: those of the namespaces not turned off for it.
    let pods: Vec<&KubernetesCompliancePod> = snapshot
        .pods
        .iter()
        .filter(|pod| !exclusions.turned_off_namespaces.contains(&pod.namespace))
        .collect();
    let read_pods: Vec<&KubernetesCompliancePod> = pods
        .iter()
        .copied()
        .filter(|pod| pod.security.is_some())
        .collect();
    // And the templates of the workloads that run no pod (#9880), the same way.
    let all_templates = get_templates_to_score(snapshot);
    let templates: Vec<&KubernetesComplianceTemplate> = all_templates
        .iter()
        .copied()
        .filter(|template| {
            !exclusions
                .turned_off_namespaces
                .contains(&template.workload.namespace)
        })
        .collect();
    let read_templates: Vec<&KubernetesComplianceTemplate> = templates
        .iter()
        .copied()
        .filter(|template| template.security.is_some())
        .collect();
    let pod_counts = PodCounts {
        all: snapshot.pods.len(),
        in_scope: pods.len(),
        read: read_pods.len(),
    };
    let workload_counts = PodCounts {
        all: pod_counts.all + all_templates.len(),
        in_scope: pod_counts.in_scope + templates.len(),
        read: pod_counts.read + read_templates.len(),
    };
    let pods_not_read = pods.len() - read_pods.len();
    let context = EvaluationContext {
        framework,
        snapshot,
        exclusions: &exclusions,
        pods,
        templates,
        pod_counts,
        workload_counts,
        node_scope: get_node_benchmark_scope_for_provider(
            snapshot.node_benchmarks.as_deref(),
            snapshot.provider.as_deref(),
        ),
    };
    let mut failing_workloads: HashSet<String> = HashSet::new();
    // `failingByNamespace`: each namespace, as it first held a failing object.
    let mut failing_by_namespace: Vec<(String, HashSet<String>)> = Vec::new();
    let mut namespace_positions: HashMap<String, usize> = HashMap::new();
    let mut requirements: Vec<KubernetesComplianceRequirementResult> = Vec::new();

    for control in get_scored_controls(framework, snapshot, context.node_scope.as_ref()) {
        let requirement = control.requirement.clone();
        let mut turned_off_namespaces: Vec<String> = exclusions
            .requirement_namespaces
            .get(&requirement)
            .map(|namespaces| namespaces.iter().cloned().collect())
            .unwrap_or_default();
        sort_code_units(&mut turned_off_namespaces);
        // The title as English writes it - a key that names its meaning reads as its word,
        // "Capabilities" - for the API and the exports.
        let title = with_meaning_key_as_its_word(&control.title).to_string();

        if exclusions.turned_off_requirements.contains(&requirement) {
            requirements.push(unscored_result(
                requirement,
                title,
                turned_off_namespaces,
                ComplianceRequirementStatus::TurnedOff,
                None,
            ));
            continue;
        }

        let evaluation = evaluate_control(&context, &control);
        if let Some(reason) = evaluation.not_evaluated_reason {
            requirements.push(unscored_result(
                requirement,
                title,
                turned_off_namespaces,
                ComplianceRequirementStatus::NotEvaluated,
                Some(reason),
            ));
            continue;
        }

        let mut found = evaluation.findings;
        found.sort_by(compare_findings);
        // What is accepted for its object is listed apart, and passes (#9874).
        let mut findings: Vec<KubernetesComplianceFinding> = Vec::new();
        let mut accepted: Vec<KubernetesComplianceAcceptedFinding> = Vec::new();
        for finding in found {
            match find_acceptance(&accepting, &requirement, &finding.object) {
                Some(acceptance) => accepted.push(KubernetesComplianceAcceptedFinding {
                    finding,
                    acceptance_id: acceptance.id.clone(),
                }),
                None => findings.push(finding),
            }
        }
        for finding in &findings {
            let key = get_compliance_object_key(&finding.object);
            if evaluation.is_pod_control {
                failing_workloads.insert(key.clone());
            }
            let namespace = &finding.object.namespace;
            if !namespace.is_empty() {
                let at = *namespace_positions
                    .entry(namespace.clone())
                    .or_insert_with(|| {
                        failing_by_namespace.push((namespace.clone(), HashSet::new()));
                        failing_by_namespace.len() - 1
                    });
                if let Some((_, keys)) = failing_by_namespace.get_mut(at) {
                    keys.insert(key);
                }
            }
        }
        let failing_count = findings.len() as u64;
        let accepted_count = accepted.len() as u64;
        findings.truncate(MAX_FINDINGS_PER_CONTROL);
        accepted.truncate(MAX_FINDINGS_PER_CONTROL);
        requirements.push(KubernetesComplianceRequirementResult {
            requirement,
            title,
            turned_off_namespaces,
            status: if failing_count > 0 {
                ComplianceRequirementStatus::Failing
            } else {
                ComplianceRequirementStatus::Passing
            },
            not_evaluated_reason: None,
            failing_count,
            findings,
            accepted_count: Some(accepted_count),
            accepted: Some(accepted),
        });
    }

    let scored: Vec<&KubernetesComplianceRequirementResult> = requirements
        .iter()
        .filter(|result| {
            matches!(
                result.status,
                ComplianceRequirementStatus::Passing | ComplianceRequirementStatus::Failing
            )
        })
        .collect();
    let passing = scored
        .iter()
        .filter(|result| result.status == ComplianceRequirementStatus::Passing)
        .count();
    let workloads: HashSet<String> = read_pods
        .iter()
        .map(|pod| get_compliance_object_key(&pod.workload))
        .chain(
            read_templates
                .iter()
                .map(|template| get_compliance_object_key(&template.workload)),
        )
        .collect();
    let info = kubernetes_compliance_framework_info(framework);
    let mut turned_off_requirements: Vec<String> =
        exclusions.turned_off_requirements.iter().cloned().collect();
    sort_code_units(&mut turned_off_requirements);
    let mut turned_off_namespaces: Vec<String> =
        exclusions.turned_off_namespaces.iter().cloned().collect();
    sort_code_units(&mut turned_off_namespaces);
    KubernetesComplianceFrameworkResult {
        framework,
        full_name: info.full_name.to_string(),
        scope: if framework == KubernetesComplianceFramework::CisKubernetes
            && context.node_scope.is_some()
        {
            CIS_SCOPE_WITH_NODE_BENCHMARK
        } else {
            info.scope
        }
        .to_string(),
        score: (!scored.is_empty())
            .then(|| math_round(passing as f64 / scored.len() as f64 * 100.0)),
        is_turned_off: exclusions.is_turned_off,
        turned_off_requirements,
        turned_off_namespaces,
        workloads_evaluated: workloads.len() as u64,
        workloads_passing: workloads
            .iter()
            .filter(|key| !failing_workloads.contains(*key))
            .count() as u64,
        workloads_from_templates: Some(read_templates.len() as u64),
        accepted_count: Some(
            requirements
                .iter()
                .map(|result| result.accepted_count.unwrap_or(0))
                .sum(),
        ),
        pods_not_read: pods_not_read as u64,
        failing_by_namespace: failing_by_namespace
            .into_iter()
            .map(|(namespace, keys)| (namespace, keys.len() as u64))
            .collect(),
        requirements,
    }
}

/// `scoreKubernetesFrameworks`: every Kubernetes framework, over the cluster, in the
/// catalog's order.
pub fn score_kubernetes_frameworks(
    snapshot: &KubernetesComplianceSnapshot,
    settings: &[KubernetesComplianceSetting],
    acceptances: &[KubernetesComplianceAcceptance],
) -> Vec<KubernetesComplianceFrameworkResult> {
    ALL_KUBERNETES_COMPLIANCE_FRAMEWORKS
        .iter()
        .map(|framework| score_kubernetes_framework(*framework, snapshot, settings, acceptances))
        .collect()
}

#[cfg(test)]
mod acceptance_tests;
#[cfg(test)]
mod template_tests;
#[cfg(test)]
mod tests;
