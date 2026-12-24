//! The pods and the runs of their containers, as the Kubernetes API tells of them.

use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::BTreeMap;

/// Whom a pod belongs to.
#[derive(Debug, Clone, Default)]
pub(super) struct K8sOwnerReference {
    /// Owner kind (`ReplicaSet`, `StatefulSet`, `DaemonSet`, `Job`, `CronJob`).
    pub(super) kind: String,
    /// Owner name.
    pub(super) name: String,
}

/// One run of a container. Each restart begins a new one, with a log of its own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Run {
    /// The container runtime's id of the run, empty where the node gives none.
    pub(super) container_id: String,
    /// How often the container had been started again when it began.
    pub(super) restarts: u64,
    /// Whether it has ended: nothing is added to its log any more.
    pub(super) ended: bool,
    /// When it ended, on the clock of its node.
    pub(super) ended_at: Option<DateTime<Utc>>,
}

impl Run {
    /// Whether both are the same run, whatever has become of it in between.
    pub(super) fn is(&self, other: &Self) -> bool {
        if self.container_id.is_empty() || other.container_id.is_empty() {
            self.restarts == other.restarts
        } else {
            self.container_id == other.container_id
        }
    }
}

/// The runs of a container whose logs its node gives.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Runs {
    /// The run whose log the node gives unless it is asked for the one before.
    pub(super) newest: Option<Run>,
    /// The run before it (`previous=true`).
    pub(super) earlier: Option<Run>,
}

/// A container of a pod.
#[derive(Debug, Clone, Default)]
pub(super) struct K8sContainer {
    /// Container name.
    pub(super) name: String,
    /// The runs whose logs can be read.
    pub(super) runs: Runs,
}

/// What the tailer needs to know of a pod.
#[derive(Debug, Clone, Default)]
pub(super) struct K8sPodSummary {
    /// Namespace name.
    pub(super) namespace: String,
    /// Pod name.
    pub(super) pod_name: String,
    /// Pod UID.
    pub(super) pod_uid: String,
    /// Scheduled node name (empty if unscheduled).
    pub(super) node_name: String,
    /// Pod labels.
    pub(super) labels: BTreeMap<String, String>,
    /// Pod annotations.
    pub(super) annotations: BTreeMap<String, String>,
    /// Owner references.
    pub(super) owner_references: Vec<K8sOwnerReference>,
    /// The pod's containers, init and ephemeral ones among them, that run or have run.
    pub(super) containers: Vec<K8sContainer>,
}

impl K8sPodSummary {
    /// The runs of the container `name`: none while it has not started.
    pub(super) fn runs_of(&self, name: &str) -> Runs {
        self.containers
            .iter()
            .find(|container| container.name == name)
            .map(|container| container.runs.clone())
            .unwrap_or_default()
    }
}

/// Reads a pod as the API gives it, or `None` for an object without namespace, name or UID.
pub(super) fn parse_pod(item: &Value) -> Option<K8sPodSummary> {
    let (namespace, pod_name, pod_uid) = (
        text(item, "/metadata/namespace"),
        text(item, "/metadata/name"),
        text(item, "/metadata/uid"),
    );
    if namespace.is_empty() || pod_name.is_empty() || pod_uid.is_empty() {
        return None;
    }
    let owner_references = list(item, "/metadata/ownerReferences")
        .iter()
        .map(|owner| K8sOwnerReference {
            kind: text(owner, "/kind"),
            name: text(owner, "/name"),
        })
        .collect();
    let containers = [
        "/status/containerStatuses",
        "/status/initContainerStatuses",
        "/status/ephemeralContainerStatuses",
    ]
    .into_iter()
    .flat_map(|statuses| list(item, statuses))
    .map(|status| K8sContainer {
        name: text(status, "/name"),
        runs: runs(status),
    })
    .filter(|container| !container.name.is_empty() && container.runs.newest.is_some())
    .collect();
    Some(K8sPodSummary {
        namespace,
        pod_name,
        pod_uid,
        node_name: text(item, "/spec/nodeName"),
        labels: texts(item, "/metadata/labels"),
        annotations: texts(item, "/metadata/annotations"),
        owner_references,
        containers,
    })
}

/// The runs a container status tells of. A container that waits for its next start gives the
/// log of the run that ended last.
fn runs(status: &Value) -> Runs {
    let restarts = status
        .get("restartCount")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let ended = |state: &str, restarts: u64| {
        let state = status.pointer(state).filter(|state| !state.is_null())?;
        Some(Run {
            container_id: text(state, "/containerID"),
            restarts,
            ended: true,
            ended_at: DateTime::parse_from_rfc3339(&text(state, "/finishedAt"))
                .ok()
                .map(|at| at.with_timezone(&Utc)),
        })
    };
    let earlier = ended("/lastState/terminated", restarts.saturating_sub(1));
    let newest = ended("/state/terminated", restarts);
    if newest.is_some() {
        return Runs { newest, earlier };
    }
    let is_running = status
        .pointer("/state/running")
        .is_some_and(|state| !state.is_null())
        || status.get("started").and_then(Value::as_bool) == Some(true);
    if is_running {
        let newest = Some(Run {
            container_id: text(status, "/containerID"),
            restarts,
            ended: false,
            ended_at: None,
        });
        return Runs { newest, earlier };
    }
    Runs {
        newest: ended("/lastState/terminated", restarts),
        earlier: None,
    }
}

fn text(value: &Value, pointer: &str) -> String {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn list<'a>(value: &'a Value, pointer: &str) -> &'a [Value] {
    value
        .pointer(pointer)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn texts(value: &Value, pointer: &str) -> BTreeMap<String, String> {
    value
        .pointer(pointer)
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_string())))
        .collect()
}
