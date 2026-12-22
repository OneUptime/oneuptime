//! `DatabaseServer:DiscoverContainerDatabases` (Node's `DiscoverContainerDatabases.ts`): every
//! five minutes the inventory the Kubernetes, Docker and Podman agents report becomes the
//! databases it runs.
//!
//! - Per connected Kubernetes cluster, the pods that could be a database (a container runs a
//!   database image, or their labels carry an operator's or a chart's key) are read with their
//!   spec projected in PostgreSQL (no `env`, no argument values), classified, folded into one
//!   entry per database workload and written by workload identity
//!   ([`DatabaseServerWrites::upsert_workload_database`]), with the workload's Service DNS names
//!   as its endpoints and its pods (and Deployments) as its members.
//! - Per connected Docker or Podman host, its running containers are classified by image and
//!   folded by Swarm or Compose service (else kept per container), their ids its members.
//!
//! A member counts only when its row was refreshed with the rest of its parent's inventory; a
//! host whose inventory stalled is left alone; a row is made only for a workload with a member
//! that has lived ten minutes, and only within its project's auto-create budget; a workload a
//! fully read parent no longer runs has its instance count set to 0. Every connected parent of
//! every project is visited round-robin from a cursor in the shared cache, under a four-minute
//! budget and the run's deadline; one parent failing never costs another its run, and the run
//! ends failed, naming how many failed, once the others were worked on.

use chrono::{DateTime, Utc};
use ou_databases::container_classifier::{
    attach_pooler_services, classify_container, classify_image, classify_kubernetes_pod,
    classify_kubernetes_pooler_pod, database_workload_name_label_values,
    group_kubernetes_database_candidates, pick_most_specific_database_system,
    ContainerWorkloadKind, ImageClassification, KubernetesDatabaseCandidate,
    KubernetesDatabaseGroup, KubernetesPoolerService, DATABASE_OPERATOR_LABEL_KEYS,
};
use ou_databases::container_command::{
    container_command_known_words, container_command_projection_sql,
};
use ou_databases::endpoint::{
    kubernetes_aliases, server_display_name, workload_identifier, KubernetesNames, Named, Workload,
};
use ou_databases::system::family_of;
use ou_databases::text::trim as js_trim;
use ou_db_ch::rollup::{compute_entity_key, key_for_container};
use ou_model_hooks::DashboardUrl;
use ou_telemetry::database_servers::DatabaseServerWrites;
use ou_telemetry::database_workloads::{WorkloadDatabase, WorkloadSettings, WorkloadSource};
use ou_workers::execution::{CronRunReport, JobDeadline};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::types::Uuid;
use sqlx::Row;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::database_discovery::{AutoCreateBudget, DatabaseDiscoverySettings};

/// The job's name.
const JOB_NAME: &str = "DatabaseServer:DiscoverContainerDatabases";

/// `RUN_BUDGET_MS`: no parent is started after this much of a run.
pub const RUN_BUDGET: Duration = Duration::from_secs(4 * 60);

/// `DISCOVERY_CACHE_NAMESPACE` and `CURSOR_KEY`, as `GlobalCache` joins them.
pub const CURSOR_CACHE_KEY: &str = "database-server-discovery-discover-container-databases-cursor";

/// `CURSOR_TTL_SECONDS`.
const CURSOR_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// `PARENT_PAGE_SIZE`.
pub const PARENT_PAGE_SIZE: i64 = 1000;

/// `MAX_PARENTS_PER_PLATFORM`.
pub const MAX_PARENTS_PER_PLATFORM: i64 = 50_000;

/// `MAX_DISTINCT_IMAGES_PER_CLUSTER`.
pub const MAX_DISTINCT_IMAGES_PER_CLUSTER: i64 = 20_000;

/// `MAX_CANDIDATE_PODS_PER_CLUSTER`.
pub const MAX_CANDIDATE_PODS_PER_CLUSTER: i64 = 5000;

/// `MAX_STATEFULSETS_PER_CLUSTER`.
pub const MAX_STATEFULSETS_PER_CLUSTER: i64 = 2000;

/// `MAX_CONTAINER_ROWS_PER_CLUSTER`.
pub const MAX_CONTAINER_ROWS_PER_CLUSTER: i64 = 10_000;

/// `CONTAINER_PAGE_SIZE`.
pub const CONTAINER_PAGE_SIZE: i64 = 1000;

/// `MAX_CONTAINERS_PER_HOST`.
pub const MAX_CONTAINERS_PER_HOST: i64 = 10_000;

/// `MAX_DATABASES_PER_PARENT`.
pub const MAX_DATABASES_PER_PARENT: usize = 200;

/// `MEMBER_FRESHNESS_WINDOW_MS`: a member counts only when its row is at most this much older
/// than its parent's newest.
pub const MEMBER_FRESHNESS_WINDOW_MS: i64 = 4 * 60 * 1000;

/// `STALE_HOST_INVENTORY_MS`: a host whose newest running container is older than this has
/// stopped reporting.
pub const STALE_HOST_INVENTORY_MS: i64 = 10 * 60 * 1000;

/// `MIN_OBSERVED_LIFETIME_MS`: a workload gets a new row only once a member has lived this long.
pub const MIN_OBSERVED_LIFETIME_MS: i64 = 10 * 60 * 1000;

/// `MAX_WORKLOAD_ROWS_PER_PARENT`.
const MAX_WORKLOAD_ROWS_PER_PARENT: i64 = 1000;

/// `STOPPED_CONTAINER_STATES`.
const STOPPED_CONTAINER_STATES: [&str; 3] = ["exited", "dead", "created"];

/// `DEFAULT_COLLECTOR_STALE_MINUTES`, `MIN_COLLECTOR_STALE_MINUTES`,
/// `COLLECTOR_HEARTBEAT_LAG_MINUTES`.
const DEFAULT_COLLECTOR_STALE_MINUTES: i64 = 15;
const MIN_COLLECTOR_STALE_MINUTES: i64 = 10;
const COLLECTOR_HEARTBEAT_LAG_MINUTES: i64 = 7;

/// `DEFAULT_AUTO_ARCHIVE_DAYS`, `MIN_AUTO_ARCHIVE_DAYS`.
const DEFAULT_AUTO_ARCHIVE_DAYS: i64 = 7;
const MIN_AUTO_ARCHIVE_DAYS: i64 = 1;

/// `DISTINCT_CONTAINER_IMAGES_SQL`.
pub const DISTINCT_CONTAINER_IMAGES_SQL: &str = r#"/* DatabaseServer:DiscoverContainerDatabases: distinct container images */
SELECT DISTINCT k."image" AS "image"
FROM "KubernetesContainer" k
WHERE k."projectId" = $1
  AND k."kubernetesClusterId" = $2
  AND k."deletedAt" IS NULL
  AND k."image" IS NOT NULL
LIMIT $3"#;

/// `POD_INVENTORY_SQL`.
pub const POD_INVENTORY_SQL: &str = r#"/* DatabaseServer:DiscoverContainerDatabases: pod inventory */
SELECT COUNT(*)::int AS "podCount", MAX(r."lastSeenAt") AS "newestSeenAt"
FROM "KubernetesResource" r
WHERE r."projectId" = $1
  AND r."kubernetesClusterId" = $2
  AND r."kind" = 'Pod'
  AND r."deletedAt" IS NULL"#;

/// `CANDIDATE_PODS_SQL`: the pods that could be a database, each container projected to its
/// name, image, declared ports, reduced command line and status - never its `env`, argument
/// values or script text. `$1` project, `$2` cluster, `$3` operator label keys, `$4` chart
/// names, `$5` database images, `$6` the run's salt, `$7` the limit, `$8` the known words.
pub fn candidate_pods_sql() -> String {
    format!(
        r#"/* DatabaseServer:DiscoverContainerDatabases: candidate database pods */
SELECT
  r."namespaceKey" AS "namespaceKey",
  r."name" AS "name",
  r."phase" AS "phase",
  r."labels" AS "labels",
  r."ownerReferences" AS "ownerReferences",
  r."lastSeenAt" AS "lastSeenAt",
  r."resourceCreationTimestamp" AS "resourceCreationTimestamp",
  r."createdAt" AS "createdAt",
  COALESCE((
    SELECT jsonb_agg(
      jsonb_build_object(
        'name', c.value -> 'name',
        'image', c.value -> 'image',
        'ports', COALESCE((
          SELECT jsonb_agg(p.value -> 'containerPort' ORDER BY p.ordinality)
          FROM jsonb_array_elements(
            CASE WHEN jsonb_typeof(c.value -> 'ports') = 'array'
              THEN c.value -> 'ports' ELSE '[]'::jsonb END
          ) WITH ORDINALITY AS p(value, ordinality)
          WHERE jsonb_typeof(p.value) = 'object'
        ), '[]'::jsonb),
        'command', {command},
        'ready', cs.value -> 'ready',
        'state', cs.value -> 'state'
      )
      ORDER BY c.ordinality
    )
    FROM jsonb_array_elements(
      CASE WHEN jsonb_typeof(r."spec" -> 'containers') = 'array'
        THEN r."spec" -> 'containers' ELSE '[]'::jsonb END
    ) WITH ORDINALITY AS c(value, ordinality)
    CROSS JOIN LATERAL (
      SELECT
        (CASE WHEN jsonb_typeof(c.value -> 'command') = 'array'
          THEN c.value -> 'command' ELSE '[]'::jsonb END)
        || (CASE WHEN jsonb_typeof(c.value -> 'args') = 'array'
          THEN c.value -> 'args' ELSE '[]'::jsonb END) AS argv
    ) AS v
    LEFT JOIN LATERAL (
      SELECT s.value
      FROM jsonb_array_elements(
        CASE WHEN jsonb_typeof(r."status" -> 'containerStatuses') = 'array'
          THEN r."status" -> 'containerStatuses' ELSE '[]'::jsonb END
      ) AS s(value)
      WHERE jsonb_typeof(s.value) = 'object'
        AND s.value ->> 'name' = c.value ->> 'name'
      LIMIT 1
    ) AS cs ON true
    WHERE jsonb_typeof(c.value) = 'object'
  ), '[]'::jsonb) AS "containers",
  (
    SELECT jsonb_build_object(
      'status', rc.value -> 'status',
      'lastTransitionTime', rc.value -> 'lastTransitionTime'
    )
    FROM jsonb_array_elements(
      CASE WHEN jsonb_typeof(r."status" -> 'conditions') = 'array'
        THEN r."status" -> 'conditions' ELSE '[]'::jsonb END
    ) AS rc(value)
    WHERE jsonb_typeof(rc.value) = 'object'
      AND rc.value ->> 'type' = 'Ready'
    LIMIT 1
  ) AS "readyCondition"
FROM "KubernetesResource" r
WHERE r."projectId" = $1
  AND r."kubernetesClusterId" = $2
  AND r."kind" = 'Pod'
  AND r."deletedAt" IS NULL
  AND (
    r."labels" ?| $3::text[]
    OR lower(btrim(r."labels" ->> 'app.kubernetes.io/name')) = ANY($4::text[])
    OR EXISTS (
      SELECT 1
      FROM "KubernetesContainer" k
      WHERE k."projectId" = r."projectId"
        AND k."kubernetesClusterId" = r."kubernetesClusterId"
        AND k."podNamespaceKey" = r."namespaceKey"
        AND k."podName" = r."name"
        AND k."deletedAt" IS NULL
        AND k."image" = ANY($5::text[])
    )
  )
ORDER BY md5(r."namespaceKey" || $6::text), r."namespaceKey", r."name"
LIMIT $7"#,
        command = container_command_projection_sql("v.argv", "$8::text[]"),
    )
}

/// Where a database runs (`DiscoveryPlatform`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoveryPlatform {
    /// A Kubernetes cluster.
    Kubernetes,
    /// A Docker host.
    Docker,
    /// A Podman host.
    Podman,
}

impl DiscoveryPlatform {
    /// `PLATFORMS`, in the order they are listed.
    const ALL: [Self; 3] = [Self::Kubernetes, Self::Docker, Self::Podman];

    /// Its word (`DiscoveryPlatform`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kubernetes => "kubernetes",
            Self::Docker => "docker",
            Self::Podman => "podman",
        }
    }

    /// `platformName`.
    fn name(self) -> &'static str {
        match self {
            Self::Kubernetes => "Kubernetes",
            Self::Docker => "Docker",
            Self::Podman => "Podman",
        }
    }

    /// `parentKindLabel`.
    fn kind_label(self) -> String {
        match self {
            Self::Kubernetes => "Kubernetes clusters".to_string(),
            other => format!("{} hosts", other.name()),
        }
    }

    /// The table its parents are kept in, and the column of their identifier.
    fn parent_table(self) -> (&'static str, &'static str) {
        match self {
            Self::Kubernetes => ("KubernetesCluster", "clusterIdentifier"),
            Self::Docker => ("DockerHost", "hostIdentifier"),
            Self::Podman => ("PodmanHost", "hostIdentifier"),
        }
    }

    /// The column of a database's row that names its parent.
    fn database_parent_column(self) -> &'static str {
        match self {
            Self::Kubernetes => "kubernetesClusterId",
            Self::Docker => "dockerHostId",
            Self::Podman => "podmanHostId",
        }
    }
}

/// A connected cluster or host (`DiscoveryParent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryParent {
    /// Where it runs.
    pub platform: DiscoveryPlatform,
    /// Its row.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// `clusterIdentifier` / `hostIdentifier`.
    pub identifier: String,
    /// Its own `lastSeenAt`, in epoch milliseconds.
    pub last_seen_at: Option<i64>,
}

/// `parentRotationKey`.
pub fn parent_rotation_key(parent: &DiscoveryParent) -> String {
    format!("{}|{}", parent.id, parent.platform.as_str())
}

/// `parentLabel`.
fn parent_label(parent: &DiscoveryParent) -> String {
    let kind = match parent.platform {
        DiscoveryPlatform::Kubernetes => "Kubernetes cluster".to_string(),
        other => format!("{} host", other.name()),
    };
    format!("{kind} {} (project {})", parent.id, parent.project_id)
}

/// JavaScript's `<` on strings: by UTF-16 code units.
fn js_compare(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// `orderParentsForRun`: by rotation key, started just after the parent the previous run
/// visited last and wrapped around; duplicates dropped.
pub fn order_parents_for_run(
    parents: Vec<DiscoveryParent>,
    cursor: Option<&str>,
) -> Vec<DiscoveryParent> {
    let mut by_key: HashMap<String, DiscoveryParent> = HashMap::new();
    for parent in parents {
        by_key.insert(parent_rotation_key(&parent), parent);
    }
    let mut sorted: Vec<(String, DiscoveryParent)> = by_key.into_iter().collect();
    sorted.sort_by(|a, b| js_compare(&a.0, &b.0));
    let Some(cursor) = cursor.filter(|cursor| !cursor.is_empty()) else {
        return sorted.into_iter().map(|(_, parent)| parent).collect();
    };
    let start = sorted
        .iter()
        .position(|(key, _)| js_compare(key, cursor) == Ordering::Greater);
    let mut ordered: Vec<DiscoveryParent> = sorted.into_iter().map(|(_, parent)| parent).collect();
    if let Some(start) = start.filter(|start| *start > 0) {
        ordered.rotate_left(start);
    }
    ordered
}

/// `dedupeParentsByIdentifier`: one parent per platform, project and identifier - the most
/// recently seen (ties: the smaller id); the others are skipped. Order is kept.
pub fn dedupe_parents_by_identifier(
    parents: Vec<DiscoveryParent>,
) -> (Vec<DiscoveryParent>, Vec<DiscoveryParent>) {
    let identity = |parent: &DiscoveryParent| {
        format!(
            "{}\u{0}{}\u{0}{}",
            parent.platform.as_str(),
            parent.project_id,
            js_trim(&parent.identifier).to_lowercase()
        )
    };
    let seen_at = |parent: &DiscoveryParent| parent.last_seen_at.unwrap_or(i64::MIN);
    let mut best: HashMap<String, usize> = HashMap::new();
    for (index, parent) in parents.iter().enumerate() {
        let key = identity(parent);
        let better = match best.get(&key).and_then(|at| parents.get(*at)) {
            None => true,
            Some(current) => {
                seen_at(parent) > seen_at(current)
                    || (seen_at(parent) == seen_at(current)
                        && js_compare(&parent.id.to_string(), &current.id.to_string())
                            == Ordering::Less)
            }
        };
        if better {
            best.insert(key, index);
        }
    }
    let mut kept = Vec::new();
    let mut skipped = Vec::new();
    for (index, parent) in parents.iter().enumerate() {
        if best.get(&identity(parent)) == Some(&index) {
            kept.push(parent.clone());
        } else {
            skipped.push(parent.clone());
        }
    }
    (kept, skipped)
}

/// A member's timestamps (`MemberTiming`), in epoch milliseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemberTiming {
    /// When its row was refreshed last.
    pub last_seen_at: Option<i64>,
    /// The pod's or container's own creation.
    pub resource_creation_timestamp: Option<i64>,
    /// When its row first appeared.
    pub created_at: Option<i64>,
}

/// `newestSeenAt`.
pub fn newest_seen_at<'a>(timings: impl IntoIterator<Item = &'a MemberTiming>) -> Option<i64> {
    timings
        .into_iter()
        .filter_map(|timing| timing.last_seen_at)
        .max()
}

/// `isFreshMember`: refreshed with the rest of its parent's inventory; a row or parent without
/// timestamps cannot be judged stale.
pub fn is_fresh_member(last_seen_at: Option<i64>, newest: Option<i64>) -> bool {
    match (last_seen_at, newest) {
        (Some(seen), Some(newest)) => seen >= newest - MEMBER_FRESHNESS_WINDOW_MS,
        _ => true,
    }
}

/// `observedLifetimeMs`.
pub fn observed_lifetime_ms(member: &MemberTiming) -> Option<i64> {
    let seen = member.last_seen_at?;
    let started = member.resource_creation_timestamp.or(member.created_at)?;
    Some(seen - started)
}

/// `hasProvenLifetime`.
pub fn has_proven_lifetime(member: &MemberTiming) -> bool {
    observed_lifetime_ms(member).is_some_and(|lifetime| lifetime >= MIN_OBSERVED_LIFETIME_MS)
}

/// `toTime` of a stored text: a date JavaScript's `new Date` reads.
fn text_time(value: Option<&Value>) -> Option<i64> {
    let text = js_trim(value?.as_str()?);
    if text.is_empty() {
        return None;
    }
    if let Ok(time) = DateTime::parse_from_rfc3339(text) {
        return Some(time.timestamp_millis());
    }
    for format in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f"] {
        if let Ok(time) = chrono::NaiveDateTime::parse_from_str(text, format) {
            return Some(time.and_utc().timestamp_millis());
        }
    }
    chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .map(|time| time.and_utc().timestamp_millis())
}

/// `readText`: a text trimmed; empty for anything else.
fn read_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| js_trim(text).to_string())
        .unwrap_or_default()
}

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
struct ContainerRunState {
    ready: Option<bool>,
    state: String,
}

/// `containerRunState`.
fn container_run_state(row: &KubernetesPodRow, container_name: &str) -> Option<ContainerRunState> {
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
fn project_containers(value: &Value) -> Vec<Value> {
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
fn project_owner_references(value: &Value) -> Vec<Value> {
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
fn is_missing_images(row: &KubernetesPodRow) -> bool {
    let containers = project_containers(&row.containers);
    containers.is_empty()
        || containers
            .iter()
            .any(|container| container.get("image").is_none())
}

/// `statefulSetOwnerNames`.
fn stateful_set_owner_names(row: &KubernetesPodRow) -> Vec<String> {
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
fn pod_key(namespace: &str, pod_name: &str) -> String {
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
fn workload_kind_rank(kind: ContainerWorkloadKind) -> u8 {
    match kind {
        ContainerWorkloadKind::Container => 0,
        ContainerWorkloadKind::ComposeService => 1,
        ContainerWorkloadKind::SwarmService => 2,
    }
}

/// `FULL_CONTAINER_ID_REGEX`: 64 hex digits.
fn is_full_container_id(id: &str) -> bool {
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
type StatefulSetRow = (Option<String>, Option<String>, Option<Value>);

/// A pod's container: the pod's namespace and name, the container's name and its image.
type ContainerImageRow = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// A connected parent: its id, project, identifier and when it was seen last.
type ParentRow = (Uuid, Uuid, Option<String>, Option<DateTime<Utc>>);

/// A workload's row: its id, workload identifier and instance count.
type WorkloadCountRow = (Uuid, Option<String>, Option<i32>);

/// What one run did (`DiscoveryStats`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiscoveryStats {
    /// Parents visited.
    pub parents: u64,
    /// Parents whose discovery failed.
    pub failed_parents: u64,
    /// Databases written.
    pub databases: u64,
    /// Of them, made this run.
    pub created: u64,
    /// New workloads their project's budget held back.
    pub over_budget: u64,
    /// New workloads waiting to prove they are long-lived.
    pub deferred: u64,
    /// Rows whose workload runs no member any more.
    pub scaled_to_zero: u64,
}

/// What one run works with.
struct Run<'a> {
    deps: &'a ExecutorDeps,
    writes: DatabaseServerWrites<'a>,
    settings: WorkloadSettings,
    auto_create_budget: i64,
    budget: AutoCreateBudget,
    stats: DiscoveryStats,
    cluster_count_memo: HashMap<Uuid, bool>,
    run_salt: String,
}

/// A workload as discovery found it, before the budget is asked.
struct Upsert<'a> {
    project_id: Uuid,
    workload_identifier: String,
    system: &'a str,
    display_name: String,
    source: WorkloadSource,
    aliases: Vec<String>,
    member_keys: Vec<String>,
    instance_count: i64,
    version: Option<&'a str>,
    kubernetes_cluster_id: Option<Uuid>,
    kubernetes_namespace: Option<&'a str>,
    workload_kind: &'a str,
    workload_name: &'a str,
    docker_host_id: Option<Uuid>,
    podman_host_id: Option<Uuid>,
}

/// The settings the workload path reads (`getCollectorSilenceCutoff`, `getAutoArchiveDays`).
pub fn workload_settings(env: &ou_config::EnvSource) -> WorkloadSettings {
    let mut warnings = Vec::new();
    let stale = env
        .parse_int(
            "DATABASE_SERVER_COLLECTOR_STALE_MINUTES",
            DEFAULT_COLLECTOR_STALE_MINUTES,
            None,
            None,
            &mut warnings,
        )
        .max(MIN_COLLECTOR_STALE_MINUTES);
    let archive_days = env
        .parse_int(
            "DATABASE_SERVER_AUTO_ARCHIVE_DAYS",
            DEFAULT_AUTO_ARCHIVE_DAYS,
            None,
            None,
            &mut warnings,
        )
        .max(MIN_AUTO_ARCHIVE_DAYS);
    for warning in warnings {
        tracing::warn!("{}: {}", warning.key, warning.message);
    }
    WorkloadSettings {
        collector_silence_minutes: stale + COLLECTOR_HEARTBEAT_LAG_MINUTES,
        auto_archive_days: archive_days,
    }
}

fn millis(time: Option<DateTime<Utc>>) -> Option<i64> {
    time.map(|time| time.timestamp_millis())
}

impl Run<'_> {
    /// `upsertWorkload`: looked up without permission to create; only a miss its evidence allows
    /// asks the budget, and only a budget that allows it creates.
    async fn upsert_workload(&mut self, upsert: &Upsert<'_>, may_create: bool) {
        let mut data = WorkloadDatabase {
            project_id: upsert.project_id,
            workload_identifier: &upsert.workload_identifier,
            db_system: upsert.system,
            display_name: &upsert.display_name,
            discovery_source: upsert.source,
            aliases: &upsert.aliases,
            member_keys_seen_now: &upsert.member_keys,
            instance_count: upsert.instance_count,
            db_version: upsert.version,
            kubernetes_cluster_id: upsert.kubernetes_cluster_id,
            kubernetes_namespace: upsert.kubernetes_namespace,
            workload_kind: upsert.workload_kind,
            workload_name: upsert.workload_name,
            docker_host_id: upsert.docker_host_id,
            podman_host_id: upsert.podman_host_id,
            allow_create: false,
            settings: self.settings,
        };
        if self
            .writes
            .upsert_workload_database(&data, Utc::now())
            .await
            .is_some()
        {
            self.stats.databases += 1;
            return;
        }
        if !may_create {
            self.stats.deferred += 1;
            return;
        }
        if !self
            .budget
            .allows_create(&self.deps.pool, upsert.project_id, self.auto_create_budget)
            .await
        {
            self.stats.over_budget += 1;
            return;
        }
        data.allow_create = true;
        if self
            .writes
            .upsert_workload_database(&data, Utc::now())
            .await
            .is_some()
        {
            self.budget.record_create(upsert.project_id);
            self.stats.databases += 1;
            self.stats.created += 1;
        }
    }

    /// `zeroUnseenWorkloads`: a fully read parent's rows whose workload it no longer runs have
    /// their instance count set to 0 - only the count: their `lastSeenAt` keeps aging.
    async fn zero_unseen_workloads(
        &mut self,
        parent: &DiscoveryParent,
        seen: &HashSet<String>,
    ) -> Result<(), sqlx::Error> {
        let sql = format!(
            r#"SELECT _id, "workloadIdentifier", "instanceCount" FROM "DatabaseServer"
               WHERE "projectId" = $1 AND "{column}" = $2 AND "workloadIdentifier" IS NOT NULL
                 AND "instanceCount" > 0 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC, _id ASC
               LIMIT $3"#,
            column = parent.platform.database_parent_column()
        );
        let rows: Vec<WorkloadCountRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(parent.project_id)
            .bind(parent.id)
            .bind(MAX_WORKLOAD_ROWS_PER_PARENT)
            .fetch_all(&self.deps.pool)
            .await?;
        for (id, identifier, count) in rows {
            let identifier = js_trim(identifier.as_deref().unwrap_or("")).to_string();
            let Some(count) = count else {
                continue;
            };
            if identifier.is_empty() || seen.contains(&identifier) {
                continue;
            }
            // A run writing the workload meanwhile wins.
            match sqlx::query(
                r#"UPDATE "DatabaseServer" SET "instanceCount" = 0, "updatedAt" = CURRENT_TIMESTAMP
                   WHERE _id = $1 AND "instanceCount" IS NOT DISTINCT FROM $2"#,
            )
            .bind(id)
            .bind(count)
            .execute(&self.deps.pool)
            .await
            {
                Ok(done) if done.rows_affected() > 0 => self.stats.scaled_to_zero += 1,
                Ok(_) => {}
                Err(error) => tracing::error!(
                    "{JOB_NAME}: resetting the instance count of database {id} ({identifier}) failed for {}: {error}",
                    parent_label(parent)
                ),
            }
        }
        Ok(())
    }

    /// `projectHasExactlyOneCluster`: aliases drop their `@cluster` only in a project of one
    /// cluster; a count that cannot be read keeps them qualified.
    async fn project_has_exactly_one_cluster(&mut self, project_id: Uuid) -> bool {
        if let Some(known) = self.cluster_count_memo.get(&project_id) {
            return *known;
        }
        let exactly_one = match sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(*) FROM "KubernetesCluster" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_one(&self.deps.pool)
        .await
        {
            Ok(count) => count == 1,
            Err(error) => {
                tracing::error!(
                    "{JOB_NAME}: counting Kubernetes clusters failed for project {project_id}; using cluster-qualified aliases only: {error}"
                );
                false
            }
        };
        self.cluster_count_memo.insert(project_id, exactly_one);
        exactly_one
    }

    /// `discoverKubernetesCluster`.
    async fn discover_kubernetes_cluster(
        &mut self,
        parent: &DiscoveryParent,
    ) -> Result<(), sqlx::Error> {
        let cluster_label = parent_label(parent);
        let Some((pods, headless, container_images, images_truncated, pods_truncated)) = self
            .load_kubernetes_cluster_inventory(parent.project_id, parent.id, &cluster_label)
            .await?
        else {
            return Ok(());
        };

        let seen = self
            .upsert_kubernetes_database_groups(
                parent,
                &cluster_label,
                &pods,
                &headless,
                &container_images,
            )
            .await;

        // A partial view cannot tell a workload that scaled to zero from one it skipped.
        if images_truncated || pods_truncated {
            return Ok(());
        }
        self.zero_unseen_workloads(parent, &seen).await
    }

    #[allow(clippy::type_complexity)]
    async fn load_kubernetes_cluster_inventory(
        &self,
        project_id: Uuid,
        cluster_id: Uuid,
        cluster_label: &str,
    ) -> Result<
        Option<(
            Vec<KubernetesPodRow>,
            HashMap<String, Map<String, Value>>,
            HashMap<String, Vec<(String, String)>>,
            bool,
            bool,
        )>,
        sqlx::Error,
    > {
        let pool = &self.deps.pool;

        // `loadPodInventoryState`: no pod inventory at all proves nothing.
        let inventory = sqlx::query(POD_INVENTORY_SQL)
            .bind(project_id)
            .bind(cluster_id)
            .fetch_optional(pool)
            .await?;
        let pod_count: i32 = inventory
            .as_ref()
            .and_then(|row| row.try_get::<Option<i32>, _>("podCount").ok().flatten())
            .unwrap_or(0);
        let newest: Option<i64> = millis(
            inventory
                .as_ref()
                .and_then(|row| row.try_get("newestSeenAt").ok().flatten()),
        );
        if pod_count == 0 {
            return Ok(None);
        }

        // `loadDatabaseImages`.
        let images: Vec<Option<String>> = sqlx::query_scalar(DISTINCT_CONTAINER_IMAGES_SQL)
            .bind(project_id)
            .bind(cluster_id)
            .bind(MAX_DISTINCT_IMAGES_PER_CLUSTER)
            .fetch_all(pool)
            .await?;
        let images_truncated =
            i64::try_from(images.len()).unwrap_or(i64::MAX) >= MAX_DISTINCT_IMAGES_PER_CLUSTER;
        if images_truncated {
            tracing::warn!(
                "{JOB_NAME}: {cluster_label} runs at least {MAX_DISTINCT_IMAGES_PER_CLUSTER} distinct container images; images beyond them were not classified this run"
            );
        }
        let database_images: Vec<String> = images
            .into_iter()
            .flatten()
            .map(|image| js_trim(&image).to_string())
            .filter(|image| {
                !image.is_empty()
                    && matches!(
                        classify_image(Some(image)),
                        ImageClassification::Database { .. }
                    )
            })
            .collect();

        // `loadCandidatePods`.
        let known_words: Vec<&str> = container_command_known_words().to_vec();
        let chart_names: Vec<String> = database_workload_name_label_values().to_vec();
        let operator_keys: Vec<&str> = DATABASE_OPERATOR_LABEL_KEYS.to_vec();
        let rows = sqlx::query(sqlx::AssertSqlSafe(candidate_pods_sql()))
            .bind(project_id)
            .bind(cluster_id)
            .bind(&operator_keys)
            .bind(&chart_names)
            .bind(&database_images)
            .bind(&self.run_salt)
            .bind(MAX_CANDIDATE_PODS_PER_CLUSTER)
            .bind(&known_words)
            .fetch_all(pool)
            .await?;
        let pods_truncated =
            i64::try_from(rows.len()).unwrap_or(i64::MAX) >= MAX_CANDIDATE_PODS_PER_CLUSTER;
        if pods_truncated {
            tracing::warn!(
                "{JOB_NAME}: {cluster_label} has at least {MAX_CANDIDATE_PODS_PER_CLUSTER} pods that could be databases; {MAX_CANDIDATE_PODS_PER_CLUSTER} were classified this run (a different share of namespaces each run)"
            );
        }
        // Pods deleted since the last snapshot are not members any more.
        let pods: Vec<KubernetesPodRow> = rows
            .iter()
            .map(|row| KubernetesPodRow {
                namespace_key: row
                    .try_get::<Option<String>, _>("namespaceKey")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                name: row
                    .try_get::<Option<String>, _>("name")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                phase: row.try_get("phase").ok().flatten(),
                labels: row
                    .try_get::<Option<Value>, _>("labels")
                    .ok()
                    .flatten()
                    .unwrap_or(Value::Null),
                owner_references: row
                    .try_get::<Option<Value>, _>("ownerReferences")
                    .ok()
                    .flatten()
                    .unwrap_or(Value::Null),
                containers: row
                    .try_get::<Option<Value>, _>("containers")
                    .ok()
                    .flatten()
                    .unwrap_or(Value::Null),
                ready_condition: row
                    .try_get::<Option<Value>, _>("readyCondition")
                    .ok()
                    .flatten()
                    .unwrap_or(Value::Null),
                timing: MemberTiming {
                    last_seen_at: millis(row.try_get("lastSeenAt").ok().flatten()),
                    resource_creation_timestamp: millis(
                        row.try_get("resourceCreationTimestamp").ok().flatten(),
                    ),
                    created_at: millis(row.try_get("createdAt").ok().flatten()),
                },
            })
            .filter(|pod| {
                !js_trim(&pod.name).is_empty() && is_fresh_member(pod.timing.last_seen_at, newest)
            })
            .collect();

        // `loadHeadlessServiceNames`: a StatefulSet's name -> its `spec.serviceName`, by namespace.
        let mut stateful_set_names: Vec<String> = Vec::new();
        for name in pods.iter().flat_map(stateful_set_owner_names) {
            if !stateful_set_names.contains(&name) {
                stateful_set_names.push(name);
            }
        }
        let mut headless: HashMap<String, Map<String, Value>> = HashMap::new();
        if !stateful_set_names.is_empty() {
            let stateful_sets: Vec<StatefulSetRow> = sqlx::query_as(
                r#"SELECT name, "namespaceKey", spec FROM "KubernetesResource"
                       WHERE "projectId" = $1 AND "kubernetesClusterId" = $2
                         AND kind = 'StatefulSet' AND name = ANY($3::text[])
                         AND "deletedAt" IS NULL
                       ORDER BY "createdAt" DESC, _id ASC
                       LIMIT $4"#,
            )
            .bind(project_id)
            .bind(cluster_id)
            .bind(&stateful_set_names)
            .bind(MAX_STATEFULSETS_PER_CLUSTER)
            .fetch_all(pool)
            .await?;
            if i64::try_from(stateful_sets.len()).unwrap_or(i64::MAX)
                >= MAX_STATEFULSETS_PER_CLUSTER
            {
                tracing::warn!(
                    "{JOB_NAME}: {cluster_label} has at least {MAX_STATEFULSETS_PER_CLUSTER} StatefulSets owning database pods; headless Service names beyond them were not read this run"
                );
            }
            for (name, namespace, spec) in stateful_sets {
                let name = js_trim(name.as_deref().unwrap_or("")).to_string();
                let service = spec
                    .as_ref()
                    .filter(|spec| spec.is_object())
                    .map(|spec| read_text(spec.get("serviceName")))
                    .unwrap_or_default();
                if name.is_empty() || service.is_empty() {
                    continue;
                }
                let namespace = js_trim(namespace.as_deref().unwrap_or("")).to_string();
                headless
                    .entry(namespace)
                    .or_default()
                    .insert(name, Value::String(service));
            }
        }

        // `loadContainerImages`: the images of the pods whose spec lacks them.
        let mut pods_missing_images: Vec<String> = Vec::new();
        for pod in pods.iter().filter(|pod| is_missing_images(pod)) {
            let name = js_trim(&pod.name).to_string();
            if !pods_missing_images.contains(&name) {
                pods_missing_images.push(name);
            }
        }
        let mut container_images: HashMap<String, Vec<(String, String)>> = HashMap::new();
        if !pods_missing_images.is_empty() {
            let rows: Vec<ContainerImageRow> = sqlx::query_as(
                r#"SELECT "podNamespaceKey", "podName", name, image FROM "KubernetesContainer"
                       WHERE "projectId" = $1 AND "kubernetesClusterId" = $2
                         AND "podName" = ANY($3::text[]) AND "deletedAt" IS NULL
                       ORDER BY "createdAt" DESC, _id ASC
                       LIMIT $4"#,
            )
            .bind(project_id)
            .bind(cluster_id)
            .bind(&pods_missing_images)
            .bind(MAX_CONTAINER_ROWS_PER_CLUSTER)
            .fetch_all(pool)
            .await?;
            if i64::try_from(rows.len()).unwrap_or(i64::MAX) >= MAX_CONTAINER_ROWS_PER_CLUSTER {
                tracing::warn!(
                    "{JOB_NAME}: {cluster_label} has at least {MAX_CONTAINER_ROWS_PER_CLUSTER} container rows for pods without images in their spec; the rest were not read this run"
                );
            }
            for (namespace, pod_name, name, image) in rows {
                let text =
                    |value: &Option<String>| js_trim(value.as_deref().unwrap_or("")).to_string();
                let (pod_name, name, image) = (text(&pod_name), text(&name), text(&image));
                if pod_name.is_empty() || name.is_empty() || image.is_empty() {
                    continue;
                }
                container_images
                    .entry(pod_key(&text(&namespace), &pod_name))
                    .or_default()
                    .push((name, image));
            }
        }

        Ok(Some((
            pods,
            headless,
            container_images,
            images_truncated,
            pods_truncated,
        )))
    }

    async fn upsert_kubernetes_database_groups(
        &mut self,
        parent: &DiscoveryParent,
        cluster_label: &str,
        pods: &[KubernetesPodRow],
        headless: &HashMap<String, Map<String, Value>>,
        container_images: &HashMap<String, Vec<(String, String)>>,
    ) -> HashSet<String> {
        let (project_id, cluster_id) = (parent.project_id, parent.id);
        let cluster_identifier = parent.identifier.as_str();
        let mut pods_by_key: HashMap<String, &KubernetesPodRow> = HashMap::new();
        for pod in pods {
            pods_by_key.insert(
                pod_key(js_trim(&pod.namespace_key), js_trim(&pod.name)),
                pod,
            );
        }

        let mut candidates: Vec<KubernetesDatabaseCandidate> = Vec::new();
        let mut poolers: Vec<KubernetesPoolerService> = Vec::new();
        let mut database_container_by_pod: HashMap<String, String> = HashMap::new();
        let no_images: Vec<(String, String)> = Vec::new();
        let no_names = Map::new();
        for pod in pods {
            let namespace = js_trim(&pod.namespace_key);
            let images = container_images
                .get(&pod_key(namespace, js_trim(&pod.name)))
                .unwrap_or(&no_images);
            let Some(pod_like) = to_kubernetes_pod_like(pod, images) else {
                continue;
            };
            let names = headless.get(namespace).unwrap_or(&no_names);
            if let Some(candidate) = classify_kubernetes_pod(&pod_like, Some(names)) {
                database_container_by_pod.insert(
                    pod_key(&candidate.namespace, &candidate.pod_name),
                    candidate.container_name.clone(),
                );
                candidates.push(candidate);
                continue;
            }
            if let Some(pooler) = classify_kubernetes_pooler_pod(&pod_like) {
                poolers.push(pooler);
            }
        }

        let all_groups: Vec<KubernetesDatabaseGroup> =
            attach_pooler_services(group_kubernetes_database_candidates(&candidates), &poolers);
        let identifier_of = |group: &KubernetesDatabaseGroup| {
            workload_identifier(
                &group.system,
                &Workload {
                    platform: "kubernetes",
                    parent_name: cluster_identifier,
                    namespace: Some(&group.namespace),
                    workload_kind: Some(&group.workload_kind),
                    workload_name: &group.workload_name,
                },
            )
        };
        let seen: HashSet<String> = all_groups.iter().map(identifier_of).collect();
        let groups = cap_groups(all_groups, identifier_of, cluster_label, &self.run_salt);
        let include_unqualified = if groups.is_empty() {
            false
        } else {
            self.project_has_exactly_one_cluster(project_id).await
        };
        let project_text = project_id.to_string();
        for group in &groups {
            let members: Vec<&KubernetesPodRow> = group
                .pod_names
                .iter()
                .filter_map(|pod_name| {
                    pods_by_key
                        .get(&pod_key(&group.namespace, pod_name))
                        .copied()
                })
                .collect();
            let database_container_of = |member: &KubernetesPodRow| {
                database_container_by_pod
                    .get(&pod_key(&group.namespace, js_trim(&member.name)))
                    .cloned()
                    .unwrap_or_default()
            };
            let running: Vec<&KubernetesPodRow> = members
                .iter()
                .copied()
                .filter(|member| {
                    is_running_kubernetes_member(member, &database_container_of(member))
                })
                .collect();
            let mut member_keys: Vec<String> = group
                .pod_names
                .iter()
                .map(|pod_name| {
                    key_for_kubernetes_pod(
                        &project_text,
                        cluster_identifier,
                        &group.namespace,
                        pod_name,
                    )
                })
                .collect();
            // Deployment-scoped telemetry, whatever identity the database got.
            for (kind, name) in &group.owner_workloads {
                if kind == "Deployment" {
                    member_keys.push(key_for_kubernetes_deployment(
                        &project_text,
                        cluster_identifier,
                        &group.namespace,
                        name,
                    ));
                }
            }
            let may_create = running.iter().any(|member| {
                has_proven_lifetime(&kubernetes_member_timing(
                    member,
                    &database_container_of(member),
                ))
            });
            let upsert = Upsert {
                project_id,
                workload_identifier: identifier_of(group),
                system: &group.system,
                display_name: server_display_name(
                    &group.system,
                    Named::Workload {
                        name: &group.workload_name,
                        namespace: Some(&group.namespace),
                    },
                ),
                source: WorkloadSource::Kubernetes,
                aliases: kubernetes_aliases(
                    &group.system,
                    &KubernetesNames {
                        namespace: group.namespace.clone(),
                        cluster_name: cluster_identifier.to_string(),
                        service_names: group.service_names.clone(),
                        pod_service_names: group.pod_service_names.clone(),
                        ports: group.ports.clone(),
                        include_unqualified,
                    },
                ),
                member_keys,
                instance_count: i64::try_from(running.len()).unwrap_or(i64::MAX),
                version: group
                    .version
                    .as_deref()
                    .filter(|version| !version.is_empty()),
                kubernetes_cluster_id: Some(cluster_id),
                kubernetes_namespace: Some(group.namespace.as_str())
                    .filter(|namespace| !namespace.is_empty()),
                workload_kind: &group.workload_kind,
                workload_name: &group.workload_name,
                docker_host_id: None,
                podman_host_id: None,
            };
            self.upsert_workload(&upsert, may_create).await;
        }
        seen
    }

    /// `loadContainerRows`: a host's containers that are not stopped, paged by name; whether the
    /// cap cut them short comes with them.
    async fn load_container_rows(
        &self,
        parent: &DiscoveryParent,
    ) -> Result<(Vec<ContainerRow>, bool), sqlx::Error> {
        let (table, column) = match parent.platform {
            DiscoveryPlatform::Podman => ("PodmanResource", "podmanHostId"),
            _ => ("DockerResource", "dockerHostId"),
        };
        let sql = format!(
            r#"SELECT name, "containerId", "imageName", state, labels, "lastSeenAt",
                      "resourceCreationTimestamp", "createdAt"
               FROM "{table}"
               WHERE "projectId" = $1 AND "{column}" = $2 AND kind = 'Container'
                 AND (state NOT IN ('exited', 'dead', 'created')) AND "deletedAt" IS NULL
               ORDER BY name ASC, _id ASC
               OFFSET $3 LIMIT $4"#
        );
        let mut rows: Vec<ContainerRow> = Vec::new();
        let mut skip: i64 = 0;
        loop {
            let page = sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                .bind(parent.project_id)
                .bind(parent.id)
                .bind(skip)
                .bind(CONTAINER_PAGE_SIZE)
                .fetch_all(&self.deps.pool)
                .await?;
            let count = i64::try_from(page.len()).unwrap_or(i64::MAX);
            for row in page {
                rows.push(ContainerRow {
                    name: row
                        .try_get::<Option<String>, _>("name")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    container_id: row.try_get("containerId").ok().flatten(),
                    image_name: row.try_get("imageName").ok().flatten(),
                    state: row.try_get("state").ok().flatten(),
                    labels: row
                        .try_get::<Option<Value>, _>("labels")
                        .ok()
                        .flatten()
                        .unwrap_or(Value::Null),
                    timing: MemberTiming {
                        last_seen_at: millis(row.try_get("lastSeenAt").ok().flatten()),
                        resource_creation_timestamp: millis(
                            row.try_get("resourceCreationTimestamp").ok().flatten(),
                        ),
                        created_at: millis(row.try_get("createdAt").ok().flatten()),
                    },
                });
            }
            if count < CONTAINER_PAGE_SIZE {
                return Ok((rows, false));
            }
            if skip + CONTAINER_PAGE_SIZE >= MAX_CONTAINERS_PER_HOST {
                tracing::warn!(
                    "{JOB_NAME}: {} has at least {MAX_CONTAINERS_PER_HOST} containers that are not stopped; only the first {MAX_CONTAINERS_PER_HOST} were classified this run",
                    parent_label(parent)
                );
                return Ok((rows, true));
            }
            skip += CONTAINER_PAGE_SIZE;
        }
    }

    /// `discoverContainerHost`.
    async fn discover_container_host(
        &mut self,
        parent: &DiscoveryParent,
    ) -> Result<(), sqlx::Error> {
        let platform = parent.platform;
        let host_label = parent_label(parent);
        let (rows, truncated) = self.load_container_rows(parent).await?;
        // Nothing inventoried at all proves nothing about the databases.
        if rows.is_empty() {
            return Ok(());
        }
        // Nor does an inventory the host stopped refreshing, judged against now.
        let now = Utc::now().timestamp_millis();
        if let Some(newest) = newest_seen_at(rows.iter().map(|row| &row.timing)) {
            if now - newest > STALE_HOST_INVENTORY_MS {
                tracing::debug!(
                    "{JOB_NAME}: {host_label} has not refreshed its container inventory for {} min; its databases are left as they are this run",
                    (now - newest + 30_000) / 60_000
                );
                return Ok(());
            }
        }
        let host_identifier = parent.identifier.as_str();
        let identifier_of = |group: &ContainerDatabaseGroup| {
            workload_identifier(
                &group.system,
                &Workload {
                    platform: platform.as_str(),
                    parent_name: host_identifier,
                    namespace: None,
                    workload_kind: None,
                    workload_name: &group.workload_name,
                },
            )
        };
        let all_groups = group_container_databases(&rows);
        let seen: HashSet<String> = all_groups.iter().map(identifier_of).collect();
        let groups = cap_groups(all_groups, identifier_of, &host_label, &self.run_salt);
        let project_text = parent.project_id.to_string();
        for group in &groups {
            let upsert = Upsert {
                project_id: parent.project_id,
                workload_identifier: identifier_of(group),
                system: &group.system,
                display_name: server_display_name(
                    &group.system,
                    Named::Workload {
                        name: &group.workload_name,
                        namespace: None,
                    },
                ),
                source: if platform == DiscoveryPlatform::Podman {
                    WorkloadSource::Podman
                } else {
                    WorkloadSource::Docker
                },
                aliases: Vec::new(),
                member_keys: group
                    .container_ids
                    .iter()
                    .map(|id| key_for_container(&project_text, id))
                    .collect(),
                instance_count: group.instance_count,
                version: group
                    .version
                    .as_deref()
                    .filter(|version| !version.is_empty()),
                kubernetes_cluster_id: None,
                kubernetes_namespace: None,
                workload_kind: group.workload_kind.as_str(),
                workload_name: &group.workload_name,
                docker_host_id: (platform != DiscoveryPlatform::Podman).then_some(parent.id),
                podman_host_id: (platform == DiscoveryPlatform::Podman).then_some(parent.id),
            };
            self.upsert_workload(&upsert, group.may_create).await;
        }
        if truncated {
            return Ok(());
        }
        self.zero_unseen_workloads(parent, &seen).await
    }
}

/// `listConnectedParents`: every connected parent of one platform, across all projects, paged by
/// id; one without an identifier has nothing to key its databases by.
async fn list_connected_parents(
    deps: &ExecutorDeps,
    platform: DiscoveryPlatform,
) -> Result<Vec<DiscoveryParent>, sqlx::Error> {
    let (table, identifier_column) = platform.parent_table();
    let sql = format!(
        r#"SELECT _id, "projectId", "{identifier_column}" AS identifier, "lastSeenAt"
           FROM "{table}"
           WHERE "otelCollectorStatus" = 'connected' AND "deletedAt" IS NULL
           ORDER BY _id ASC
           OFFSET $1 LIMIT $2"#
    );
    let mut parents = Vec::new();
    let mut skip: i64 = 0;
    loop {
        let page: Vec<ParentRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql.clone()))
            .bind(skip)
            .bind(PARENT_PAGE_SIZE)
            .fetch_all(&deps.pool)
            .await?;
        let count = i64::try_from(page.len()).unwrap_or(i64::MAX);
        for (id, project_id, identifier, last_seen_at) in page {
            let identifier = js_trim(identifier.as_deref().unwrap_or("")).to_string();
            if identifier.is_empty() {
                continue;
            }
            parents.push(DiscoveryParent {
                platform,
                id,
                project_id,
                identifier,
                last_seen_at: millis(last_seen_at),
            });
        }
        if count < PARENT_PAGE_SIZE {
            break;
        }
        if skip + PARENT_PAGE_SIZE >= MAX_PARENTS_PER_PLATFORM {
            tracing::warn!(
                "{JOB_NAME}: at least {MAX_PARENTS_PER_PLATFORM} connected {}; the ones beyond them were not listed this run",
                platform.kind_label()
            );
            break;
        }
        skip += PARENT_PAGE_SIZE;
    }
    Ok(parents)
}

/// `discoverDatabases`: one run - every platform listed, the parents deduplicated and ordered
/// from the cursor, each visited until the budget is spent or the deadline passes. How many
/// parents were visited.
pub async fn discover_container_databases(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    report: &CronRunReport,
) -> u64 {
    let started = Instant::now();
    // Rotates which namespaces and workloads a cap leaves out, run to run.
    let run_salt = Utc::now().timestamp_millis().to_string();
    let dashboard = DashboardUrl::from_env(&deps.env);
    let mut run = Run {
        deps,
        writes: DatabaseServerWrites {
            pool: &deps.pool,
            service: &deps.service,
            dashboard: &dashboard,
        },
        settings: workload_settings(&deps.env),
        auto_create_budget: DatabaseDiscoverySettings::of(&deps.env).auto_create_budget,
        budget: AutoCreateBudget::default(),
        stats: DiscoveryStats::default(),
        cluster_count_memo: HashMap::new(),
        run_salt,
    };

    // Each platform listed on its own: a Kubernetes outage never stops Docker.
    let mut listed = Vec::new();
    for platform in DiscoveryPlatform::ALL {
        match list_connected_parents(deps, platform).await {
            Ok(parents) => listed.extend(parents),
            Err(error) => {
                tracing::error!(
                    "{JOB_NAME}: listing connected {} failed: {error}",
                    platform.kind_label()
                );
                report.failed(error.to_string());
            }
        }
    }
    let (parents, skipped) = dedupe_parents_by_identifier(listed);
    if !skipped.is_empty() {
        tracing::warn!(
            "{JOB_NAME}: {} connected cluster(s) / host(s) share an identifier with a more recently seen one and were not discovered (a duplicate registration): {}",
            skipped.len(),
            skipped
                .iter()
                .take(10)
                .map(parent_label)
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if parents.is_empty() {
        return 0;
    }

    let cursor = match deps.cache.get(CURSOR_CACHE_KEY).await {
        Ok(cursor) => cursor,
        Err(error) => {
            tracing::error!(
                "{JOB_NAME}: reading the rotation cursor failed; starting from the first connected cluster / host: {error}"
            );
            None
        }
    };
    let ordered = order_parents_for_run(parents, cursor.as_deref());
    let mut visited: usize = 0;
    let mut cursor_writable = true;
    let mut stopped_at_deadline = false;
    let mut first_error: Option<String> = None;
    for parent in &ordered {
        // No parent is started once the run's deadline passed, not even the first.
        if deadline.has_passed() {
            stopped_at_deadline = true;
            break;
        }
        if visited > 0 && started.elapsed() >= RUN_BUDGET {
            break;
        }
        // The cursor moves before the work: a parent that kills the worker is passed over next run.
        match deps
            .cache
            .set(CURSOR_CACHE_KEY, parent_rotation_key(parent), CURSOR_TTL)
            .await
        {
            Ok(()) => cursor_writable = true,
            Err(error) => {
                if cursor_writable {
                    tracing::error!(
                        "{JOB_NAME}: saving the rotation cursor failed; the next run may revisit these clusters / hosts first: {error}"
                    );
                }
                cursor_writable = false;
            }
        }
        visited += 1;
        run.stats.parents += 1;
        let done = match parent.platform {
            DiscoveryPlatform::Kubernetes => run.discover_kubernetes_cluster(parent).await,
            _ => run.discover_container_host(parent).await,
        };
        if let Err(error) = done {
            if run.stats.failed_parents == 0 {
                first_error = Some(error.to_string());
            }
            run.stats.failed_parents += 1;
            tracing::error!(
                "{JOB_NAME}: discovery failed for {}: {error}",
                parent_label(parent)
            );
        }
    }
    if visited < ordered.len() {
        if stopped_at_deadline {
            tracing::warn!(
                "{JOB_NAME}: visited {visited} of {} connected clusters / hosts before the run's deadline passed (its time limit, or its lease lost); the next run continues with the rest",
                ordered.len()
            );
        } else {
            tracing::warn!(
                "{JOB_NAME}: visited {visited} of {} connected clusters / hosts within the {} s run budget; the next run continues with the rest",
                ordered.len(),
                RUN_BUDGET.as_secs()
            );
        }
    }
    let stats = run.stats;
    if stats.over_budget > 0 {
        tracing::warn!(
            "{JOB_NAME}: {} new database workload(s) were not created because their project reached its auto-create budget (DATABASE_SERVER_AUTO_CREATE_BUDGET)",
            stats.over_budget
        );
    }
    if stats.databases > 0
        || stats.failed_parents > 0
        || stats.deferred > 0
        || stats.scaled_to_zero > 0
    {
        tracing::debug!(
            "{JOB_NAME}: upserted {} database workload(s) ({} new, {} waiting to prove they are long-lived, {} scaled to zero) across {} connected cluster(s) / host(s); {} failed",
            stats.databases,
            stats.created,
            stats.deferred,
            stats.scaled_to_zero,
            stats.parents,
            stats.failed_parents
        );
    }
    report.partial(
        "connected clusters and hosts",
        stats.failed_parents,
        stats.parents - stats.failed_parents,
        first_error,
    );
    stats.parents
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use chrono::Duration as ChronoDuration;
    use ou_cache::{CacheBackend, CacheError};
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_workers::execution::{DeadlineReason, JobDeadline};
    use std::sync::Arc;

    fn parent(
        platform: DiscoveryPlatform,
        id: u128,
        identifier: &str,
        seen: Option<i64>,
    ) -> DiscoveryParent {
        DiscoveryParent {
            platform,
            id: Uuid::from_u128(id),
            project_id: Uuid::from_u128(7),
            identifier: identifier.to_string(),
            last_seen_at: seen,
        }
    }

    #[test]
    fn parents_are_visited_from_the_cursor_and_wrap_around() {
        let parents = vec![
            parent(DiscoveryPlatform::Docker, 3, "c", None),
            parent(DiscoveryPlatform::Kubernetes, 1, "a", None),
            parent(DiscoveryPlatform::Podman, 2, "b", None),
        ];
        let ids = |ordered: Vec<DiscoveryParent>| -> Vec<u128> {
            ordered.iter().map(|parent| parent.id.as_u128()).collect()
        };
        assert_eq!(
            ids(order_parents_for_run(parents.clone(), None)),
            vec![1, 2, 3]
        );
        // The previous run stopped at 2: this one starts just after it.
        let cursor = parent_rotation_key(&parents[2]);
        assert_eq!(
            ids(order_parents_for_run(parents.clone(), Some(&cursor))),
            vec![3, 1, 2]
        );
        let last = parent_rotation_key(&parents[0]);
        assert_eq!(
            ids(order_parents_for_run(parents, Some(&last))),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn of_two_parents_with_one_identifier_the_one_seen_last_is_kept() {
        let (kept, skipped) = dedupe_parents_by_identifier(vec![
            parent(DiscoveryPlatform::Docker, 1, "Host-A", Some(10)),
            parent(DiscoveryPlatform::Docker, 2, " host-a ", Some(20)),
            parent(DiscoveryPlatform::Podman, 3, "host-a", None),
        ]);
        let ids =
            |list: &[DiscoveryParent]| list.iter().map(|p| p.id.as_u128()).collect::<Vec<_>>();
        assert_eq!(ids(&kept), vec![2, 3]);
        assert_eq!(ids(&skipped), vec![1]);
    }

    #[test]
    fn fnv_1a_is_javascripts() {
        // `hashText("")` and `hashText("a")` as Node computes them.
        assert_eq!(hash_text(""), 0x811c_9dc5);
        assert_eq!(hash_text("a"), 0xe40c_292c);
    }

    #[test]
    fn a_crash_looping_pod_proves_no_lifetime() {
        let row = KubernetesPodRow {
            name: "pg-0".to_string(),
            phase: Some("Running".to_string()),
            containers: json!([{ "name": "postgres", "ready": false, "state": "waiting" }]),
            ready_condition: json!({ "status": "False", "lastTransitionTime": "2026-12-19T10:00:00Z" }),
            timing: MemberTiming {
                last_seen_at: Some(3_600_000),
                resource_creation_timestamp: Some(0),
                created_at: None,
            },
            ..KubernetesPodRow::default()
        };
        assert!(!is_running_kubernetes_member(&row, "postgres"));
        assert!(!has_proven_lifetime(&kubernetes_member_timing(
            &row, "postgres"
        )));
        let serving = KubernetesPodRow {
            containers: json!([{ "name": "postgres", "ready": true, "state": "running" }]),
            ready_condition: json!({ "status": "True", "lastTransitionTime": "1970-01-01T00:55:00Z" }),
            ..row
        };
        assert!(is_running_kubernetes_member(&serving, "postgres"));
        // Ready only five minutes before it was last seen.
        assert!(!has_proven_lifetime(&kubernetes_member_timing(
            &serving, "postgres"
        )));
    }

    #[test]
    fn container_database_helpers_cover_platform_timings_projection_capping_and_grouping() {
        // DiscoveryPlatform labels & column names.
        for plat in [
            DiscoveryPlatform::Kubernetes,
            DiscoveryPlatform::Docker,
            DiscoveryPlatform::Podman,
        ] {
            assert!(!plat.kind_label().is_empty());
            assert!(!plat.parent_table().0.is_empty());
            assert!(!plat.database_parent_column().is_empty());
            let p = DiscoveryParent {
                platform: plat,
                id: Uuid::from_u128(1),
                project_id: Uuid::from_u128(2),
                identifier: "id-1".to_string(),
                last_seen_at: Some(100),
            };
            assert!(!parent_label(&p).is_empty());
        }

        // dedupe_parents_by_identifier tie-breaks equal last_seen_at by smaller UUID.
        let pid = Uuid::from_u128(1);
        let p_hi = DiscoveryParent {
            platform: DiscoveryPlatform::Docker,
            id: Uuid::from_u128(9),
            project_id: pid,
            identifier: "host-x".to_string(),
            last_seen_at: Some(50),
        };
        let p_lo = DiscoveryParent {
            platform: DiscoveryPlatform::Docker,
            id: Uuid::from_u128(2),
            project_id: pid,
            identifier: "host-x".to_string(),
            last_seen_at: Some(50),
        };
        let (kept, skipped) = dedupe_parents_by_identifier(vec![p_hi, p_lo]);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, Uuid::from_u128(2));
        assert_eq!(skipped.len(), 1);

        // is_fresh_member with None timestamps and text_time date formats.
        assert!(is_fresh_member(None, Some(100)));
        assert!(is_fresh_member(Some(100), None));
        assert!(text_time(Some(&json!(""))).is_none());
        assert!(text_time(Some(&json!("2026-06-01T10:00:00"))).is_some());
        assert!(text_time(Some(&json!("2026-06-01 10:00:00"))).is_some());
        assert!(text_time(Some(&json!("2026-06-01"))).is_some());

        // Kubernetes pod projection, missing images, owner references, and run states.
        let pod_non_running = KubernetesPodRow {
            name: "pg-0".to_string(),
            phase: Some("Succeeded".to_string()),
            ..KubernetesPodRow::default()
        };
        assert!(!is_running_kubernetes_member(&pod_non_running, "pg"));
        assert!(!is_running_kubernetes_member(
            &KubernetesPodRow {
                name: "pg-1".to_string(),
                phase: Some("Running".to_string()),
                containers: json!([{ "name": "pg", "ready": false, "state": "other" }]),
                ..KubernetesPodRow::default()
            },
            "pg"
        ));
        assert!(is_running_kubernetes_member(
            &KubernetesPodRow {
                name: "pg-2".to_string(),
                phase: Some("Running".to_string()),
                containers: json!([{ "name": "pg" }]),
                ..KubernetesPodRow::default()
            },
            ""
        ));

        // Ready=True uses max(created, lastTransitionTime); Ready=False with running ready container keeps created.
        let ready_later = KubernetesPodRow {
            name: "pg-3".to_string(),
            containers: json!([{ "name": "pg", "ready": true, "state": "running" }]),
            ready_condition: json!({ "status": "True", "lastTransitionTime": "2026-06-01T00:00:00Z" }),
            timing: MemberTiming {
                last_seen_at: Some(2_000_000_000_000),
                resource_creation_timestamp: Some(1_000),
                created_at: None,
            },
            ..KubernetesPodRow::default()
        };
        assert!(kubernetes_member_timing(&ready_later, "pg")
            .resource_creation_timestamp
            .is_some_and(|t| t > 1_000));

        // Empty name -> None; container ports (numeric, string, object, bad) + non-string command + image fill.
        assert!(to_kubernetes_pod_like(&KubernetesPodRow::default(), &[]).is_none());
        let empty_spec_pod = KubernetesPodRow {
            namespace_key: "prod".to_string(),
            name: "pg-0".to_string(),
            containers: json!("not-an-array"),
            owner_references: json!([{ "kind": "StatefulSet", "name": "pg" }]),
            ..KubernetesPodRow::default()
        };
        assert!(is_missing_images(&empty_spec_pod));
        assert_eq!(stateful_set_owner_names(&empty_spec_pod), vec!["pg"]);
        let pod_like = to_kubernetes_pod_like(
            &empty_spec_pod,
            &[("pg".to_string(), "postgres:16".to_string())],
        );
        assert!(pod_like.is_some());

        let partial_pod = KubernetesPodRow {
            namespace_key: "prod".to_string(),
            name: "pg-1".to_string(),
            containers: json!([
                "not-an-object",
                {
                    "name": "pg",
                    "ports": [5432, "5433", { "containerPort": 5434 }, "bad", 1.5],
                    "command": ["postgres", 123]
                }
            ]),
            owner_references: json!("invalid"),
            ..KubernetesPodRow::default()
        };
        assert!(is_missing_images(&partial_pod));
        let filled = to_kubernetes_pod_like(
            &partial_pod,
            &[("pg".to_string(), "postgres:16".to_string())],
        );
        assert!(filled.is_some());

        // cap_groups past MAX_DATABASES_PER_PARENT keeps exact cap deterministically.
        let many: Vec<usize> = (0..(MAX_DATABASES_PER_PARENT + 5)).collect();
        let capped = cap_groups(many, |n| format!("db-{n}"), "host-1", "salt-1");
        assert_eq!(capped.len(), MAX_DATABASES_PER_PARENT);

        // group_container_databases: dedup duplicate container names, Swarm outranks Compose,
        // valid 64-hex containerId recorded, running member with proven lifetime sets may_create.
        let full_id = "a".repeat(64);
        let rows = vec![
            ContainerRow {
                name: "pg-a".to_string(),
                container_id: Some(full_id.clone()),
                image_name: Some("postgres:16.2".to_string()),
                state: Some("running".to_string()),
                labels: json!({ "com.docker.compose.project": "orders", "com.docker.compose.service": "db" }),
                timing: MemberTiming {
                    last_seen_at: Some(10_000_000),
                    resource_creation_timestamp: Some(0),
                    created_at: None,
                },
            },
            ContainerRow {
                name: "pg-a".to_string(),
                container_id: Some(full_id.clone()),
                image_name: Some("postgres:16.2".to_string()),
                state: Some("running".to_string()),
                labels: json!({ "com.docker.compose.project": "orders", "com.docker.compose.service": "db" }),
                timing: MemberTiming {
                    last_seen_at: Some(10_000_000),
                    resource_creation_timestamp: Some(0),
                    created_at: None,
                },
            },
            ContainerRow {
                name: "pg-b".to_string(),
                container_id: Some("short".to_string()),
                image_name: Some("postgres:16.2".to_string()),
                state: Some("running".to_string()),
                labels: json!({ "com.docker.swarm.service.name": "orders-db" }),
                timing: MemberTiming {
                    last_seen_at: Some(10_000_000),
                    resource_creation_timestamp: Some(9_999_000),
                    created_at: None,
                },
            },
            ContainerRow {
                name: "redis-1".to_string(),
                container_id: None,
                image_name: Some("redis:7".to_string()),
                state: Some("running".to_string()),
                labels: json!({}),
                timing: MemberTiming {
                    last_seen_at: Some(10_000_000),
                    resource_creation_timestamp: Some(0),
                    created_at: None,
                },
            },
        ];
        let grouped = group_container_databases(&rows);
        assert_eq!(grouped.len(), 2);
        let pg_grp = grouped.iter().find(|g| g.workload_name == "orders-db");
        assert_eq!(
            pg_grp.map(|g| g.workload_kind),
            Some(ContainerWorkloadKind::SwarmService)
        );
        assert_eq!(pg_grp.map(|g| g.container_ids.len()), Some(1));
        assert_eq!(pg_grp.map(|g| g.may_create), Some(true));

        // Keys & workload_settings env parsing with warnings/clamping.
        assert!(!key_for_kubernetes_pod("p1", "c1", "ns1", "pod-1").is_empty());
        assert!(!key_for_kubernetes_deployment("p1", "c1", "ns1", "dep-1").is_empty());
        let env = ou_config::EnvSource::from_pairs([
            ("DATABASE_SERVER_COLLECTOR_STALE_MINUTES", "not-an-int"),
            ("DATABASE_SERVER_AUTO_ARCHIVE_DAYS", "0"),
        ]);
        let ws = workload_settings(&env);
        assert!(ws.collector_silence_minutes >= MIN_COLLECTOR_STALE_MINUTES);
        assert!(ws.auto_archive_days >= MIN_AUTO_ARCHIVE_DAYS);
    }

    #[derive(Debug)]
    struct FailingCursorCache;

    #[async_trait]
    impl CacheBackend for FailingCursorCache {
        async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
            Err(CacheError::Backend("cursor read failed".to_string()))
        }

        async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
            Err(CacheError::Backend("cursor write failed".to_string()))
        }

        async fn delete(&self, _key: &str) -> Result<(), CacheError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn container_database_discovery_edge_paths_cover_stale_empty_dupes_budget_and_cursor_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));

        // 1. Empty DB -> 0 parents visited.
        let empty_deps = ExecutorDeps::new(
            pool.clone(),
            Arc::clone(&service),
            Arc::new(ou_cache::LocalCacheBackend::new(64)),
        );
        let report_empty = CronRunReport::new();
        assert_eq!(
            discover_container_databases(&empty_deps, &JobDeadline::none(), &report_empty).await,
            0
        );

        let project_id = Uuid::new_v4();
        let project_id_2 = Uuid::new_v4();
        for (pid, slug_prefix) in [
            (project_id, "container-edge"),
            (project_id_2, "container-dup"),
        ] {
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", version, name, slug)
                   VALUES ($1, NOW(), NOW(), 1, 'ContainerEdge', $2)"#,
            )
            .bind(pid)
            .bind(format!("{slug_prefix}-{}", pid.simple()))
            .execute(&pool)
            .await?;
        }

        // 2. Seed:
        //    - Duplicate DockerHost sharing identifier `dup-docker` across two projects (older one skipped!)
        //    - Blank-identifier DockerHost (skipped during listing)
        //    - Empty DockerHost (0 containers -> rows.is_empty() early return)
        //    - Stale DockerHost (containers lastSeenAt > 30 min ago -> STALE_HOST_INVENTORY_MS skip)
        //    - PodmanHost with 2 distinct database containers under auto-create budget=1 -> over_budget > 0!
        let insert_docker = |pid: Uuid, name: &str, ident: &str, seen_mins_ago: i64| {
            let pool = pool.clone();
            let name = name.to_string();
            let ident = ident.to_string();
            async move {
                let id = Uuid::new_v4();
                sqlx::query(
                    r#"INSERT INTO "DockerHost"
                       ("_id", "createdAt", "updatedAt", version, "projectId", name, slug,
                        "hostIdentifier", "otelCollectorStatus", "lastSeenAt")
                       VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, 'connected', $6)"#,
                )
                .bind(id)
                .bind(pid)
                .bind(&name)
                .bind(format!("{name}-{}", &id.simple().to_string()[..8]))
                .bind(&ident)
                .bind(Utc::now() - ChronoDuration::minutes(seen_mins_ago))
                .execute(&pool)
                .await?;
                Ok::<Uuid, sqlx::Error>(id)
            }
        };

        let _blank_ident = insert_docker(project_id, "blank-host", "   ", 0).await?;
        let _dup_old = insert_docker(project_id, "dup-old", " dup-docker ", 5).await?;
        let _dup_new = insert_docker(project_id, "dup-new", "dup-docker", 0).await?;
        let stale_host = insert_docker(project_id, "stale-host", "stale-docker", 0).await?;

        // Stale container (> 30 min old lastSeenAt) on stale_host.
        sqlx::query(
            r#"INSERT INTO "DockerResource"
               ("_id", "createdAt", "updatedAt", version, "projectId", "dockerHostId",
                kind, name, "containerId", "imageName", state, labels, "lastSeenAt", "resourceCreationTimestamp")
               VALUES ($1, NOW() - INTERVAL '1 hour', NOW(), 1, $2, $3,
                'Container', 'old-pg', 'cid-old', 'postgres:16', 'running', '{}'::jsonb,
                NOW() - INTERVAL '30 minutes', NOW() - INTERVAL '1 hour')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(stale_host)
        .execute(&pool)
        .await?;

        // Connected PodmanHost with 2 distinct database containers (postgres + redis).
        let podman_host = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "PodmanHost"
               ("_id", "createdAt", "updatedAt", version, "projectId", name, slug,
                "hostIdentifier", "otelCollectorStatus", "lastSeenAt")
               VALUES ($1, NOW(), NOW(), 1, $2, 'podman-a', $3, 'podman-host-a', 'connected', NOW())"#,
        )
        .bind(podman_host)
        .bind(project_id)
        .bind(format!("podman-a-{}", &podman_host.simple().to_string()[..8]))
        .execute(&pool)
        .await?;
        for (cname, cid, img) in [
            ("orders-pg", "pm-cid-1", "postgres:16.2"),
            ("cache-redis", "pm-cid-2", "redis:7.2"),
        ] {
            sqlx::query(
                r#"INSERT INTO "PodmanResource"
                   ("_id", "createdAt", "updatedAt", version, "projectId", "podmanHostId",
                    kind, name, "containerId", "imageName", state, labels, "lastSeenAt", "resourceCreationTimestamp")
                   VALUES ($1, NOW() - INTERVAL '30 minutes', NOW(), 1, $2, $3,
                    'Container', $4, $5, $6, 'running', '{}'::jsonb,
                    NOW(), NOW() - INTERVAL '30 minutes')"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(podman_host)
            .bind(cname)
            .bind(cid)
            .bind(img)
            .execute(&pool)
            .await?;
        }

        // Run with FailingCursorCache AND DATABASE_SERVER_AUTO_CREATE_BUDGET=1:
        // exercises cursor get failure, cursor set failure (twice, exercising cursor_writable toggle),
        // duplicate host warning, empty host, stale host, Podman discovery, and over_budget warning!
        let mut budget_env = ou_config::EnvSource::new();
        budget_env.set("DATABASE_SERVER_AUTO_CREATE_BUDGET", "1");
        let deps_failing_cache = ExecutorDeps::new(
            pool.clone(),
            Arc::clone(&service),
            Arc::new(FailingCursorCache),
        )
        .with_env(budget_env);
        let report_live = CronRunReport::new();
        let visited =
            discover_container_databases(&deps_failing_cache, &JobDeadline::none(), &report_live)
                .await;
        assert_eq!(visited, 3);
        FailingCursorCache.delete("noop").await?;

        // Verify exactly 1 DatabaseServer was created due to budget=1 (and 1 deferred over budget).
        let created_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "DatabaseServer" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(created_count, 1);

        // 3. Passed deadline logs stopped_at_deadline warning and visits 0 parents.
        let passed = JobDeadline::none();
        passed.end(DeadlineReason::Timeout("deadline passed".to_string()));
        let report_dl = CronRunReport::new();
        assert_eq!(
            discover_container_databases(&empty_deps, &passed, &report_dl).await,
            0
        );

        Ok(())
    }
}
