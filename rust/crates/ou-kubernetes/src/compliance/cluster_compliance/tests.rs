//! Node's `KubernetesClusterCompliance.test.ts` (#9627): each pod folded into the
//! workload a person opens, the RBAC and network policies the agent sends, the
//! namespaces, the workloads' pod templates, accepted findings, and the OneUptime
//! agent's own workloads and kube-bench's runs. Its `readCompliance` cases, the rows
//! its SELECTs return, are in `response`.

use super::*;
use crate::compliance::kube_bench_fixtures::WORKER_CIS_1_12;
use crate::node_benchmark::read_node_benchmark_message;
use crate::plain::Plain;
use crate::pod_security::read_pod_security;
use serde_json::{json, Map};

/// The block ingest stores for a pod spec (`readPodSecurity`), as it reads back.
fn security_of(spec: &Value) -> Value {
    read_pod_security(&Plain::from_json(spec), &Map::new())
}

/// `podRow(namespace, name, { owners, labels, spec, images })`.
fn pod_row(
    namespace: &str,
    name: &str,
    owners: &[(&str, &str)],
    labels: Option<Value>,
) -> KubernetesCompliancePodRow {
    KubernetesCompliancePodRow {
        namespace_key: Some(namespace.to_string()),
        name: Some(name.to_string()),
        labels,
        owner_references: (!owners.is_empty()).then(|| {
            json!({
                "items": owners
                    .iter()
                    .map(|(kind, name)| json!({ "kind": kind, "name": name }))
                    .collect::<Vec<_>>(),
            })
        }),
        security: Some(security_of(&json!({ "containers": [{ "name": "c" }] }))),
        service_account_name: Some("default".to_string()),
        images: Some(json!(["ghcr.io/acme/app:1"])),
    }
}

fn workload_of(pod: Option<KubernetesCompliancePod>) -> Option<KubernetesComplianceObject> {
    pod.map(|pod| pod.workload)
}

fn object(kind: &str, namespace: &str, name: &str) -> KubernetesComplianceObject {
    KubernetesComplianceObject {
        kind: kind.to_string(),
        namespace: namespace.to_string(),
        name: name.to_string(),
    }
}

fn no_cron_jobs() -> BTreeMap<String, ObjectRef> {
    BTreeMap::new()
}

fn pod_of(
    row: &KubernetesCompliancePodRow,
    cron_jobs: &BTreeMap<String, ObjectRef>,
) -> Option<KubernetesCompliancePod> {
    to_compliance_pod(row, cron_jobs, &BTreeSet::new(), &BTreeMap::new())
}

fn to_json<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or_default()
}

fn object_row(
    kind: &str,
    namespace: Option<&str>,
    name: &str,
    labels: Option<Value>,
) -> KubernetesComplianceObjectRow {
    KubernetesComplianceObjectRow {
        kind: kind.to_string(),
        namespace_key: namespace.map(str::to_string),
        name: Some(name.to_string()),
        labels,
        ..KubernetesComplianceObjectRow::default()
    }
}

// --- a pod, as the scoring reads it ---

#[test]
fn a_replica_sets_pod_is_its_deployments() {
    let row = pod_row(
        "payments",
        "api-6d8f7c9b5-x2k9z",
        &[("ReplicaSet", "api-6d8f7c9b5")],
        Some(json!({ "pod-template-hash": "6d8f7c9b5" })),
    );
    assert_eq!(
        workload_of(pod_of(&row, &no_cron_jobs())),
        Some(object("Deployment", "payments", "api"))
    );
}

#[test]
fn a_stateful_sets_and_a_daemon_sets_pods_are_theirs() {
    let postgres = pod_row("data", "postgres-0", &[("StatefulSet", "postgres")], None);
    assert_eq!(
        workload_of(pod_of(&postgres, &no_cron_jobs())),
        Some(object("StatefulSet", "data", "postgres"))
    );
    let proxy = pod_row(
        "kube-system",
        "kube-proxy-8x2lq",
        &[("DaemonSet", "kube-proxy")],
        None,
    );
    assert_eq!(
        workload_of(pod_of(&proxy, &no_cron_jobs())),
        Some(object("DaemonSet", "kube-system", "kube-proxy"))
    );
}

#[test]
fn a_cron_jobs_run_is_the_cron_jobs_and_a_job_of_its_own_is_the_jobs() {
    let cron_jobs = get_cron_jobs_by_job(&[KubernetesComplianceObjectRow {
        owner_references: Some(
            json!({ "items": [{ "kind": "CronJob", "name": "nightly-backup" }] }),
        ),
        ..object_row("Job", Some("batch"), "nightly-backup-29012340", None)
    }]);
    let run = pod_row(
        "batch",
        "nightly-backup-29012340-q8x7d",
        &[("Job", "nightly-backup-29012340")],
        None,
    );
    assert_eq!(
        workload_of(pod_of(&run, &cron_jobs)),
        Some(object("CronJob", "batch", "nightly-backup"))
    );
    let own = pod_row("batch", "migrate-7zq2x", &[("Job", "migrate")], None);
    assert_eq!(
        workload_of(pod_of(&own, &cron_jobs)),
        Some(object("Job", "batch", "migrate"))
    );
}

#[test]
fn a_pod_nothing_owns_or_a_nodes_static_pod_is_itself() {
    assert_eq!(
        workload_of(pod_of(&pod_row("web", "debug", &[], None), &no_cron_jobs())),
        Some(object("Pod", "web", "debug"))
    );
    let static_pod = pod_row(
        "kube-system",
        "kube-apiserver-node-1",
        &[("Node", "node-1")],
        None,
    );
    assert_eq!(
        workload_of(pod_of(&static_pod, &no_cron_jobs())),
        Some(object("Pod", "kube-system", "kube-apiserver-node-1"))
    );
}

#[test]
fn a_pod_stored_before_its_security_fields_were_kept_is_not_read_and_its_images_are_kept(
) -> Result<(), String> {
    let row = KubernetesCompliancePodRow {
        security: None,
        images: Some(json!(["nginx:1.27", "busybox"])),
        ..pod_row("web", "old", &[], None)
    };
    let pod = pod_of(&row, &no_cron_jobs()).ok_or("the pod")?;
    assert_eq!(pod.security, None);
    assert_eq!(pod.images, ["nginx:1.27", "busybox"]);
    let unnamed = KubernetesCompliancePodRow {
        name: None,
        ..pod_row("web", "x", &[], None)
    };
    assert_eq!(pod_of(&unnamed, &no_cron_jobs()), None);
    Ok(())
}

// --- the cluster's policy objects ---

#[test]
fn each_policy_kind_is_read_into_its_own_list_a_role_and_a_binding_keeping_their_namespace() {
    let with_spec =
        |kind: &str, namespace: &str, name: &str, labels: Option<Value>, spec: Value| {
            KubernetesComplianceObjectRow {
                spec: Some(spec),
                ..object_row(kind, Some(namespace), name, labels)
            }
        };
    let snapshot = to_policy_snapshot(&[
        with_spec(
            "ClusterRole",
            "",
            "ops",
            Some(json!({ "team": "ops" })),
            json!({ "rules": [{ "apiGroups": ["*"], "resources": ["*"], "verbs": ["get"] }] }),
        ),
        with_spec("Role", "web", "reader", None, json!({ "rules": [] })),
        with_spec(
            "RoleBinding",
            "web",
            "readers",
            None,
            json!({
                "roleRef": { "kind": "Role", "name": "reader" },
                "subjects": [{ "kind": "Group", "name": "devs" }],
            }),
        ),
        with_spec(
            "ServiceAccount",
            "web",
            "default",
            None,
            json!({ "automountServiceAccountToken": false }),
        ),
        with_spec(
            "NetworkPolicy",
            "web",
            "deny",
            None,
            json!({ "selectsAllPods": true, "policyTypes": ["Ingress"], "ingressRuleCount": 0, "egressRuleCount": 0 }),
        ),
        object_row("Secret", Some("web"), "x", None),
    ]);
    assert_eq!(
        to_json(&snapshot.roles),
        json!([
            {
                "kind": "ClusterRole",
                "namespace": "",
                "name": "ops",
                "labels": { "team": "ops" },
                "spec": { "rules": [{ "apiGroups": ["*"], "resources": ["*"], "verbs": ["get"] }] },
            },
            { "kind": "Role", "namespace": "web", "name": "reader", "labels": {}, "spec": { "rules": [] } },
        ])
    );
    assert_eq!(
        to_json(&snapshot.bindings),
        json!([{
            "kind": "RoleBinding",
            "namespace": "web",
            "name": "readers",
            "labels": {},
            "spec": {
                "roleRef": { "kind": "Role", "name": "reader" },
                "subjects": [{ "kind": "Group", "name": "devs" }],
            },
        }])
    );
    assert_eq!(
        to_json(&snapshot.service_accounts),
        json!([{ "namespace": "web", "name": "default", "spec": { "automountServiceAccountToken": false } }])
    );
    assert_eq!(
        to_json(&snapshot.network_policies),
        json!([{
            "namespace": "web",
            "name": "deny",
            "spec": { "selectsAllPods": true, "policyTypes": ["Ingress"], "ingressRuleCount": 0, "egressRuleCount": 0 },
        }])
    );
}

// --- the namespaces ---

#[test]
fn each_namespace_that_runs_pods_the_most_pods_first_with_the_pod_security_admission_levels_it_says(
) -> Result<(), String> {
    let pods: Vec<KubernetesCompliancePod> = [("web", "a"), ("web", "b"), ("payments", "c")]
        .iter()
        .map(|(namespace, name)| {
            pod_of(&pod_row(namespace, name, &[], None), &no_cron_jobs()).ok_or("a pod")
        })
        .collect::<Result<_, _>>()?;
    let labels = |pairs: &[(&str, &str)]| -> KubernetesLabels {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    };
    let namespaces = [
        (
            "payments".to_string(),
            labels(&[
                ("pod-security.kubernetes.io/enforce", "restricted"),
                ("pod-security.kubernetes.io/warn", "restricted"),
            ]),
        ),
        ("idle".to_string(), labels(&[])),
    ];
    assert_eq!(
        serde_json::to_value(summarize_namespaces(&pods, &namespaces))
            .map_err(|error| error.to_string())?,
        json!([
            { "name": "web", "podCount": 2, "enforce": null, "audit": null, "warn": null },
            { "name": "payments", "podCount": 1, "enforce": "restricted", "audit": null, "warn": "restricted" },
        ])
    );
    Ok(())
}

#[test]
fn a_managed_platform_runs_the_control_plane_openshift_and_a_cluster_of_its_own_do_not() {
    assert!(is_managed_control_plane(Some("EKS")));
    assert!(is_managed_control_plane(Some("GKE")));
    assert!(is_managed_control_plane(Some("AKS")));
    assert!(!is_managed_control_plane(Some("OpenShift")));
    assert!(!is_managed_control_plane(None));
}

// --- the workloads' pod templates (#9880) ---

fn workload_row(
    kind: &str,
    namespace: &str,
    name: &str,
    owners: &[(&str, &str)],
) -> KubernetesComplianceObjectRow {
    KubernetesComplianceObjectRow {
        owner_references: (!owners.is_empty()).then(|| {
            json!({
                "items": owners
                    .iter()
                    .map(|(kind, name)| json!({ "kind": kind, "name": name }))
                    .collect::<Vec<_>>(),
            })
        }),
        security: Some(security_of(&json!({ "containers": [{ "name": "c" }] }))),
        ..object_row(kind, Some(namespace), name, None)
    }
}

#[test]
fn each_workload_kind_that_holds_a_template_is_read_the_six_and_openshifts_deployment_config() {
    assert_eq!(
        KUBERNETES_TEMPLATE_KINDS,
        [
            "Deployment",
            "StatefulSet",
            "DaemonSet",
            "ReplicaSet",
            "Job",
            "CronJob",
            "DeploymentConfig"
        ]
    );
    assert_eq!(MAX_COMPLIANCE_WORKLOADS, 25_000);
}

#[test]
fn a_cron_jobs_job_folds_into_the_cron_job_and_a_deployments_replica_set_into_the_deployment() {
    let templates = to_compliance_templates(&[
        workload_row("Deployment", "payments", "api", &[]),
        workload_row(
            "ReplicaSet",
            "payments",
            "api-7d9f8",
            &[("Deployment", "api")],
        ),
        workload_row("ReplicaSet", "web", "legacy-web", &[]),
        workload_row("CronJob", "ops", "backup", &[]),
        workload_row("Job", "ops", "backup-29000000", &[("CronJob", "backup")]),
        workload_row("Job", "ops", "migrate", &[]),
        workload_row("StatefulSet", "payments", "ledger", &[]),
        workload_row("DaemonSet", "kube-system", "cilium", &[]),
        workload_row("DeploymentConfig", "shop", "frontend", &[]),
        // Not a workload: never a template.
        workload_row("Namespace", "", "ops", &[]),
        KubernetesComplianceObjectRow {
            name: None,
            ..workload_row("Deployment", "payments", "x", &[])
        },
    ]);
    let names: Vec<String> = templates
        .iter()
        .map(|each| {
            format!(
                "{} {}/{}",
                each.workload.kind, each.workload.namespace, each.workload.name
            )
        })
        .collect();
    assert_eq!(
        names,
        [
            "Deployment payments/api",
            "ReplicaSet web/legacy-web",
            "CronJob ops/backup",
            "Job ops/migrate",
            "StatefulSet payments/ledger",
            "DaemonSet kube-system/cilium",
            "DeploymentConfig shop/frontend",
        ]
    );
}

#[test]
fn a_template_stored_before_it_was_read_is_kept_as_not_read() -> Result<(), String> {
    let templates = to_compliance_templates(&[KubernetesComplianceObjectRow {
        security: None,
        ..workload_row("Deployment", "payments", "api", &[])
    }]);
    assert_eq!(templates.first().ok_or("a template")?.security, None);
    Ok(())
}

#[test]
fn a_replica_set_nothing_owns_names_its_pods_one_a_deployment_owns_does_not() {
    let unowned = get_unowned_replica_sets(&[
        workload_row("ReplicaSet", "web", "legacy-web", &[]),
        workload_row(
            "ReplicaSet",
            "payments",
            "api-7d9f8",
            &[("Deployment", "api")],
        ),
        workload_row("Deployment", "payments", "api", &[]),
    ]);
    assert_eq!(unowned.iter().collect::<Vec<_>>(), ["web/legacy-web"]);
    let legacy = pod_row(
        "web",
        "legacy-web-x1",
        &[("ReplicaSet", "legacy-web")],
        None,
    );
    assert_eq!(
        workload_of(to_compliance_pod(
            &legacy,
            &no_cron_jobs(),
            &unowned,
            &BTreeMap::new()
        )),
        Some(object("ReplicaSet", "web", "legacy-web"))
    );
    let api = pod_row(
        "payments",
        "api-7d9f8-x1",
        &[("ReplicaSet", "api-7d9f8")],
        Some(json!({ "pod-template-hash": "7d9f8" })),
    );
    assert_eq!(
        workload_of(to_compliance_pod(
            &api,
            &no_cron_jobs(),
            &unowned,
            &BTreeMap::new()
        )),
        Some(object("Deployment", "payments", "api"))
    );
}

// --- an accepted finding's setting (#9874) ---

#[test]
fn an_acceptance_setting_is_one_that_names_an_object() {
    assert!(is_acceptance_setting(Some("cilium")));
    assert!(!is_acceptance_setting(Some(" ")));
    assert!(!is_acceptance_setting(None));
}

#[test]
fn an_acceptance_setting_names_the_object_as_a_finding_does() {
    assert_eq!(
        read_accepted_object(Some("DaemonSet"), Some("cilium"), Some("kube-system")),
        Some(object("DaemonSet", "kube-system", "cilium"))
    );
    assert_eq!(
        read_accepted_object(
            Some("ClusterRoleBinding"),
            Some("break-glass"),
            Some("stray")
        ),
        Some(object("ClusterRoleBinding", "", "break-glass"))
    );
    assert_eq!(
        read_accepted_object(Some("Namespace"), Some("ops"), None),
        Some(object("Namespace", "ops", "ops"))
    );
    assert_eq!(
        read_accepted_object(Some("Secret"), Some("token"), None),
        None
    );
}

#[test]
fn an_expired_acceptance_accepts_nothing() {
    let entry = KubernetesComplianceAcceptanceEntry {
        id: "a".to_string(),
        framework: KubernetesComplianceFramework::PssBaseline,
        requirement: None,
        object: object("DaemonSet", "kube-system", "cilium"),
        note: "CNI".to_string(),
        accepted_at: None,
        accepted_by: None,
        expires_at: None,
        is_expired: false,
        is_on_cluster: true,
    };
    let expired = KubernetesComplianceAcceptanceEntry {
        id: "b".to_string(),
        is_expired: true,
        ..entry.clone()
    };
    assert_eq!(
        get_acceptances_in_force(&[entry.clone(), expired]),
        [KubernetesComplianceAcceptance {
            id: "a".to_string(),
            framework: KubernetesComplianceFramework::PssBaseline,
            requirement: String::new(),
            object: entry.object,
        }]
    );
}

#[test]
fn the_objects_on_the_cluster_every_pods_workload_every_workload_and_policy_object_every_namespace(
) -> Result<(), String> {
    let cilium = pod_of(
        &pod_row("kube-system", "cilium-a", &[("DaemonSet", "cilium")], None),
        &no_cron_jobs(),
    )
    .ok_or("the pod")?;
    let rows = [
        object_row("CronJob", Some("ops"), "backup", None),
        object_row("ClusterRoleBinding", Some(""), "break-glass", None),
        object_row("Namespace", Some(""), "ops", None),
    ];
    let keys = get_objects_on_cluster(&[cilium], rows.iter());
    assert_eq!(
        keys.into_iter().collect::<Vec<_>>(),
        [
            "ClusterRoleBinding||break-glass",
            "CronJob|ops|backup",
            "DaemonSet|kube-system|cilium",
            "Namespace|ops|ops",
        ]
    );
    Ok(())
}

// --- the OneUptime agent's own workloads and kube-bench's runs ---

fn agent_labels(component: &str) -> Value {
    json!({
        "app.kubernetes.io/part-of": "oneuptime",
        "helm.sh/chart": "kubernetes-agent-17.1.0",
        "component": component,
    })
}

#[test]
fn each_workload_the_chart_made_by_key_as_the_component_it_is() {
    let components = get_agent_components_by_workload(&[
        object_row(
            "DaemonSet",
            Some("oneuptime-agent"),
            "agent-logs",
            Some(agent_labels("log-collector")),
        ),
        object_row(
            "Deployment",
            Some("oneuptime-agent"),
            "agent-logs-api",
            Some(agent_labels("log-collector")),
        ),
        object_row(
            "CronJob",
            Some("oneuptime-agent"),
            "agent-kube-bench-workers",
            Some(agent_labels("node-benchmark")),
        ),
        object_row(
            "DaemonSet",
            Some("kube-system"),
            "fluent-bit",
            Some(json!({ "component": "log-collector" })),
        ),
        object_row("Deployment", Some("web"), "nginx", None),
    ]);
    // Node's Map lists them in the order they came; this one by key, which only
    // lookups read.
    assert_eq!(
        components.into_iter().collect::<Vec<_>>(),
        [
            (
                "CronJob|oneuptime-agent|agent-kube-bench-workers".to_string(),
                OneUptimeAgentComponent::NodeBenchmark,
            ),
            (
                "DaemonSet|oneuptime-agent|agent-logs".to_string(),
                OneUptimeAgentComponent::NodeCollector,
            ),
            (
                "Deployment|oneuptime-agent|agent-logs-api".to_string(),
                OneUptimeAgentComponent::Other,
            ),
        ]
    );
}

#[test]
fn the_agents_namespaces_are_those_of_its_workloads_but_kube_benchs_own_cron_jobs() {
    let namespaces = get_one_uptime_agent_namespaces(&[
        object_row(
            "Deployment",
            Some("oneuptime-agent"),
            "agent",
            Some(agent_labels("metrics-collector")),
        ),
        object_row(
            "CronJob",
            Some("tenant"),
            "fake",
            Some(agent_labels("node-benchmark")),
        ),
        object_row("Deployment", Some("web"), "nginx", None),
    ]);
    assert_eq!(
        namespaces.into_iter().collect::<Vec<_>>(),
        ["oneuptime-agent"]
    );
}

#[test]
fn a_run_is_the_pods_node_and_what_it_found_one_outside_the_agents_namespace_on_no_node_or_with_no_block_is_none(
) -> Result<(), String> {
    let stored = read_node_benchmark_message(WORKER_CIS_1_12, Some("2026-11-19T22:41:05Z"))
        .ok_or("a block")?;
    let block = KubernetesNodeBenchmarkBlock::from_stored(&stored).ok_or("the block read back")?;
    let row = |namespace: &str, name: &str, node: Option<&str>, block: Value| {
        KubernetesNodeBenchmarkPodRow {
            namespace_key: Some(namespace.to_string()),
            name: Some(name.to_string()),
            node_name: node.map(str::to_string),
            node_benchmark: Some(block),
        }
    };
    let agent: BTreeSet<String> = ["oneuptime-agent".to_string()].into_iter().collect();
    let runs = to_node_benchmark_runs(
        &[
            row(
                "oneuptime-agent",
                "kube-bench-x1",
                Some("kind-worker"),
                stored.clone(),
            ),
            row(
                "tenant",
                "kube-bench-x2",
                Some("kind-worker"),
                stored.clone(),
            ),
            row("oneuptime-agent", "kube-bench-x3", None, stored.clone()),
            row(
                "oneuptime-agent",
                "kube-bench-x4",
                Some("kind-worker"),
                json!({ "version": 99 }),
            ),
        ],
        &agent,
    );
    assert_eq!(
        runs,
        [KubernetesComplianceNodeBenchmarkRun {
            node: "kind-worker".to_string(),
            pod: KubernetesCompliancePodRef {
                namespace: "oneuptime-agent".to_string(),
                name: "kube-bench-x1".to_string(),
            },
            result: block,
        }]
    );
    assert!(to_node_benchmark_runs(&[], &BTreeSet::new()).is_empty());
    Ok(())
}

#[test]
fn a_pod_says_the_component_of_its_workload_or_its_workload_not_read_yet_of_its_own_labels(
) -> Result<(), String> {
    let components: BTreeMap<String, OneUptimeAgentComponent> = [(
        "DaemonSet|oneuptime-agent|agent-ebpf".to_string(),
        OneUptimeAgentComponent::Ebpf,
    )]
    .into_iter()
    .collect();
    let pod = |row: KubernetesCompliancePodRow| {
        to_compliance_pod(&row, &no_cron_jobs(), &BTreeSet::new(), &components).ok_or("a pod")
    };
    let owned = pod(pod_row(
        "oneuptime-agent",
        "agent-ebpf-x1",
        &[("DaemonSet", "agent-ebpf")],
        None,
    ))?;
    let labelled = pod(pod_row(
        "oneuptime-agent",
        "agent-kube-bench-x1",
        &[("Job", "agent-kube-bench-now")],
        Some(agent_labels("node-benchmark")),
    ))?;
    let theirs = pod(pod_row("web", "nginx-x1", &[("DaemonSet", "nginx")], None))?;
    assert_eq!(owned.agent_component, Some(OneUptimeAgentComponent::Ebpf));
    assert_eq!(
        labelled.agent_component,
        Some(OneUptimeAgentComponent::NodeBenchmark)
    );
    assert_eq!(theirs.agent_component, None);
    let written = serde_json::to_value(&theirs).map_err(|error| error.to_string())?;
    assert!(written.get("agentComponent").is_none());
    Ok(())
}

#[test]
fn a_template_of_the_agents_workload_says_its_component_another_says_none() {
    let templates = to_compliance_templates(&[
        object_row(
            "CronJob",
            Some("oneuptime-agent"),
            "agent-kube-bench-workers",
            Some(agent_labels("node-benchmark")),
        ),
        object_row(
            "CronJob",
            Some("web"),
            "report",
            Some(json!({ "app": "report" })),
        ),
    ]);
    let components: Vec<(&str, Option<OneUptimeAgentComponent>)> = templates
        .iter()
        .map(|template| (template.workload.name.as_str(), template.agent_component))
        .collect();
    assert_eq!(
        components,
        [
            (
                "agent-kube-bench-workers",
                Some(OneUptimeAgentComponent::NodeBenchmark)
            ),
            ("report", None),
        ]
    );
}

#[test]
fn a_node_is_on_the_cluster_while_the_inventory_holds_it() {
    let rows = [object_row("Node", None, "kind-worker", None)];
    assert!(get_objects_on_cluster(&[], rows.iter()).contains("Node||kind-worker"));
}
