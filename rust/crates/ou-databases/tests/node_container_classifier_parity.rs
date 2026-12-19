//! The database container classifier, beside what Node's own code said: `tests/fixtures/
//! node_container_classifier.json.gz` was written by Node's `DatabaseContainerClassifier.ts` and
//! `DatabaseContainerCommand.ts` at `9d77202ce4e` (the generator is named in the pull request that
//! added it), over images of every kind the classifier tells apart, command lines of servers,
//! clients, keep-alives, launchers and scripts, 1,800 seeded random pods (operator and chart
//! labels, owners, phases, ports, sidecars, commands, values of the wrong type), their pooler
//! pods, candidate groups of mixed engines, 700 Docker / Podman containers, and the constants and
//! the Postgres projection the discovery job sends.

use ou_databases::container_classifier::{
    attach_pooler_services, classify_container, classify_image, classify_kubernetes_pod,
    classify_kubernetes_pooler_pod, database_workload_name_label_values,
    group_kubernetes_database_candidates, has_database_workload_labels, normalize_image_repository,
    parse_image_version, pick_most_specific_database_system, KubernetesDatabaseCandidate,
    KubernetesPoolerService, DATABASE_OPERATOR_LABEL_KEYS,
};
use ou_databases::container_command::{
    classify_container_command, container_command_known_words, container_command_projection_sql,
    reduce_container_command,
};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NODE: &[u8] = include_bytes!("fixtures/node_container_classifier.json.gz");

fn fixture() -> Result<Value, Box<dyn std::error::Error>> {
    Ok(serde_json::from_reader(flate2::read::GzDecoder::new(NODE))?)
}

fn list<'a>(node: &'a Value, key: &str) -> &'a [Value] {
    node[key].as_array().map(Vec::as_slice).unwrap_or_default()
}

/// Fails with every case that differs.
fn agree(what: &str, wrong: Vec<String>) -> TestResult {
    if wrong.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{} {what} differ from Node's:\n{}",
        wrong.len(),
        wrong
            .iter()
            .take(15)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    )
    .into())
}

#[test]
fn images_are_read_as_node_read_them() -> TestResult {
    let node = fixture()?;
    let mut wrong = Vec::new();
    for case in list(&node, "images") {
        let image = case[0].as_str();
        let ours = json!([
            case[0],
            normalize_image_repository(image),
            parse_image_version(image),
            classify_image(image).to_json(),
        ]);
        if &ours != case {
            wrong.push(format!("ours: {ours}\nnode: {case}"));
        }
    }
    assert!(list(&node, "images").len() > 80);
    agree("images", wrong)
}

#[test]
fn command_lines_are_read_as_node_read_them() -> TestResult {
    let node = fixture()?;
    let mut wrong = Vec::new();
    for case in list(&node, "commands") {
        let role = classify_container_command(
            Some(&case[0]),
            Some(&case[1]).filter(|args| !args.is_null()),
        );
        if role.as_str() != case[2].as_str().unwrap_or_default() {
            wrong.push(format!(
                "{} / {}: ours {}, node {}",
                case[0],
                case[1],
                role.as_str(),
                case[2]
            ));
        }
        if !case[3].is_null() {
            let argv = case[0].as_array().cloned().unwrap_or_default();
            let ours = json!(reduce_container_command(&argv));
            if ours != case[3] {
                wrong.push(format!(
                    "reduced {}: ours {ours}, node {}",
                    case[0], case[3]
                ));
            }
        }
    }
    agree("command lines", wrong)
}

#[test]
fn pods_are_classified_as_node_classified_them() -> TestResult {
    let node = fixture()?;
    let mut wrong = Vec::new();
    let cases = list(&node, "pods");
    assert_eq!(cases.len(), 1_800);
    for (index, case) in cases.iter().enumerate() {
        let candidate = classify_kubernetes_pod(&case["pod"], case["stateful"].as_object())
            .map(|candidate| candidate.to_json());
        let candidate = candidate.unwrap_or(Value::Null);
        if candidate != case["candidate"] {
            wrong.push(format!(
                "pod {index}: {}\n  stateful: {}\n  ours: {candidate}\n  node: {}",
                case["pod"], case["stateful"], case["candidate"]
            ));
        }
        let pooler = classify_kubernetes_pooler_pod(&case["pod"])
            .map(|pooler| pooler.to_json())
            .unwrap_or(Value::Null);
        if pooler != case["pooler"] {
            wrong.push(format!(
                "pooler {index}: {}\n  ours: {pooler}\n  node: {}",
                case["pod"], case["pooler"]
            ));
        }
    }
    agree("pods", wrong)
}

fn candidate_of(value: &Value) -> KubernetesDatabaseCandidate {
    let text = |key: &str| value[key].as_str().unwrap_or_default().to_string();
    let maybe = |key: &str| value[key].as_str().map(str::to_string);
    let texts = |key: &str| {
        value[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    };
    KubernetesDatabaseCandidate {
        system: text("system"),
        namespace: text("namespace"),
        workload_kind: text("workloadKind"),
        workload_name: text("workloadName"),
        owner_kind: maybe("ownerKind"),
        owner_name: maybe("ownerName"),
        pod_name: text("podName"),
        container_name: text("containerName"),
        image: maybe("image"),
        version: maybe("version"),
        ports: value["ports"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_u64)
            .filter_map(|port| u16::try_from(port).ok())
            .collect(),
        operator: maybe("operator"),
        role: match value["role"].as_str() {
            Some("primary") => Some("primary"),
            Some("replica") => Some("replica"),
            _ => None,
        },
        service_names: texts("serviceNames"),
        headless_service_name: maybe("headlessServiceName"),
        evidence: texts("evidence"),
    }
}

#[test]
fn candidates_are_grouped_as_node_grouped_them() -> TestResult {
    let node = fixture()?;
    let mut wrong = Vec::new();
    for (index, case) in list(&node, "groups").iter().enumerate() {
        let candidates: Vec<KubernetesDatabaseCandidate> =
            list(case, "candidates").iter().map(candidate_of).collect();
        let poolers: Vec<KubernetesPoolerService> = list(case, "poolers")
            .iter()
            .map(|pooler| KubernetesPoolerService {
                system: pooler["system"].as_str().unwrap_or_default().to_string(),
                namespace: pooler["namespace"].as_str().unwrap_or_default().to_string(),
                cluster_name: pooler["clusterName"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                service_name: pooler["serviceName"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            })
            .collect();
        let groups =
            attach_pooler_services(group_kubernetes_database_candidates(&candidates), &poolers);
        let ours = Value::Array(groups.iter().map(|group| group.to_json()).collect());
        if ours != case["groups"] {
            wrong.push(format!(
                "groups {index}:\n  ours: {ours}\n  node: {}",
                case["groups"]
            ));
        }
    }
    agree("groups", wrong)
}

#[test]
fn containers_are_classified_as_node_classified_them() -> TestResult {
    let node = fixture()?;
    let mut wrong = Vec::new();
    for case in list(&node, "containers") {
        let ours = classify_container(&case["container"])
            .map(|classification| classification.to_json())
            .unwrap_or(Value::Null);
        if ours != case["classification"] {
            wrong.push(format!(
                "{}\n  ours: {ours}\n  node: {}",
                case["container"], case["classification"]
            ));
        }
    }
    agree("containers", wrong)
}

#[test]
fn the_constants_and_the_projection_are_nodes() -> TestResult {
    let node = fixture()?;
    let mut wrong = Vec::new();
    for case in list(&node, "mostSpecific") {
        let systems: Vec<&str> = case[0]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let ours = json!(pick_most_specific_database_system(systems.iter().copied()));
        if ours != case[1] {
            wrong.push(format!(
                "most specific of {}: ours {ours}, node {}",
                case[0], case[1]
            ));
        }
    }
    for case in list(&node, "hasWorkloadLabels") {
        if json!(has_database_workload_labels(&case[0])) != case[1] {
            wrong.push(format!("workload labels {}: node {}", case[0], case[1]));
        }
    }
    if json!(container_command_known_words()) != node["knownWords"] {
        wrong.push("the known words".to_string());
    }
    if json!(database_workload_name_label_values()) != node["workloadNameLabelValues"] {
        wrong.push("the workload name label values".to_string());
    }
    if json!(DATABASE_OPERATOR_LABEL_KEYS) != node["operatorLabelKeys"] {
        wrong.push("the operator label keys".to_string());
    }
    let projection = container_command_projection_sql("v.argv", "$8::text[]");
    if json!(projection) != node["projection"] {
        wrong.push(format!(
            "the projection:\n  ours: {projection}\n  node: {}",
            node["projection"]
        ));
    }
    agree("constants", wrong)
}
