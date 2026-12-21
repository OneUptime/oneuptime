//! A k8sobjects record as the rows of a cluster's inventory (Node's
//! `KubernetesInventoryExtractor`): the object's `KubernetesResource` row, and for a
//! pod one `KubernetesContainer` row per container of its spec.

use crate::health::{health_severity, HealthRow, Severity};
use crate::js::utf16_len;
use crate::object_parser::{
    extract_object_record_from_log_body, parse_cron_job_object, parse_daemon_set_object,
    parse_deployment_object, parse_hpa_object, parse_job_object, parse_namespace_object,
    parse_node_object, parse_pod_object, parse_pv_object, parse_pvc_object,
    parse_replica_set_object, parse_service_object, parse_stateful_set_object, parse_vpa_object,
    ParsedObject,
};
use crate::object_refresh::refresh_interval_minutes;
use crate::openshift::{
    openshift_inventory_state, parse_openshift_object, OPENSHIFT_KIND_BY_RESOURCE_TYPE,
};
use crate::policy_objects::{parse_policy_object_by_resource_type, POLICY_KIND_BY_RESOURCE_TYPE};
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use serde_json::{json, Map, Value};

/// The core kinds by their k8sobjects resource type.
const CORE_KIND_BY_RESOURCE_TYPE: [(&str, &str); 14] = [
    ("pods", "Pod"),
    ("nodes", "Node"),
    ("namespaces", "Namespace"),
    ("deployments", "Deployment"),
    ("statefulsets", "StatefulSet"),
    ("daemonsets", "DaemonSet"),
    ("replicasets", "ReplicaSet"),
    ("jobs", "Job"),
    ("cronjobs", "CronJob"),
    ("persistentvolumeclaims", "PersistentVolumeClaim"),
    ("persistentvolumes", "PersistentVolume"),
    ("horizontalpodautoscalers", "HorizontalPodAutoscaler"),
    ("verticalpodautoscalers", "VerticalPodAutoscaler"),
    ("services", "Service"),
];

/// `kindFromResourceType`: the Kind a k8sobjects resource type (`k8s.resource.name`)
/// is stored under, or `None` for a type the inventory does not keep.
pub fn kind_from_resource_type(resource_type: &str) -> Option<&'static str> {
    let key = resource_type.to_lowercase();
    CORE_KIND_BY_RESOURCE_TYPE
        .iter()
        .chain(POLICY_KIND_BY_RESOURCE_TYPE.iter())
        .chain(OPENSHIFT_KIND_BY_RESOURCE_TYPE.iter())
        .find(|(resource, _)| *resource == key)
        .map(|(_, kind)| *kind)
}

/// `INVENTORIED_RESOURCE_TYPES`, as the logs ingest read it (lowercased, like its
/// `INVENTORIED_TYPE_SET`): whether records of this resource type fill the inventory.
pub fn is_inventoried_resource_type(resource_type: &str) -> bool {
    kind_from_resource_type(resource_type).is_some()
}

/// `KUBECTL_LAST_APPLIED_ANNOTATION`.
pub const KUBECTL_LAST_APPLIED_ANNOTATION: &str =
    "kubectl.kubernetes.io/last-applied-configuration";

/// `KUBERNETES_ANNOTATION_MAX_STORED_LENGTH`.
pub const KUBERNETES_ANNOTATION_MAX_STORED_LENGTH: usize = 4096;

/// `ParsedKubernetesResource`: a `KubernetesResource` row.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedResource {
    /// `kind`.
    pub kind: String,
    /// `namespaceKey` (`""` for cluster-scoped objects).
    pub namespace_key: String,
    /// `name`.
    pub name: String,
    /// `uid`.
    pub uid: Option<String>,
    /// `phase`.
    pub phase: Option<String>,
    /// `isReady`.
    pub is_ready: Option<bool>,
    /// `hasMemoryPressure`.
    pub has_memory_pressure: Option<bool>,
    /// `hasDiskPressure`.
    pub has_disk_pressure: Option<bool>,
    /// `hasPidPressure`.
    pub has_pid_pressure: Option<bool>,
    /// `labels`.
    pub labels: Option<Value>,
    /// `annotations`.
    pub annotations: Option<Value>,
    /// `ownerReferences` (`{items: [...]}`).
    pub owner_references: Option<Value>,
    /// `spec`.
    pub spec: Option<Value>,
    /// `containerCount` (pods only).
    pub container_count: Option<i32>,
    /// `status`.
    pub status: Option<Value>,
    /// `lastSeenAt`.
    pub last_seen_at: DateTime<Utc>,
    /// `resourceCreationTimestamp`.
    pub resource_creation_timestamp: Option<DateTime<Utc>>,
    /// `healthSeverity`.
    pub health_severity: Option<Severity>,
    /// `resourceVersion`.
    pub resource_version: Option<String>,
    /// `refreshIntervalMinutes`.
    pub refresh_interval_minutes: Option<i64>,
}

impl ParsedResource {
    /// The row as the health rules read it (no disk columns: the snapshot alone).
    pub fn health_row(&self) -> HealthRow {
        HealthRow {
            kind: Some(self.kind.clone()),
            namespace_key: Some(self.namespace_key.clone()),
            name: Some(self.name.clone()),
            phase: self.phase.clone(),
            is_ready: self.is_ready,
            has_memory_pressure: self.has_memory_pressure,
            has_disk_pressure: self.has_disk_pressure,
            has_pid_pressure: self.has_pid_pressure,
            labels: self.labels.clone(),
            owner_references: self.owner_references.clone(),
            spec: self.spec.clone(),
            status: self.status.clone(),
            last_seen_at: Some(self.last_seen_at),
            resource_creation_timestamp: self.resource_creation_timestamp,
            storage: Default::default(),
        }
    }
}

/// `ParsedKubernetesContainerRow`: a `KubernetesContainer` row.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedContainerRow {
    /// `podNamespaceKey`.
    pub pod_namespace_key: String,
    /// `podName`.
    pub pod_name: String,
    /// `name`.
    pub name: String,
    /// `image`.
    pub image: Option<String>,
    /// `state`.
    pub state: Option<String>,
    /// `reason`.
    pub reason: Option<String>,
    /// `isReady`.
    pub is_ready: Option<bool>,
    /// `restartCount`.
    pub restart_count: Option<i64>,
    /// `memoryLimitBytes`.
    pub memory_limit_bytes: Option<i64>,
    /// `lastSeenAt`.
    pub last_seen_at: DateTime<Utc>,
}

/// `ExtractedInventoryRecord`.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedRecord {
    /// The object's row.
    pub resource: ParsedResource,
    /// A pod's containers (none for a deleted pod, or another kind).
    pub containers: Vec<ParsedContainerRow>,
    /// The record is a watch's `DELETED` event: the row is deleted, not stored.
    pub deleted: bool,
}

/// `parseMemoryStringToBytes`: `"256Mi"`, `"1Gi"`, `"512M"`, `"2G"` as bytes.
pub fn parse_memory_to_bytes(value: Option<&str>) -> Option<i64> {
    let value = value.filter(|value| !value.is_empty())?;
    let text = value.trim();
    // ^([0-9]+(?:\.[0-9]+)?|\.[0-9]+)\s*([A-Za-z]+)?$
    let number_end = text
        .char_indices()
        .find(|(_, c)| !(c.is_ascii_digit() || *c == '.'))
        .map_or(text.len(), |(index, _)| index);
    let number = &text[..number_end];
    let valid_number = match number.split_once('.') {
        None => !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()),
        Some((whole, fraction)) => {
            !fraction.is_empty()
                && fraction.bytes().all(|b| b.is_ascii_digit())
                && whole.bytes().all(|b| b.is_ascii_digit())
        }
    };
    if !valid_number {
        return None;
    }
    let unit = text[number_end..].trim_start();
    if !unit.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let amount: f64 = number.parse().ok()?;
    let factor: f64 = match unit {
        "Ki" => 1024.0,
        "Mi" => 1024.0 * 1024.0,
        "Gi" => 1024.0 * 1024.0 * 1024.0,
        "Ti" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        "K" | "k" => 1000.0,
        "M" => 1000.0 * 1000.0,
        "G" => 1000.0 * 1000.0 * 1000.0,
        "T" => 1000.0 * 1000.0 * 1000.0 * 1000.0,
        "" => 1.0,
        _ => return None,
    };
    let bytes = (amount * factor).round();
    #[allow(clippy::cast_possible_truncation)]
    (bytes.is_finite() && bytes.abs() < 9.2e18).then_some(bytes as i64)
}

/// `new Date(value)` for the times Kubernetes writes (RFC 3339), or `None`.
pub fn parse_kubernetes_time(value: &str) -> Option<DateTime<Utc>> {
    let text = value.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(time) = DateTime::parse_from_rfc3339(text) {
        return Some(time.with_timezone(&Utc));
    }
    for format in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f"] {
        if let Ok(time) = NaiveDateTime::parse_from_str(text, format) {
            return Some(time.and_utc());
        }
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .map(|time| time.and_utc())
}

/// `extractContainersFromPod`: a pod's containers, with their status by name.
pub fn extract_containers_from_pod(
    pod: &ParsedObject,
    last_seen_at: DateTime<Utc>,
) -> Vec<ParsedContainerRow> {
    if pod.metadata.name.is_empty() {
        return Vec::new();
    }
    let empty = Vec::new();
    let spec_containers = pod
        .spec
        .as_ref()
        .and_then(|spec| spec.get("containers"))
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let statuses = pod
        .status
        .as_ref()
        .and_then(|status| status.get("containerStatuses"))
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let status_of = |name: &str| {
        statuses
            .iter()
            .rev()
            .find(|status| status.get("name").and_then(Value::as_str) == Some(name))
    };
    let mut rows = Vec::new();
    for container in spec_containers {
        let name = container
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let status = status_of(name);
        let text = |value: Option<&Value>| {
            value
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        let memory_limit = container
            .get("resources")
            .and_then(|resources| resources.get("limits"))
            .and_then(|limits| limits.get("memory"))
            .and_then(Value::as_str);
        rows.push(ParsedContainerRow {
            pod_namespace_key: pod.metadata.namespace.clone(),
            pod_name: pod.metadata.name.clone(),
            name: name.to_string(),
            image: text(container.get("image"))
                .or_else(|| text(status.and_then(|status| status.get("image")))),
            state: status
                .and_then(|status| status.get("state"))
                .and_then(Value::as_str)
                .map(str::to_string),
            reason: text(status.and_then(|status| status.get("reason"))),
            is_ready: status.map(|status| crate::js::is_truthy(status.get("ready"))),
            restart_count: status
                .and_then(|status| status.get("restartCount"))
                .and_then(Value::as_i64),
            memory_limit_bytes: parse_memory_to_bytes(memory_limit),
            last_seen_at,
        });
    }
    rows
}

/// The node condition flags (`deriveNodeConditionFlags`): ready, and each pressure
/// (false when the node did not report it).
fn node_condition_flags(status: Option<&Value>) -> [Option<bool>; 4] {
    let conditions = status
        .and_then(|status| status.get("conditions"))
        .and_then(Value::as_array)
        .filter(|conditions| !conditions.is_empty());
    let Some(conditions) = conditions else {
        return [None; 4];
    };
    let mut flags: [Option<bool>; 4] = [None; 4];
    for condition in conditions {
        let is_true = condition.get("status").and_then(Value::as_str) == Some("True");
        let slot = match condition.get("type").and_then(Value::as_str) {
            Some("Ready") => 0,
            Some("MemoryPressure") => 1,
            Some("DiskPressure") => 2,
            Some("PIDPressure") => 3,
            _ => continue,
        };
        flags[slot] = Some(is_true);
    }
    [
        flags[0],
        Some(flags[1].unwrap_or(false)),
        Some(flags[2].unwrap_or(false)),
        Some(flags[3].unwrap_or(false)),
    ]
}

fn parse_by_resource_type(resource_type: &str, object: &Value) -> Option<ParsedObject> {
    match resource_type.to_lowercase().as_str() {
        "pods" => parse_pod_object(object),
        "nodes" => parse_node_object(object),
        "namespaces" => parse_namespace_object(object),
        "deployments" => parse_deployment_object(object),
        "statefulsets" => parse_stateful_set_object(object),
        "daemonsets" => parse_daemon_set_object(object),
        "replicasets" => parse_replica_set_object(object),
        "jobs" => parse_job_object(object),
        "cronjobs" => parse_cron_job_object(object),
        "persistentvolumeclaims" => parse_pvc_object(object),
        "persistentvolumes" => parse_pv_object(object),
        "horizontalpodautoscalers" => parse_hpa_object(object),
        "verticalpodautoscalers" => parse_vpa_object(object),
        "services" => parse_service_object(object),
        _ => parse_policy_object_by_resource_type(resource_type, object)
            .or_else(|| parse_openshift_object(resource_type, object)),
    }
}

/// `getStoredKubernetesAnnotations`: every annotation but kubectl's last-applied copy
/// and any longer than the maximum; `None` when none is left.
pub fn stored_annotations(annotations: &Map<String, Value>) -> Option<Value> {
    let stored: Map<String, Value> = annotations
        .iter()
        .filter(|(key, _)| *key != KUBECTL_LAST_APPLIED_ANNOTATION)
        .filter(|(_, value)| {
            value
                .as_str()
                .is_none_or(|text| utf16_len(text) <= KUBERNETES_ANNOTATION_MAX_STORED_LENGTH)
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    (!stored.is_empty()).then_some(Value::Object(stored))
}

/// `extractInventoryResource`: the rows one k8sobjects record makes, or `None` when the
/// record is malformed, of a type the inventory does not keep, or names no object.
/// `refresh_interval` is the record's refresh-interval attribute, as it came.
pub fn extract_inventory_resource(
    resource_type: &str,
    log_body: &str,
    last_seen_at: DateTime<Utc>,
    refresh_interval: Option<&str>,
) -> Option<ExtractedRecord> {
    let kind = kind_from_resource_type(resource_type)?;
    let record = extract_object_record_from_log_body(log_body)?;
    let deleted = record
        .watch_event_type
        .as_deref()
        .is_some_and(|event| event.to_uppercase() == "DELETED");
    let parsed = parse_by_resource_type(resource_type, &record.object)?;
    let metadata = &parsed.metadata;
    if metadata.name.is_empty() {
        return None;
    }

    let mut phase: Option<String> = None;
    let mut container_count: Option<i32> = None;
    if kind == "Pod" {
        phase = parsed
            .status
            .as_ref()
            .and_then(|status| status.get("phase"))
            .and_then(Value::as_str)
            .filter(|phase| !phase.is_empty())
            .map(str::to_string);
        container_count = Some(
            parsed
                .spec
                .as_ref()
                .and_then(|spec| spec.get("containers"))
                .and_then(Value::as_array)
                .map_or(0, |containers| {
                    i32::try_from(containers.len()).unwrap_or(i32::MAX)
                }),
        );
    }
    let mut flags: [Option<bool>; 4] = [None; 4];
    if kind == "Node" {
        flags = node_condition_flags(parsed.status.as_ref());
    }
    if let Some((state, is_ready)) = openshift_inventory_state(kind, &parsed) {
        phase = Some(state);
        flags[0] = Some(is_ready);
    }

    let mut resource = ParsedResource {
        kind: kind.to_string(),
        namespace_key: metadata.namespace.clone(),
        name: metadata.name.clone(),
        uid: (!metadata.uid.is_empty()).then(|| metadata.uid.clone()),
        phase,
        is_ready: flags[0],
        has_memory_pressure: flags[1],
        has_disk_pressure: flags[2],
        has_pid_pressure: flags[3],
        labels: (!metadata.labels.is_empty()).then(|| Value::Object(metadata.labels.clone())),
        annotations: stored_annotations(&metadata.annotations),
        owner_references: (!metadata.owner_references.is_empty())
            .then(|| json!({ "items": metadata.owner_references })),
        spec: parsed.spec.clone(),
        container_count,
        status: parsed.status.clone(),
        last_seen_at,
        resource_creation_timestamp: parse_kubernetes_time(&metadata.creation_timestamp),
        health_severity: None,
        resource_version: (!metadata.resource_version.is_empty())
            .then(|| metadata.resource_version.clone()),
        refresh_interval_minutes: refresh_interval_minutes(kind, refresh_interval),
    };
    resource.health_severity = health_severity(&resource.health_row(), last_seen_at);

    let containers = if kind == "Pod" && !deleted {
        extract_containers_from_pod(&parsed, last_seen_at)
    } else {
        Vec::new()
    };
    Some(ExtractedRecord {
        resource,
        containers,
        deleted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_memory_limits_as_bytes() {
        assert_eq!(parse_memory_to_bytes(Some("256Mi")), Some(268_435_456));
        assert_eq!(parse_memory_to_bytes(Some("1Gi")), Some(1_073_741_824));
        assert_eq!(parse_memory_to_bytes(Some("512M")), Some(512_000_000));
        assert_eq!(parse_memory_to_bytes(Some("1.5Ki")), Some(1536));
        assert_eq!(parse_memory_to_bytes(Some(".5k")), Some(500));
        assert_eq!(parse_memory_to_bytes(Some(" 1000 ")), Some(1000));
        assert_eq!(parse_memory_to_bytes(Some("1 Gi")), Some(1_073_741_824));
        assert_eq!(parse_memory_to_bytes(Some("1e3")), None);
        assert_eq!(parse_memory_to_bytes(Some("1.")), None);
        assert_eq!(parse_memory_to_bytes(Some("1Xi")), None);
        assert_eq!(parse_memory_to_bytes(Some("")), None);
        assert_eq!(parse_memory_to_bytes(None), None);
    }

    #[test]
    fn names_the_kinds_it_keeps() {
        assert_eq!(kind_from_resource_type("pods"), Some("Pod"));
        assert_eq!(kind_from_resource_type("Deployments"), Some("Deployment"));
        assert_eq!(
            kind_from_resource_type("clusterrolebindings"),
            Some("ClusterRoleBinding")
        );
        assert_eq!(kind_from_resource_type("routes"), Some("Route"));
        assert_eq!(kind_from_resource_type("events"), None);
        assert_eq!(kind_from_resource_type("constructor"), None);
        assert!(is_inventoried_resource_type("pods"));
        assert!(is_inventoried_resource_type("Pods"));
        assert!(!is_inventoried_resource_type("events"));
    }

    #[test]
    fn keeps_the_annotations_worth_keeping() {
        let mut annotations = Map::new();
        annotations.insert(KUBECTL_LAST_APPLIED_ANNOTATION.into(), json!("{}"));
        annotations.insert("big".into(), json!("x".repeat(5000)));
        assert_eq!(stored_annotations(&annotations), None);
        annotations.insert("revision".into(), json!("3"));
        assert_eq!(
            stored_annotations(&annotations),
            Some(json!({"revision": "3"}))
        );
    }

    #[test]
    fn covers_memory_units_time_formats_containers_node_flags_and_all_resource_types() {
        assert_eq!(parse_memory_to_bytes(Some("1Ti")), Some(1_099_511_627_776));
        assert_eq!(parse_memory_to_bytes(Some("1G")), Some(1_000_000_000));
        assert_eq!(parse_memory_to_bytes(Some("1T")), Some(1_000_000_000_000));

        assert!(parse_kubernetes_time("2026-06-15T12:00:00Z").is_some());
        assert!(parse_kubernetes_time("2026-06-15T12:00:00").is_some());
        assert!(parse_kubernetes_time("2026-06-15").is_some());
        assert!(parse_kubernetes_time("").is_none());

        let now = Utc::now();
        let empty_pod = ParsedObject {
            metadata: crate::object_parser::Metadata::default(),
            spec: None,
            status: None,
        };
        assert!(extract_containers_from_pod(&empty_pod, now).is_empty());

        let pod = ParsedObject {
            metadata: crate::object_parser::Metadata {
                name: "p1".to_string(),
                namespace: "ns".to_string(),
                ..Default::default()
            },
            spec: Some(json!({
                "containers": [
                    {"name": ""},
                    {"name": "app", "resources": {"limits": {"memory": "64Mi"}}}
                ]
            })),
            status: Some(json!({
                "containerStatuses": [
                    {"name": "app", "image": "app:2", "state": "running", "ready": true, "restartCount": 1}
                ]
            })),
        };
        let containers = extract_containers_from_pod(&pod, now);
        assert_eq!(containers.len(), 1);
        assert_eq!(containers[0].image.as_deref(), Some("app:2"));

        assert_eq!(node_condition_flags(None), [None; 4]);
        let node_status = json!({
            "conditions": [
                {"type": "Ready", "status": "True"},
                {"type": "MemoryPressure", "status": "True"},
                {"type": "DiskPressure", "status": "False"},
                {"type": "PIDPressure", "status": "True"},
                {"type": "Other", "status": "True"}
            ]
        });
        assert_eq!(
            node_condition_flags(Some(&node_status)),
            [Some(true), Some(true), Some(false), Some(true)]
        );

        let obj = json!({
            "values": [
                {"key": "metadata", "value": {"kvlistValue": {"values": [
                    {"key": "name", "value": {"stringValue": "item-1"}},
                    {"key": "namespace", "value": {"stringValue": "default"}}
                ]}}}
            ]
        });
        for rt in [
            "statefulsets",
            "daemonsets",
            "replicasets",
            "jobs",
            "cronjobs",
            "persistentvolumeclaims",
            "persistentvolumes",
            "horizontalpodautoscalers",
            "verticalpodautoscalers",
            "services",
            "routes",
        ] {
            assert!(
                parse_by_resource_type(rt, &obj).is_some(),
                "expected parsed object for {rt}"
            );
        }
    }
}
