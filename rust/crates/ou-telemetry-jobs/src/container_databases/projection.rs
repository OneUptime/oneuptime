//! Kubernetes pod and Docker/Podman container row projections and grouping.

use super::*;

/// A Pod row as the candidate-pod query reads it (`KubernetesPodRow`).
#[derive(Debug, Clone, Default)]
pub struct KubernetesPodRow {
    /// Its namespace.
    pub namespace_key: String,
    /// Its name.
    pub name: String,
    /// Its phase.
    pub phase: Option<String>,
    /// Its labels.
    pub labels: Value,
    /// Its owners.
    pub owner_references: Value,
    /// Its containers, projected.
    pub containers: Value,
    /// Its Ready condition: `{ status, lastTransitionTime }`.
    pub ready_condition: Value,
    /// Its timestamps.
    pub timing: MemberTiming,
}

/// What a pod's status says of one of its containers (`ContainerRunState`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ContainerRunState {
    ready: Option<bool>,
    state: String,
}

/// `containerRunState`.
pub(super) fn container_run_state(
    row: &KubernetesPodRow,
    container_name: &str,
) -> Option<ContainerRunState> {
    if container_name.is_empty() {
        return None;
    }
    let containers = row.containers.as_array()?;
    let container = containers.iter().find(|container| {
        container.is_object()
            && container.get("name").and_then(Value::as_str) == Some(container_name)
    })?;
    let ready = container.get("ready").and_then(Value::as_bool);
    let state = read_text(container.get("state")).to_lowercase();
    if ready.is_none() && state.is_empty() {
        return None;
    }
    Some(ContainerRunState { ready, state })
}

/// `isRunningKubernetesMember`: the pod's phase serves and its database container runs - a
/// crash-looping one, kept in phase Running, does not.
pub fn is_running_kubernetes_member(row: &KubernetesPodRow, database_container: &str) -> bool {
    let phase = js_trim(row.phase.as_deref().unwrap_or("")).to_lowercase();
    if !(phase.is_empty() || phase == "running") {
        return false;
    }
    let Some(status) = container_run_state(row, database_container) else {
        return true;
    };
    match status.state.as_str() {
        "running" => true,
        "waiting" | "terminated" => false,
        _ => status.ready != Some(false),
    }
}

/// `kubernetesMemberTiming`: a pod's timing measured from when it last became Ready - a
/// crash-looping pod never proves its lifetime - or from its creation when its database
/// container serves while a sidecar holds the pod back, or when no Ready condition is reported.
pub fn kubernetes_member_timing(row: &KubernetesPodRow, database_container: &str) -> MemberTiming {
    let created = row
        .timing
        .resource_creation_timestamp
        .or(row.timing.created_at);
    let condition = row.ready_condition.as_object();
    let condition_status = condition
        .map(|condition| read_text(condition.get("status")).to_lowercase())
        .unwrap_or_default();
    let mut started_at = created;
    if condition_status == "true" {
        let ready_since =
            condition.and_then(|condition| text_time(condition.get("lastTransitionTime")));
        if let Some(ready_since) = ready_since {
            started_at = Some(created.map_or(ready_since, |created| created.max(ready_since)));
        }
    } else if !condition_status.is_empty() {
        let serves = container_run_state(row, database_container)
            .is_some_and(|status| status.ready == Some(true) && status.state == "running");
        started_at = if serves { created } else { None };
    }
    MemberTiming {
        last_seen_at: row.timing.last_seen_at,
        resource_creation_timestamp: started_at,
        created_at: None,
    }
}

/// `projectContainers`: the projected containers as the classifier's.
pub(super) fn project_containers(value: &Value) -> Vec<Value> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut containers = Vec::new();
    for container in items {
        let Some(container) = container.as_object() else {
            continue;
        };
        let mut ports = Vec::new();
        for declared in container
            .get("ports")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let port = match declared.as_object() {
                Some(object) => object.get("containerPort"),
                None => Some(declared),
            };
            let parsed = match port {
                Some(Value::Number(number)) => number.as_f64(),
                Some(Value::String(text)) if !js_trim(text).is_empty() => {
                    js_trim(text).parse::<f64>().ok()
                }
                _ => None,
            };
            if let Some(parsed) =
                parsed.filter(|parsed| parsed.fract() == 0.0 && parsed.is_finite())
            {
                ports.push(json!({ "containerPort": parsed }));
            }
        }
        let image = container
            .get("image")
            .and_then(Value::as_str)
            .filter(|image| !js_trim(image).is_empty());
        let command: Vec<Value> = container
            .get("command")
            .and_then(Value::as_array)
            .map(|command| {
                command
                    .iter()
                    .map(|entry| match entry {
                        Value::String(_) => entry.clone(),
                        _ => Value::Null,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut projected = Map::new();
        if let Some(name) = container.get("name").and_then(Value::as_str) {
            projected.insert("name".to_string(), json!(name));
        }
        if let Some(image) = image {
            projected.insert("image".to_string(), json!(image));
        }
        projected.insert("ports".to_string(), Value::Array(ports));
        projected.insert("command".to_string(), Value::Array(command));
        containers.push(Value::Object(projected));
    }
    containers
}

/// `projectOwnerReferences`: `{ items: [...] }`, or a bare array.
pub(super) fn project_owner_references(value: &Value) -> Vec<Value> {
    let items = match value {
        Value::Array(items) => Some(items),
        Value::Object(object) => object.get("items").and_then(Value::as_array),
        _ => None,
    };
    items
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .map(|item| {
            let mut owner = Map::new();
            if let Some(kind) = item.get("kind").and_then(Value::as_str) {
                owner.insert("kind".to_string(), json!(kind));
            }
            if let Some(name) = item.get("name").and_then(Value::as_str) {
                owner.insert("name".to_string(), json!(name));
            }
            Value::Object(owner)
        })
        .collect()
}

/// `toKubernetesPodLike`: a candidate row as the classifier's pod, the images its projected
/// spec lacks filled in from its `KubernetesContainer` rows.
pub fn to_kubernetes_pod_like(
    row: &KubernetesPodRow,
    images: &[(String, String)],
) -> Option<Value> {
    let name = js_trim(&row.name);
    if name.is_empty() {
        return None;
    }
    let mut containers = project_containers(&row.containers);
    if containers.is_empty() {
        containers = images
            .iter()
            .map(|(name, image)| json!({ "name": name, "image": image, "ports": [] }))
            .collect();
    } else if !images.is_empty() {
        for container in &mut containers {
            if container.get("image").is_some() {
                continue;
            }
            let container_name = container.get("name").and_then(Value::as_str);
            let found = images
                .iter()
                .find(|(name, _)| Some(name.as_str()) == container_name);
            if let (Some((_, image)), Some(object)) = (found, container.as_object_mut()) {
                object.insert("image".to_string(), json!(image));
            }
        }
    }
    Some(json!({
        "namespaceKey": js_trim(&row.namespace_key),
        "name": name,
        "phase": row.phase,
        "labels": if row.labels.is_object() { row.labels.clone() } else { json!({}) },
        "ownerReferences": { "items": project_owner_references(&row.owner_references) },
        "spec": { "containers": containers },
    }))
}

/// `isMissingImages`.
pub(super) fn is_missing_images(row: &KubernetesPodRow) -> bool {
    let containers = project_containers(&row.containers);
    containers.is_empty()
        || containers
            .iter()
            .any(|container| container.get("image").is_none())
}

/// `statefulSetOwnerNames`.
pub(super) fn stateful_set_owner_names(row: &KubernetesPodRow) -> Vec<String> {
    project_owner_references(&row.owner_references)
        .iter()
        .filter(|owner| {
            owner
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase()
                == "statefulset"
        })
        .map(|owner| read_text(owner.get("name")))
        .filter(|name| !name.is_empty())
        .collect()
}

/// `podKey`.
pub(super) fn pod_key(namespace: &str, pod_name: &str) -> String {
    format!("{namespace}\u{0}{pod_name}")
}

/// `hashText`: 32-bit FNV-1a over the UTF-16 code units.
pub fn hash_text(value: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for unit in value.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// `capGroups`: at most [`MAX_DATABASES_PER_PARENT`] workloads a parent a run - a different
/// share each run (a salted hash, not the alphabet) - in their original order.
pub fn cap_groups<T>(
    groups: Vec<T>,
    key_of: impl Fn(&T) -> String,
    parent_label: &str,
    run_salt: &str,
) -> Vec<T> {
    if groups.len() <= MAX_DATABASES_PER_PARENT {
        return groups;
    }
    tracing::warn!(
        "{JOB_NAME}: {parent_label} runs {} database workloads; {MAX_DATABASES_PER_PARENT} were upserted this run (a different share each run), {} skipped",
        groups.len(),
        groups.len() - MAX_DATABASES_PER_PARENT
    );
    let keys: Vec<String> = groups.iter().map(&key_of).collect();
    let mut order: Vec<usize> = (0..groups.len()).collect();
    order.sort_by(|a, b| {
        let hash = |index: usize| {
            hash_text(&format!(
                "{run_salt}\u{0}{}",
                keys.get(index).map_or("", String::as_str)
            ))
        };
        hash(*a).cmp(&hash(*b)).then_with(|| {
            js_compare(
                keys.get(*a).map_or("", String::as_str),
                keys.get(*b).map_or("", String::as_str),
            )
        })
    });
    let kept: HashSet<usize> = order.into_iter().take(MAX_DATABASES_PER_PARENT).collect();
    groups
        .into_iter()
        .enumerate()
        .filter(|(index, _)| kept.contains(index))
        .map(|(_, group)| group)
        .collect()
}

/// A Docker or Podman container row (`ContainerRowLike`).
#[derive(Debug, Clone, Default)]
pub struct ContainerRow {
    /// Its name.
    pub name: String,
    /// Its id.
    pub container_id: Option<String>,
    /// Its image.
    pub image_name: Option<String>,
    /// Its state.
    pub state: Option<String>,
    /// Its labels.
    pub labels: Value,
    /// Its timestamps.
    pub timing: MemberTiming,
}

/// One database of a host (`ContainerDatabaseGroup`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerDatabaseGroup {
    /// Its engine.
    pub system: String,
    /// A Compose or Swarm service when any member was grouped by one.
    pub workload_kind: ContainerWorkloadKind,
    /// Its workload's name.
    pub workload_name: String,
    /// Its members' names.
    pub container_names: Vec<String>,
    /// Their full ids, the form telemetry is keyed by.
    pub container_ids: Vec<String>,
    /// Its version.
    pub version: Option<String>,
    /// Its members running now.
    pub instance_count: i64,
    /// A running member has lived [`MIN_OBSERVED_LIFETIME_MS`].
    pub may_create: bool,
}

/// `CONTAINER_WORKLOAD_KIND_RANK`.
pub(super) fn workload_kind_rank(kind: ContainerWorkloadKind) -> u8 {
    match kind {
        ContainerWorkloadKind::Container => 0,
        ContainerWorkloadKind::ComposeService => 1,
        ContainerWorkloadKind::SwarmService => 2,
    }
}

/// `FULL_CONTAINER_ID_REGEX`: 64 hex digits.
pub(super) fn is_full_container_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// `groupContainerDatabases`: container rows folded into one entry per database workload
/// (engine family and Swarm / Compose service, else container name), its engine the most
/// specific its members report and its version the first such member's. Stopped containers and
/// rows the host's inventory no longer refreshes are left out. Sorted.
pub fn group_container_databases(rows: &[ContainerRow]) -> Vec<ContainerDatabaseGroup> {
    let state_of = |row: &ContainerRow| js_trim(row.state.as_deref().unwrap_or("")).to_lowercase();
    let live: Vec<&ContainerRow> = rows
        .iter()
        .filter(|row| !STOPPED_CONTAINER_STATES.contains(&state_of(row).as_str()))
        .collect();
    let newest = newest_seen_at(live.iter().map(|row| &row.timing));
    let mut sorted: Vec<&ContainerRow> = live
        .into_iter()
        .filter(|row| is_fresh_member(row.timing.last_seen_at, newest))
        .collect();
    sorted.sort_by(|a, b| js_compare(js_trim(&a.name), js_trim(&b.name)));
    let mut keys: Vec<String> = Vec::new();
    let mut groups: HashMap<String, ContainerDatabaseGroup> = HashMap::new();
    let mut reports: HashMap<String, Vec<(String, Option<String>)>> = HashMap::new();
    for row in sorted {
        let container = json!({
            "name": js_trim(&row.name),
            "imageName": row.image_name,
            "containerId": row.container_id,
            "labels": if row.labels.is_object() { row.labels.clone() } else { Value::Null },
        });
        let Some(classification) = classify_container(&container) else {
            continue;
        };
        let family =
            family_of(&classification.system).unwrap_or_else(|| classification.system.clone());
        let key = format!("{family}\u{0}{}", classification.workload_name);
        let group = groups.entry(key.clone()).or_insert_with(|| {
            keys.push(key.clone());
            ContainerDatabaseGroup {
                system: classification.system.clone(),
                workload_kind: classification.workload_kind,
                workload_name: classification.workload_name.clone(),
                container_names: Vec::new(),
                container_ids: Vec::new(),
                version: None,
                instance_count: 0,
                may_create: false,
            }
        });
        if group
            .container_names
            .contains(&classification.container_name)
        {
            continue;
        }
        group
            .container_names
            .push(classification.container_name.clone());
        if workload_kind_rank(classification.workload_kind)
            > workload_kind_rank(group.workload_kind)
        {
            group.workload_kind = classification.workload_kind;
        }
        reports.entry(key.clone()).or_default().push((
            classification.system.clone(),
            classification.version.clone(),
        ));
        let container_id = js_trim(row.container_id.as_deref().unwrap_or("")).to_string();
        if is_full_container_id(&container_id) && !group.container_ids.contains(&container_id) {
            group.container_ids.push(container_id);
        }
        let state = state_of(row);
        if state.is_empty() || state == "running" {
            group.instance_count += 1;
            if has_proven_lifetime(&row.timing) {
                group.may_create = true;
            }
        }
    }
    let mut result: Vec<ContainerDatabaseGroup> = Vec::new();
    for key in keys {
        let Some(mut group) = groups.remove(&key) else {
            continue;
        };
        let reported = reports.remove(&key).unwrap_or_default();
        let system =
            pick_most_specific_database_system(reported.iter().map(|(system, _)| system.as_str()))
                .unwrap_or_else(|| group.system.clone());
        group.version = reported
            .iter()
            .find(|(reported_system, version)| {
                *reported_system == system && version.as_deref().is_some_and(|v| !v.is_empty())
            })
            .and_then(|(_, version)| version.clone());
        group.system = system;
        result.push(group);
    }
    result.sort_by(|a, b| {
        js_compare(&a.workload_name, &b.workload_name)
            .then_with(|| js_compare(&a.system, &b.system))
    });
    result
}

/// `keyForKubernetesPod`.
pub fn key_for_kubernetes_pod(
    project_id: &str,
    cluster: &str,
    namespace: &str,
    pod: &str,
) -> String {
    let mut attributes = BTreeMap::new();
    if !js_trim(cluster).is_empty() {
        attributes.insert("k8s.cluster.name", cluster);
    }
    if !js_trim(namespace).is_empty() {
        attributes.insert("k8s.namespace.name", namespace);
    }
    attributes.insert("k8s.pod.name", pod);
    compute_entity_key(project_id, "k8s.pod", &attributes)
}

/// `keyForKubernetesDeployment`.
pub fn key_for_kubernetes_deployment(
    project_id: &str,
    cluster: &str,
    namespace: &str,
    deployment: &str,
) -> String {
    let mut attributes = BTreeMap::new();
    if !js_trim(cluster).is_empty() {
        attributes.insert("k8s.cluster.name", cluster);
    }
    if !js_trim(namespace).is_empty() {
        attributes.insert("k8s.namespace.name", namespace);
    }
    attributes.insert("k8s.deployment.name", deployment);
    compute_entity_key(project_id, "k8s.deployment", &attributes)
}

/// A StatefulSet's name, namespace and spec.
pub(super) type StatefulSetRow = (Option<String>, Option<String>, Option<Value>);

/// A pod's container: the pod's namespace and name, the container's name and its image.
pub(super) type ContainerImageRow = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// A connected parent: its id, project, identifier and when it was seen last.
pub(super) type ParentRow = (Uuid, Uuid, Option<String>, Option<DateTime<Utc>>);
