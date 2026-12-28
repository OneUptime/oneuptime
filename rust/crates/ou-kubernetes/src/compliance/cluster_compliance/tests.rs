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
            "Deployment",
            Some("evil-tenant"),
            "spoofed-agent",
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

    // When cluster RBAC is present, only namespaces bound by a cluster-scoped agent
    // ClusterRoleBinding are trusted (arbitrary self-labeled tenant workloads are ignored).
    let crb = KubernetesComplianceBinding {
        name: "oneuptime-agent".to_string(),
        labels: Some(read_labels(Some(&agent_labels("metrics-collector")))),
        kind: "ClusterRoleBinding".to_string(),
        namespace: String::new(),
        spec: KubernetesRoleBindingSpec {
            role_ref: crate::policy_objects::KubernetesRoleRef {
                kind: "ClusterRole".to_string(),
                name: "oneuptime-agent".to_string(),
            },
            subjects: vec![crate::policy_objects::KubernetesSubject {
                kind: "ServiceAccount".to_string(),
                name: "oneuptime-agent".to_string(),
                namespace: Some("custom-ops".to_string()),
            }],
            truncated: None,
        },
    };
    let workloads = [
        object_row(
            "Deployment",
            Some("evil-tenant"),
            "spoofed-agent",
            Some(agent_labels("metrics-collector")),
        ),
        object_row(
            "Deployment",
            Some("custom-ops"),
            "real-agent",
            Some(agent_labels("metrics-collector")),
        ),
    ];
    let trusted = get_trusted_one_uptime_agent_namespaces(&workloads, &[crb], true);
    assert_eq!(trusted.into_iter().collect::<Vec<_>>(), ["custom-ops"]);
    // If RBAC is collected but no agent ClusterRoleBinding exists, fail closed (empty).
    assert!(get_trusted_one_uptime_agent_namespaces(&workloads, &[], true).is_empty());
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

// --- reading a cluster's compliance: compliance_response over the rows Node's stub gave ---

mod reading_a_clusters_compliance {
    use super::*;
    use crate::compliance::api_types::ComplianceRequirementStatus;
    use crate::compliance::scoring::KubernetesComplianceRequirementResult;

    pub(super) const CLUSTER_ID: &str = "22222222-2222-4222-8222-222222222222";

    /// A pod row as the pod statement returns it.
    pub(super) fn scan_row(pod: KubernetesCompliancePodRow) -> KubernetesCompliancePodScanRow {
        KubernetesCompliancePodScanRow {
            pod,
            node_name: None,
            node_benchmark: None,
        }
    }

    /// `podRow(namespace, name, { owners, spec })`, with the spec's block.
    pub(super) fn pod_row_with(
        namespace: &str,
        name: &str,
        owners: &[(&str, &str)],
        spec: Value,
    ) -> KubernetesCompliancePodRow {
        KubernetesCompliancePodRow {
            security: Some(security_of(&spec)),
            ..pod_row(namespace, name, owners, None)
        }
    }

    /// The `beforeEach` rows: kube-proxy and nginx, the web namespace, two EKS nodes.
    pub(super) fn inputs() -> KubernetesComplianceInputs {
        KubernetesComplianceInputs {
            cluster: KubernetesComplianceCluster {
                id: CLUSTER_ID.to_string(),
                name: "prod-eu".to_string(),
                provider: Some("EKS".to_string()),
            },
            now: Utc::now(),
            pod_rows: vec![
                scan_row(pod_row_with(
                    "kube-system",
                    "kube-proxy-x1",
                    &[("DaemonSet", "kube-proxy")],
                    json!({
                        "hostNetwork": true,
                        "containers": [{ "name": "kube-proxy", "securityContext": { "privileged": true } }],
                    }),
                )),
                scan_row(pod_row("web", "nginx", &[], None)),
            ],
            namespace_rows: vec![object_row("Namespace", Some(""), "web", Some(json!({})))],
            node_version_rows: vec![
                KubernetesComplianceNodeVersionRow {
                    name: None,
                    kubelet_version: Some("v1.33.2-eks-a".to_string()),
                },
                KubernetesComplianceNodeVersionRow {
                    name: None,
                    kubelet_version: Some("v1.32.9-eks-b".to_string()),
                },
            ],
            ..KubernetesComplianceInputs::default()
        }
    }

    /// `read(provider)`.
    pub(super) fn read_with(
        inputs: &KubernetesComplianceInputs,
        provider: Option<&str>,
    ) -> KubernetesComplianceResponse {
        compliance_response(&KubernetesComplianceInputs {
            cluster: KubernetesComplianceCluster {
                provider: provider.map(str::to_string),
                ..inputs.cluster.clone()
            },
            ..inputs.clone()
        })
    }

    pub(super) fn read(inputs: &KubernetesComplianceInputs) -> KubernetesComplianceResponse {
        compliance_response(inputs)
    }

    /// `frameworkOf(response, framework)`.
    pub(super) fn framework_in(
        response: &KubernetesComplianceResponse,
        framework: KubernetesComplianceFramework,
    ) -> Result<&KubernetesComplianceFrameworkResponse, String> {
        response
            .frameworks
            .iter()
            .find(|each| each.result.framework == framework)
            .ok_or(format!("no {framework:?}"))
    }

    pub(super) fn requirement_of<'a>(
        framework: &'a KubernetesComplianceFrameworkResponse,
        requirement: &str,
    ) -> Result<&'a KubernetesComplianceRequirementResult, String> {
        framework
            .result
            .requirements
            .iter()
            .find(|each| each.requirement == requirement)
            .ok_or(format!("no {requirement}"))
    }

    /// The statements `readCompliance` runs for this cluster: the pods (kube-bench's runs
    /// with them), the workloads, the namespaces, the nodes and the policy objects.
    const STATEMENTS: [&str; 5] = [
        POD_ROWS_SQL,
        WORKLOAD_ROWS_SQL,
        NAMESPACE_ROWS_SQL,
        NODE_VERSION_ROWS_SQL,
        POLICY_ROWS_SQL,
    ];

    #[test]
    fn reads_only_that_cluster_of_that_project_each_read_bounded() -> Result<(), String> {
        for sql in STATEMENTS.iter().chain([&NODE_BENCHMARK_ROWS_SQL]) {
            assert!(
                sql.contains(r#""projectId" = $1 AND "kubernetesClusterId" = $2"#),
                "{sql}"
            );
            assert!(sql.contains(r#""deletedAt" IS NULL"#), "{sql}");
            // `/LIMIT \$\d/`
            let limit = sql.find("LIMIT $").ok_or("no LIMIT")?;
            assert!(sql
                .get(limit + 7..limit + 8)
                .is_some_and(|digit| digit.chars().all(|c| c.is_ascii_digit())));
        }
        // A pod's security block and its images, never its whole spec.
        assert!(POD_ROWS_SQL.contains(r#""spec"->'security'"#));
        let outer = POD_ROWS_SQL
            .get(..POD_ROWS_SQL.find("FROM (SELECT").ok_or("no subquery")?)
            .unwrap_or("");
        let mut rest = outer.replace(
            r#"jsonb_path_query_array("spec", '$.containers[*].image')"#,
            "",
        );
        for key in [
            "security",
            "serviceAccountName",
            "nodeName",
            "nodeBenchmark",
        ] {
            rest = rest
                .replace(&format!(r#""spec"->'{key}'"#), "")
                .replace(&format!(r#""spec"->>'{key}'"#), "");
        }
        assert!(!rest.contains(r#""spec""#), "{rest}");
        // `$3` of the pod statement: one more than the cap, to tell a cluster past it.
        assert_eq!(MAX_COMPLIANCE_PODS + 1, 25_001);
        assert!(needs_node_benchmark_rows(MAX_COMPLIANCE_PODS + 1));
        assert!(!needs_node_benchmark_rows(MAX_COMPLIANCE_PODS));
        Ok(())
    }

    #[test]
    fn scores_against_the_standard_of_the_newest_version_the_nodes_report() -> Result<(), String> {
        let response = read(&inputs());
        assert_eq!(response.kubernetes_version.as_deref(), Some("1.33"));
        assert_eq!(response.standard_version, "1.33");
        assert!(response.is_managed_control_plane);
        assert_eq!(response.pod_count, 2);
        assert_eq!(response.pods_read, 2);
        assert!(!response.is_truncated);
        let names: Vec<&str> = response
            .namespaces
            .iter()
            .map(|each| each.name.as_str())
            .collect();
        assert_eq!(names, ["kube-system", "web"]);
        let baseline = framework_in(&response, KubernetesComplianceFramework::PssBaseline)?;
        assert_eq!(baseline.result.workloads_evaluated, 2);
        assert_eq!(baseline.result.workloads_passing, 1);
        Ok(())
    }

    #[test]
    fn with_no_cluster_role_from_the_agent_the_rbac_controls_are_not_evaluated(
    ) -> Result<(), String> {
        let response = read(&inputs());
        assert!(!response.has_policy_objects);
        let cis = framework_in(&response, KubernetesComplianceFramework::CisKubernetes)?;
        assert_eq!(
            cis.result.requirements.first().map(|row| row.status),
            Some(ComplianceRequirementStatus::NotEvaluated)
        );
        Ok(())
    }

    #[test]
    fn with_the_agents_rbac_they_are() -> Result<(), String> {
        let mut inputs = inputs();
        inputs.policy_rows = vec![KubernetesComplianceObjectRow {
            spec: Some(
                json!({ "rules": [{ "apiGroups": ["*"], "resources": ["*"], "verbs": ["*"] }] }),
            ),
            ..object_row(
                "ClusterRole",
                Some(""),
                "cluster-admin",
                Some(json!({ "kubernetes.io/bootstrapping": "rbac-defaults" })),
            )
        }];
        let response = read(&inputs);
        assert!(response.has_policy_objects);
        let cis = framework_in(&response, KubernetesComplianceFramework::CisKubernetes)?;
        assert_eq!(
            cis.result.requirements.first().map(|row| row.status),
            Some(ComplianceRequirementStatus::Passing)
        );
        Ok(())
    }

    /// A setting row as `findBy` hands it back.
    pub(super) fn setting(id: &str, framework: &str) -> KubernetesComplianceSettingRow {
        KubernetesComplianceSettingRow {
            id: Some(id.to_string()),
            framework: Some(framework.to_string()),
            ..KubernetesComplianceSettingRow::default()
        }
    }

    /// The stub's `findBy`: every setting for `readSettings`, the turned-off ones for the
    /// other two.
    pub(super) fn with_settings(
        mut inputs: KubernetesComplianceInputs,
        settings: Vec<KubernetesComplianceSettingRow>,
    ) -> KubernetesComplianceInputs {
        inputs.turned_off_rows = settings
            .iter()
            .filter(|setting| setting.is_enabled == Some(false))
            .cloned()
            .collect();
        inputs.setting_rows = settings;
        inputs
    }

    pub(super) fn time(text: &str) -> Result<DateTime<Utc>, String> {
        text.parse().map_err(|error| format!("{text}: {error}"))
    }

    #[test]
    fn applies_the_clusters_switches_says_who_turned_what_off_and_why_and_ignores_its_data_frameworks_settings(
    ) -> Result<(), String> {
        let namespace_off = KubernetesComplianceSettingRow {
            namespace: Some("kube-system".to_string()),
            is_enabled: Some(false),
            note: Some(" System components run privileged. ".to_string()),
            turned_off_at: Some(time("2026-11-12T09:00:00.000Z")?),
            turned_off_by_name: Some("Jane Doe".to_string()),
            ..setting("55555555-5555-4555-8555-555555555555", "PSS Baseline")
        };
        let data_off = KubernetesComplianceSettingRow {
            is_enabled: Some(false),
            ..setting("66666666-6666-4666-8666-666666666666", "PCI DSS")
        };
        let response = read(&with_settings(inputs(), vec![namespace_off, data_off]));
        let baseline = framework_in(&response, KubernetesComplianceFramework::PssBaseline)?;
        assert_eq!(baseline.result.turned_off_namespaces, ["kube-system"]);
        assert_eq!(baseline.result.score, Some(100.0));
        assert_eq!(
            to_json(&baseline.turned_off),
            json!([{
                "id": "55555555-5555-4555-8555-555555555555",
                "framework": "PSS Baseline",
                "resource": { "kind": "KubernetesCluster", "id": CLUSTER_ID, "name": "prod-eu" },
                "requirement": null,
                "namespace": "kube-system",
                "note": "System components run privileged.",
                "turnedOffAt": "2026-11-12T09:00:00.000Z",
                "turnedOffBy": "Jane Doe",
            }])
        );
        assert!(
            framework_in(&response, KubernetesComplianceFramework::PssRestricted)?
                .turned_off
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn a_workload_that_runs_no_pod_is_scored_from_its_template_read_with_the_workloads(
    ) -> Result<(), String> {
        let mut inputs = inputs();
        inputs.workload_rows = vec![KubernetesComplianceObjectRow {
            security: Some(security_of(&json!({
                "containers": [{ "name": "backup", "securityContext": { "privileged": true } }],
            }))),
            ..object_row("CronJob", Some("ops"), "nightly-backup", None)
        }];
        // One read of the workloads, their templates' blocks and never their whole spec.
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
        assert!(!WORKLOAD_ROWS_SQL
            .replace(r#""spec"->'security'"#, "")
            .contains(r#""spec""#));
        let response = read(&inputs);
        assert_eq!(response.template_count, Some(1));
        let baseline = framework_in(&response, KubernetesComplianceFramework::PssBaseline)?;
        let privileged = requirement_of(baseline, "Privileged Containers")?;
        // Beside kube-proxy, read from its running pod.
        assert_eq!(privileged.findings.len(), 2);
        assert_eq!(
            privileged
                .findings
                .first()
                .map(|finding| (&finding.object, finding.pod_count)),
            Some((&object("DaemonSet", "kube-system", "kube-proxy"), Some(1)))
        );
        assert_eq!(
            privileged.findings.get(1).map(to_json),
            Some(json!({
                "object": { "kind": "CronJob", "namespace": "ops", "name": "nightly-backup" },
                "details": [{ "container": "backup", "field": "securityContext.privileged", "value": "true" }],
                "isFromTemplate": true,
            }))
        );
        Ok(())
    }
}

mod reading_acceptances_and_the_pods {
    use super::reading_a_clusters_compliance::*;
    use super::*;
    use crate::compliance::api_types::ComplianceRequirementStatus;

    fn kube_proxy_accepted() -> KubernetesComplianceSettingRow {
        KubernetesComplianceSettingRow {
            requirement: Some("Privileged Containers".to_string()),
            namespace: Some("kube-system".to_string()),
            object_kind: Some("DaemonSet".to_string()),
            object_name: Some("kube-proxy".to_string()),
            is_enabled: Some(false),
            ..setting("77777777-7777-4777-8777-777777777777", "PSS Baseline")
        }
    }

    #[test]
    fn an_accepted_finding_is_listed_with_who_when_why_and_until_when_and_turns_nothing_off(
    ) -> Result<(), String> {
        let accepted = KubernetesComplianceSettingRow {
            note: Some(" kube-proxy programs iptables. ".to_string()),
            expires_at: Some(time("2027-05-01T00:00:00.000Z")?),
            turned_off_at: Some(time("2026-11-12T09:00:00.000Z")?),
            turned_off_by_name: Some("Jane Doe".to_string()),
            ..kube_proxy_accepted()
        };
        let inputs = KubernetesComplianceInputs {
            now: time("2026-11-19T12:00:00.000Z")?,
            ..with_settings(inputs(), vec![accepted])
        };
        let response = read(&inputs);
        let baseline = framework_in(&response, KubernetesComplianceFramework::PssBaseline)?;
        let privileged = requirement_of(baseline, "Privileged Containers")?;
        // kube-system is not turned off: only kube-proxy's finding is accepted.
        assert!(baseline.result.turned_off_namespaces.is_empty());
        assert!(baseline.turned_off.is_empty());
        assert_eq!(privileged.status, ComplianceRequirementStatus::Passing);
        let first = privileged
            .accepted
            .as_ref()
            .and_then(|accepted| accepted.first())
            .ok_or("nothing accepted")?;
        assert_eq!(
            first.finding.object,
            object("DaemonSet", "kube-system", "kube-proxy")
        );
        assert_eq!(first.acceptance_id, "77777777-7777-4777-8777-777777777777");
        assert_eq!(first.finding.pod_count, Some(1));
        assert_eq!(
            to_json(&baseline.acceptances),
            json!([{
                "id": "77777777-7777-4777-8777-777777777777",
                "framework": "PSS Baseline",
                "requirement": "Privileged Containers",
                "object": { "kind": "DaemonSet", "namespace": "kube-system", "name": "kube-proxy" },
                "note": "kube-proxy programs iptables.",
                "acceptedAt": "2026-11-12T09:00:00.000Z",
                "acceptedBy": "Jane Doe",
                "expiresAt": "2027-05-01T00:00:00.000Z",
                "isExpired": false,
                "isOnCluster": true,
            }])
        );
        // Node's findBy for the acceptances reads the cluster's turned-off settings
        // (`isEnabled` = false) with `objectKind`, as root: the read `read_acceptances` names.
        assert_eq!(
            framework_in(&response, KubernetesComplianceFramework::PssRestricted)?.acceptances,
            Some(Vec::new())
        );
        Ok(())
    }

    #[test]
    fn once_its_expiry_passes_the_finding_fails_again_and_the_acceptance_says_it_expired(
    ) -> Result<(), String> {
        let accepted = KubernetesComplianceSettingRow {
            note: Some("Until the CNI moves.".to_string()),
            expires_at: Some(time("2026-11-01T00:00:00.000Z")?),
            ..kube_proxy_accepted()
        };
        let inputs = KubernetesComplianceInputs {
            now: time("2026-11-19T12:00:00.000Z")?,
            ..with_settings(inputs(), vec![accepted])
        };
        let response = read(&inputs);
        let baseline = framework_in(&response, KubernetesComplianceFramework::PssBaseline)?;
        assert_eq!(
            baseline
                .acceptances
                .as_ref()
                .and_then(|acceptances| acceptances.first())
                .map(|acceptance| acceptance.is_expired),
            Some(true)
        );
        assert_eq!(
            requirement_of(baseline, "Privileged Containers")?.status,
            ComplianceRequirementStatus::Failing
        );
        Ok(())
    }

    #[test]
    fn an_acceptance_whose_object_is_gone_from_the_cluster_stays_listed_and_says_so(
    ) -> Result<(), String> {
        let accepted = KubernetesComplianceSettingRow {
            namespace: Some("kube-system".to_string()),
            object_kind: Some("DaemonSet".to_string()),
            object_name: Some("weave-net".to_string()),
            is_enabled: Some(false),
            note: Some("Weave needed host networking.".to_string()),
            ..setting("77777777-7777-4777-8777-777777777777", "PSS Baseline")
        };
        let response = read(&with_settings(inputs(), vec![accepted]));
        let baseline = framework_in(&response, KubernetesComplianceFramework::PssBaseline)?;
        let acceptances = baseline.acceptances.as_deref().unwrap_or_default();
        assert_eq!(acceptances.len(), 1);
        let acceptance = acceptances.first().ok_or("no acceptance")?;
        assert_eq!(acceptance.requirement, None);
        assert_eq!(
            (
                acceptance.object.kind.as_str(),
                acceptance.object.name.as_str()
            ),
            ("DaemonSet", "weave-net")
        );
        assert!(!acceptance.is_on_cluster);
        assert!(!acceptance.is_expired);
        assert_eq!(baseline.result.accepted_count, Some(0));
        Ok(())
    }

    /// #12345: one read of each pod's spec gives the scoring what it reads of it and
    /// kube-bench's block too.
    #[test]
    fn reads_each_pods_spec_once_its_security_its_images_and_kube_benchs_block_from_one_copy() {
        let sql = POD_ROWS_SQL
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        // The spec, read once in the subquery, and kept there by OFFSET 0.
        assert!(sql.contains(r#"FROM (SELECT "namespaceKey", "name", "labels", "ownerReferences", COALESCE("spec", '{}'::jsonb) || '{}'::jsonb AS "spec" FROM "KubernetesResource""#));
        assert!(sql.contains(r#"OFFSET 0) AS "pod" ORDER BY "namespaceKey", "name" LIMIT $3"#));
        assert_eq!(sql.matches(r#""KubernetesResource""#).count(), 1);
        for read in [
            r#""spec"->'security' AS "security""#,
            r#""spec"->>'serviceAccountName' AS "serviceAccountName""#,
            r#"jsonb_path_query_array("spec", '$.containers[*].image') AS "images""#,
            r#""spec"->>'nodeName' AS "nodeName""#,
            r#""spec"->'nodeBenchmark' AS "nodeBenchmark""#,
        ] {
            assert!(sql.contains(read), "{read}");
        }
        // The other statements read no pod.
        for other in [
            WORKLOAD_ROWS_SQL,
            NAMESPACE_ROWS_SQL,
            NODE_VERSION_ROWS_SQL,
            POLICY_ROWS_SQL,
        ] {
            assert!(!other.contains(r#""kind" = 'Pod'"#));
        }
    }
}

mod reading_kube_bench_and_the_cap {
    use super::reading_a_clusters_compliance::*;
    use super::*;
    use crate::compliance::api_types::ComplianceRequirementStatus;
    use crate::compliance::kube_bench_fixtures::CONTROL_PLANE_CIS_1_12;

    /// `agentWorkload(kind, name, component, namespace)`.
    pub(super) fn agent_workload(
        kind: &str,
        name: &str,
        component: &str,
        namespace: &str,
    ) -> KubernetesComplianceObjectRow {
        object_row(kind, Some(namespace), name, Some(agent_labels(component)))
    }

    /// `kubeBenchRun(namespace, name, nodeName, message)`.
    pub(super) fn kube_bench_run(
        namespace: &str,
        name: &str,
        node_name: Option<&str>,
        message: &str,
    ) -> KubernetesNodeBenchmarkPodRow {
        KubernetesNodeBenchmarkPodRow {
            namespace_key: Some(namespace.to_string()),
            name: Some(name.to_string()),
            node_name: node_name.map(str::to_string),
            node_benchmark: read_node_benchmark_message(message, Some("2026-11-19T22:41:07Z")),
        }
    }

    /// `kubeBenchPod(run)`: a kube-bench run as the one read of every pod returns it.
    pub(super) fn kube_bench_pod(
        run: &KubernetesNodeBenchmarkPodRow,
    ) -> KubernetesCompliancePodScanRow {
        KubernetesCompliancePodScanRow {
            pod: KubernetesCompliancePodRow {
                namespace_key: run.namespace_key.clone(),
                name: run.name.clone(),
                images: Some(json!([])),
                ..KubernetesCompliancePodRow::default()
            },
            node_name: run.node_name.clone(),
            node_benchmark: run.node_benchmark.clone(),
        }
    }

    /// The stub's rows: the pods, then a pod for each kube-bench run.
    pub(super) fn with_runs(
        mut inputs: KubernetesComplianceInputs,
        pods: Vec<KubernetesCompliancePodScanRow>,
        runs: &[KubernetesNodeBenchmarkPodRow],
    ) -> KubernetesComplianceInputs {
        inputs.pod_rows = pods
            .into_iter()
            .chain(runs.iter().map(kube_bench_pod))
            .collect();
        // The statement of their own runs only past the cap, as `needs_node_benchmark_rows`.
        inputs.node_benchmark_rows =
            needs_node_benchmark_rows(inputs.pod_rows.len()).then(|| runs.to_vec());
        inputs
    }

    fn many_pods() -> Vec<KubernetesCompliancePodScanRow> {
        (0..=MAX_COMPLIANCE_PODS)
            .map(|index| {
                scan_row(KubernetesCompliancePodRow {
                    security: None,
                    ..pod_row("web", &format!("p-{index}"), &[], None)
                })
            })
            .collect()
    }

    fn node(name: &str) -> KubernetesComplianceNodeVersionRow {
        KubernetesComplianceNodeVersionRow {
            name: Some(name.to_string()),
            kubelet_version: Some("v1.33.2".to_string()),
        }
    }

    #[test]
    fn past_the_pod_cap_reads_kube_benchs_runs_on_their_own_so_none_past_the_cap_is_missed(
    ) -> Result<(), String> {
        let mut inputs = inputs();
        inputs.workload_rows = vec![
            agent_workload(
                "Deployment",
                "kubernetes-agent",
                "metrics-collector",
                "oneuptime-agent",
            ),
            agent_workload(
                "CronJob",
                "kubernetes-agent-kube-bench-workers",
                "node-benchmark",
                "oneuptime-agent",
            ),
        ];
        inputs.node_version_rows = vec![node("kind-worker")];
        let runs = [kube_bench_run(
            "oneuptime-agent",
            "kubernetes-agent-kube-bench-workers-x1",
            Some("kind-worker"),
            WORKER_CIS_1_12,
        )];
        // The pod statement's LIMIT reads the cap and one more: kube-bench's pod is past it.
        let inputs = with_runs(inputs, many_pods(), &runs);
        assert!(inputs.node_benchmark_rows.is_some());
        let response = read_with(&inputs, None);
        assert!(response.is_truncated);
        let nodes: Vec<&str> = response
            .node_benchmark
            .iter()
            .flat_map(|benchmark| &benchmark.nodes)
            .map(|node| node.node.as_str())
            .collect();
        assert_eq!(nodes, ["kind-worker"]);
        Ok(())
    }

    #[test]
    fn says_so_when_a_cluster_has_more_pods_than_one_answer_scores() {
        let mut inputs = inputs();
        inputs.pod_rows = many_pods();
        let response = read_with(&inputs, None);
        assert!(response.is_truncated);
        assert_eq!(response.pod_count, MAX_COMPLIANCE_PODS as u64);
        assert!(!response.is_managed_control_plane);
    }

    #[test]
    fn reads_kube_benchs_runs_from_the_agents_own_namespace_alone_and_scores_the_node_controls_by_node(
    ) -> Result<(), String> {
        let mut inputs = inputs();
        inputs.workload_rows = vec![
            agent_workload(
                "Deployment",
                "kubernetes-agent",
                "metrics-collector",
                "oneuptime-agent",
            ),
            agent_workload(
                "CronJob",
                "kubernetes-agent-kube-bench-workers",
                "node-benchmark",
                "oneuptime-agent",
            ),
            // A CronJob dressed as kube-bench in a tenant's namespace makes it no agent's.
            agent_workload("CronJob", "fake-kube-bench", "node-benchmark", "tenant"),
        ];
        inputs.node_version_rows = vec![node("kind-control-plane"), node("kind-worker")];
        let runs = [
            kube_bench_run(
                "oneuptime-agent",
                "kubernetes-agent-kube-bench-control-plane-x1",
                Some("kind-control-plane"),
                CONTROL_PLANE_CIS_1_12,
            ),
            kube_bench_run(
                "oneuptime-agent",
                "kubernetes-agent-kube-bench-workers-x1",
                Some("kind-worker"),
                WORKER_CIS_1_12,
            ),
            // Forged: every check passing, from outside the agent's namespace.
            kube_bench_run(
                "tenant",
                "fake-kube-bench-x1",
                Some("kind-worker"),
                r#"{"oneuptimeNodeBenchmark":1,"benchmark":"cis-1.12","targets":"node","pass":"4.1.1 4.1.9","fail":"","warn":"","manual":""}"#,
            ),
            // On no node: not a run.
            kube_bench_run(
                "oneuptime-agent",
                "kubernetes-agent-kube-bench-workers-pending",
                None,
                WORKER_CIS_1_12,
            ),
        ];
        let pods = inputs.pod_rows.clone();
        let inputs = with_runs(inputs, pods, &runs);
        // Read with the pods, in the one read of their specs (#12345).
        assert_eq!(inputs.node_benchmark_rows, None);
        assert!(POD_ROWS_SQL.contains(r#""spec"->'nodeBenchmark' AS "nodeBenchmark""#));
        let response = read_with(&inputs, None);
        let benchmark = response
            .node_benchmark
            .as_ref()
            .ok_or("no node benchmark")?;
        assert_eq!(benchmark.benchmark, "cis-1.12");
        let nodes: Vec<(&str, bool)> = benchmark
            .nodes
            .iter()
            .map(|node| (node.node.as_str(), node.is_control_plane))
            .collect();
        assert_eq!(
            nodes,
            [("kind-control-plane", true), ("kind-worker", false)]
        );
        let cis = framework_in(&response, KubernetesComplianceFramework::CisKubernetes)?;
        let kubelet_service = requirement_of(cis, "4.1.1")?;
        assert_eq!(kubelet_service.status, ComplianceRequirementStatus::Failing);
        let failing: Vec<&str> = kubelet_service
            .findings
            .iter()
            .map(|finding| finding.object.name.as_str())
            .collect();
        assert_eq!(failing, ["kind-control-plane", "kind-worker"]);
        assert_eq!(cis.result.requirements.len(), 27 + 65);
        Ok(())
    }
}

mod reading_nodes_and_the_agent {
    use super::reading_a_clusters_compliance::*;
    use super::reading_kube_bench_and_the_cap::agent_workload;
    use super::*;
    use crate::compliance::agent_workloads::OneUptimeAgentComponent;

    #[test]
    fn with_no_kube_bench_run_says_none_and_scores_the_cis_benchmark_from_the_api_alone(
    ) -> Result<(), String> {
        let response = read(&inputs());
        assert_eq!(response.node_benchmark, None);
        assert_eq!(to_json(&response).get("nodeBenchmark"), Some(&Value::Null));
        assert_eq!(
            framework_in(&response, KubernetesComplianceFramework::CisKubernetes)?
                .result
                .requirements
                .len(),
            27
        );
        // The NSA/CISA guide is scored with the others.
        assert!(
            !framework_in(&response, KubernetesComplianceFramework::NsaCisaHardening)?
                .result
                .requirements
                .is_empty()
        );
        Ok(())
    }

    /// `nodeAcceptance(id, node, note)`.
    fn node_acceptance(id: &str, node: &str, note: &str) -> KubernetesComplianceSettingRow {
        KubernetesComplianceSettingRow {
            requirement: Some("4.1.1".to_string()),
            object_kind: Some("Node".to_string()),
            object_name: Some(node.to_string()),
            is_enabled: Some(false),
            note: Some(note.to_string()),
            ..setting(id, "CIS Kubernetes")
        }
    }

    #[test]
    fn a_nodes_accepted_finding_is_listed_on_the_cluster_while_its_node_is() -> Result<(), String> {
        let mut inputs = with_settings(
            inputs(),
            vec![
                node_acceptance(
                    "33333333-3333-4333-8333-333333333333",
                    "kind-worker",
                    "The kind node image ships the kubelet's drop-in this way.",
                ),
                node_acceptance(
                    "44444444-4444-4444-8444-444444444444",
                    "deleted-node",
                    "Gone.",
                ),
            ],
        );
        inputs.node_version_rows = vec![KubernetesComplianceNodeVersionRow {
            name: Some("kind-worker".to_string()),
            kubelet_version: Some("v1.33.2".to_string()),
        }];
        let response = read_with(&inputs, None);
        let cis = framework_in(&response, KubernetesComplianceFramework::CisKubernetes)?;
        let acceptances: Vec<(&KubernetesComplianceObject, bool)> = cis
            .acceptances
            .iter()
            .flatten()
            .map(|entry| (&entry.object, entry.is_on_cluster))
            .collect();
        assert_eq!(
            acceptances,
            [
                (&object("Node", "", "kind-worker"), true),
                (&object("Node", "", "deleted-node"), false),
            ]
        );
        Ok(())
    }

    #[test]
    fn the_agents_own_workloads_findings_say_which_of_its_components_they_are() -> Result<(), String>
    {
        let mut inputs = inputs();
        inputs.workload_rows = vec![agent_workload(
            "DaemonSet",
            "kubernetes-agent-ebpf",
            "ebpf-instrument",
            "oneuptime-agent",
        )];
        inputs.pod_rows = vec![
            scan_row(pod_row_with(
                "oneuptime-agent",
                "kubernetes-agent-ebpf-x1",
                &[("DaemonSet", "kubernetes-agent-ebpf")],
                json!({
                    "hostPID": true,
                    "containers": [{ "name": "ebpf-instrument", "securityContext": { "privileged": true } }],
                }),
            )),
            scan_row(pod_row_with(
                "kube-system",
                "cilium-x1",
                &[("DaemonSet", "cilium")],
                json!({ "containers": [{ "name": "agent", "securityContext": { "privileged": true } }] }),
            )),
        ];
        let response = read_with(&inputs, None);
        let baseline = framework_in(&response, KubernetesComplianceFramework::PssBaseline)?;
        let privileged = requirement_of(baseline, "Privileged Containers")?;
        let components: Vec<(&str, Option<OneUptimeAgentComponent>)> = privileged
            .findings
            .iter()
            .map(|finding| {
                (
                    finding.object.name.as_str(),
                    finding
                        .one_uptime_agent
                        .as_ref()
                        .and_then(|agent| agent.component),
                )
            })
            .collect();
        assert_eq!(
            components,
            [
                ("cilium", None),
                ("kubernetes-agent-ebpf", Some(OneUptimeAgentComponent::Ebpf))
            ]
        );
        Ok(())
    }
}
