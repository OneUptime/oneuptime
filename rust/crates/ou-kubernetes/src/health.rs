//! What in a Kubernetes cluster needs someone, and how bad it is (Node's
//! `KubernetesHealth`): one set of rules for the ingest, which stores each object's
//! verdict (`KubernetesResource.healthSeverity`), and the routes that read it (the
//! cluster's health pill and Needs attention, a part's page, the lists).
//!
//! Critical - broken, or about to be: a node not ready, or with its network
//! unavailable; a container that cannot run (CrashLoopBackOff, ImagePullBackOff,
//! ...), its init containers too; a Deployment, StatefulSet or DaemonSet with
//! none of its replicas available; a rollout past its progress deadline; a claim
//! that lost its volume; a volume whose reclaim failed; a claim's or a node's disk
//! almost out of space.
//!
//! Warning - needs a look soon: a node under memory, disk or PID pressure; a
//! workload short of replicas while no rollout explains it; a DaemonSet on nodes
//! it should not run on; a pod pending or not ready for more than five minutes; a
//! container OOMKilled in the last hour; a pod evicted or failed in the last hour;
//! a Job that failed (the newest run of a CronJob); a claim waiting for a volume;
//! an autoscaler at its maximum or unable to scale; a namespace stuck deleting; a
//! claim's or a node's disk nearly full.
//!
//! Every rule is measured against the snapshot's own time (the row's `lastSeenAt`),
//! never the reader's clock, so the stored verdict and a page's reading of the same
//! row agree. The words are Node's English templates, verbatim: they are the keys
//! of the Dashboard's locales. Kubernetes' own reasons and messages are values, as
//! Kubernetes wrote them.

use crate::js_builtins::{
    locale_compare, number_to_string, serialize_number, serialize_optional_number, trim,
    value_to_number, value_to_time,
};
use crate::storage_health::{
    assess_kubernetes_node_storage, assess_kubernetes_volume_claim_storage, StorageVerdict,
};
use crate::storage_usage::StorageUsageLevel;
use chrono::{DateTime, Utc};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value};
use std::cmp::Ordering;
use std::collections::HashMap;

/// `KUBERNETES_HEALTH_GRACE_MS`: a pod, workload or claim younger than this may
/// still be starting.
pub const KUBERNETES_HEALTH_GRACE_MS: i64 = 5 * 60 * 1000;

/// `KUBERNETES_HEALTH_RECENT_MS`: how long an OOM kill, an eviction or a failed
/// pod stays worth a look.
pub const KUBERNETES_HEALTH_RECENT_MS: i64 = 60 * 60 * 1000;

/// `KubernetesHealthSeverity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// Broken, or about to be.
    Critical,
    /// Needs a look soon.
    Warning,
}

impl Severity {
    /// As the column stores it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::Warning => "warning",
        }
    }

    /// From the column.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "critical" => Some(Self::Critical),
            "warning" => Some(Self::Warning),
            _ => None,
        }
    }
}

/// `KubernetesHealthTone`: how a list, a hero or a card colours the status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    /// Fine.
    Positive,
    /// To look at.
    Warning,
    /// Broken.
    Danger,
    /// Neither: a state, or history.
    Neutral,
}

impl Tone {
    /// As Node writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Positive => "positive",
            Self::Warning => "warning",
            Self::Danger => "danger",
            Self::Neutral => "neutral",
        }
    }
}

/// A text's values, in the order Node writes them (`{ available, desired }`): a
/// JSON object when serialized.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextValues(pub Vec<(String, String)>);

impl TextValues {
    /// The value of `key`.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    }
}

impl Serialize for TextValues {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

/// A count-dependent text's "one" form and its count.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Plural {
    /// `one`: the form for a count of one.
    pub one: String,
    /// `count`.
    #[serde(serialize_with = "serialize_number")]
    pub count: f64,
}

/// `KubernetesHealthText` (and `KubernetesStorageText`): one reason or status word,
/// as an English template and its values. A count-dependent one carries its "one"
/// form and the count; `text` is then its general form. A template with no words of
/// its own (`{{reason}}`) is drawn as its values in every language: Kubernetes'
/// own reasons.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HealthText {
    /// `text`.
    pub text: String,
    /// `values`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub values: Option<TextValues>,
    /// `plural`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plural: Option<Plural>,
}

impl HealthText {
    /// A template with nothing to fill in.
    pub fn new(text: &str) -> Self {
        Self {
            text: text.to_string(),
            values: None,
            plural: None,
        }
    }

    /// A template and its values, in order.
    pub fn with_values<const N: usize>(text: &str, values: [(&str, String); N]) -> Self {
        Self {
            text: text.to_string(),
            values: Some(TextValues(
                values
                    .into_iter()
                    .map(|(key, value)| (key.to_string(), value))
                    .collect(),
            )),
            plural: None,
        }
    }

    /// `asWritten`: Kubernetes' reason, as it wrote it.
    pub fn as_written(reason: &str) -> Self {
        Self::with_values(
            KUBERNETES_REASON_AS_WRITTEN,
            [("reason", reason.to_string())],
        )
    }

    /// `plural`: a count-dependent text, its general form as `text`.
    pub fn plural(one: &str, other: &str, count: f64) -> Self {
        Self {
            text: other.to_string(),
            values: None,
            plural: Some(Plural {
                one: one.to_string(),
                count,
            }),
        }
    }

    /// The value of `key`, if the text has one.
    pub fn value(&self, key: &str) -> Option<&str> {
        self.values.as_ref().and_then(|values| values.get(key))
    }
}

/// `KubernetesHealthAssessment`: an object's verdict.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HealthAssessment {
    /// `severity`: `null` when it needs nothing.
    pub severity: Option<Severity>,
    /// `status`: the word a list, a hero or a card shows ("CrashLoopBackOff", "Ready").
    pub status: HealthText,
    /// `tone`.
    pub tone: Tone,
    /// `reasons`: why it needs attention, most telling first; empty when it does not.
    pub reasons: Vec<HealthText>,
    /// `message`: what Kubernetes itself says about it, as it wrote it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// `since`: when what the status says began, as Kubernetes recorded it (epoch
    /// milliseconds).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    /// `container`: for a pod, the container the verdict is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
}

/// How a container's previous run ended, and when (kubectl describe's Last State).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastTermination {
    /// `reason`.
    pub reason: String,
    /// `exitCode`.
    #[serde(serialize_with = "serialize_optional_number")]
    pub exit_code: Option<f64>,
    /// `at` (epoch milliseconds).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<i64>,
}

/// `KubernetesContainerAssessment`: one container of a pod, for its own page.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContainerAssessment {
    /// `container`: its name.
    pub container: String,
    /// `isInit`: it runs before the others.
    pub is_init: bool,
    /// `restarts`.
    #[serde(serialize_with = "serialize_number")]
    pub restarts: f64,
    /// `ready`.
    pub ready: bool,
    /// `state`: running, waiting or terminated, as the kubelet reports it.
    pub state: String,
    /// `exitCode`: the current state's, while it is terminated.
    #[serde(serialize_with = "serialize_optional_number")]
    pub exit_code: Option<f64>,
    /// `lastTermination`.
    pub last_termination: Option<LastTermination>,
    /// `severity`.
    pub severity: Option<Severity>,
    /// `status`.
    pub status: HealthText,
    /// `tone`.
    pub tone: Tone,
    /// `reasons`.
    pub reasons: Vec<HealthText>,
    /// `message`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// `since`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
}

/// `KubernetesStorageRow`: a claim's and a node's disk columns, as the metrics last
/// reported them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StorageRow {
    /// `latestVolumeCapacityBytes`.
    pub latest_volume_capacity_bytes: Option<f64>,
    /// `latestVolumeAvailableBytes`.
    pub latest_volume_available_bytes: Option<f64>,
    /// `latestVolumeInodes`.
    pub latest_volume_inodes: Option<f64>,
    /// `latestVolumeInodesFree`.
    pub latest_volume_inodes_free: Option<f64>,
    /// `latestImageFsCapacityBytes`.
    pub latest_image_fs_capacity_bytes: Option<f64>,
    /// `latestImageFsAvailableBytes`.
    pub latest_image_fs_available_bytes: Option<f64>,
    /// `latestVolumeMeasuredAt`.
    pub latest_volume_measured_at: Option<DateTime<Utc>>,
    /// `latestVolumeUsedBaselineBytes`.
    pub latest_volume_used_baseline_bytes: Option<f64>,
    /// `latestVolumeUsedBaselineAt`.
    pub latest_volume_used_baseline_at: Option<DateTime<Utc>>,
    /// `metricsUpdatedAt`.
    pub metrics_updated_at: Option<DateTime<Utc>>,
}

/// `KubernetesHealthRow`: an inventory row as the rules read it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HealthRow {
    /// `kind`.
    pub kind: Option<String>,
    /// `namespaceKey`.
    pub namespace_key: Option<String>,
    /// `name`.
    pub name: Option<String>,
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
    /// `ownerReferences` (`{items: [...]}`).
    pub owner_references: Option<Value>,
    /// `spec`, as the object parser stored it.
    pub spec: Option<Value>,
    /// `status`, as the object parser stored it.
    pub status: Option<Value>,
    /// `lastSeenAt`: the snapshot's own time, which every rule measures against.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// `resourceCreationTimestamp`.
    pub resource_creation_timestamp: Option<DateTime<Utc>>,
    /// The disk columns.
    pub storage: StorageRow,
}

// ---------------------------------------------------------------------------
// Words: keys of the Dashboard's locales, as Node wrote them.
// ---------------------------------------------------------------------------

/// `KUBERNETES_REASON_AS_WRITTEN`: a template with no words, Kubernetes' reason
/// as it wrote it.
pub const KUBERNETES_REASON_AS_WRITTEN: &str = "{{reason}}";

const STATUS_RUNNING: &str = "Running";
const STATUS_PENDING: &str = "Pending";
const STATUS_COMPLETED: &str = "Completed";
const STATUS_FAILED: &str = "Failed";
const STATUS_EVICTED: &str = "Evicted";
const STATUS_UNKNOWN: &str = "Unknown";
const STATUS_NOT_READY: &str = "Not ready";
const STATUS_READY: &str = "Ready";
// Kubernetes' own word for it: the node.kubernetes.io/unreachable taint.
const STATUS_UNREACHABLE: &str = "Unreachable";
const STATUS_SCHEDULING_DISABLED: &str = "Scheduling disabled";
const STATUS_AVAILABLE: &str = "Available";
const STATUS_ROLLING_OUT: &str = "Rolling out";
const STATUS_ROLLOUT_STUCK: &str = "Rollout stuck";
const STATUS_PAUSED: &str = "Paused";
const STATUS_SCALED_TO_ZERO: &str = "Scaled to zero";
const STATUS_SUSPENDED: &str = "Suspended";
const STATUS_SCHEDULED: &str = "Scheduled";
const STATUS_ACTIVE: &str = "Active";
const STATUS_TERMINATING: &str = "Terminating";
const STATUS_BOUND: &str = "Bound";
const STATUS_LOST: &str = "Lost";
const STATUS_RELEASED: &str = "Released";
const STATUS_AT_MAXIMUM: &str = "At maximum";
const STATUS_CANNOT_SCALE: &str = "Can't scale";
const STATUS_LAST_RUN_FAILED: &str = "Last run failed";
const STATUS_NO_DATA: &str = "No data yet";
const STATUS_NO_NODES: &str = "No nodes to run on";
// A rollout OpenShift could not start or finish, for a reason of its own.
const STATUS_ROLLOUT_FAILED: &str = "Rollout failed";

const REASON_NOT_READY: &str = "Not ready";
const REASON_UNREACHABLE: &str = "Unreachable";
const REASON_NETWORK_UNAVAILABLE: &str = "Network unavailable";
const REASON_MEMORY_PRESSURE: &str = "Memory pressure";
const REASON_DISK_PRESSURE: &str = "Disk pressure";
const REASON_PID_PRESSURE: &str = "PID pressure";
const REASON_LAST_RESTART: &str = "Last restart: {{reason}}";
const REASON_LAST_RESTART_WITH_CODE: &str = "Last restart: {{reason}}, exit code {{code}}";
// How a container's own run ended: "Error, exit code 1".
const REASON_ENDED_WITH_CODE: &str = "{{reason}}, exit code {{code}}";
const REASON_CANNOT_BE_SCHEDULED: &str = "Can't be scheduled";
const REASON_PENDING: &str = "Pending";
const REASON_EVICTED: &str = "Evicted";
const REASON_FAILED: &str = "Failed";
const REASON_UNKNOWN_STATE: &str = "State unknown";
const REASON_AVAILABLE_OF: &str = "{{available}} of {{desired}} available";
const REASON_READY_OF: &str = "{{ready}} of {{desired}} ready";
const REASON_READY_ON_NODES: &str = "Ready on {{ready}} of {{desired}} nodes";
const REASON_MISSCHEDULED: PluralForms = PluralForms {
    one: "Runs on {{count}} node it should not",
    other: "Runs on {{count}} nodes it should not",
};
const REASON_ROLLOUT_STUCK: &str = "Rollout stuck";
const REASON_WAITING_FOR_VOLUME: &str = "Waiting for a volume";
const REASON_VOLUME_LOST: &str = "Lost its volume";
const REASON_RECLAIM_FAILED: &str = "Reclaim failed";
const REASON_AT_MAXIMUM: PluralForms = PluralForms {
    one: "At its maximum of {{count}} replica",
    other: "At its maximum of {{count}} replicas",
};
const REASON_CANNOT_SCALE: &str = "Can't scale: {{reason}}";
const REASON_LAST_RUN_FAILED: &str = "Last run failed";
const REASON_ROLLOUT_FAILED: &str = "Rollout failed";
// Its controller cannot create its pods: a quota, an admission webhook.
const REASON_CANNOT_CREATE_PODS: &str = "Can't create pods: {{reason}}";

/// A count-dependent text's two English forms.
#[derive(Debug, Clone, Copy)]
struct PluralForms {
    one: &'static str,
    other: &'static str,
}

/// `NAMESPACE_DELETION_FAILURES`: why a namespace being deleted is still there,
/// by the condition the namespace controller sets when it fails.
fn namespace_deletion_failure(condition_type: &str) -> Option<&'static str> {
    match condition_type {
        "NamespaceDeletionDiscoveryFailure" => Some("Can't discover its resources"),
        "NamespaceDeletionGroupVersionParsingFailure" => Some("Can't read its resource types"),
        "NamespaceDeletionContentFailure" => Some("Can't delete its content"),
        _ => None,
    }
}

/// `NAMESPACE_DELETION_WAITS`: what a namespace being deleted still waits for.
fn namespace_deletion_wait(condition_type: &str) -> Option<&'static str> {
    match condition_type {
        "NamespaceContentRemaining" => Some("Resources remain"),
        "NamespaceFinalizersRemaining" => Some("Finalizers remain"),
        _ => None,
    }
}

// The namespace controller's own finalizer: every namespace carries it.
const NAMESPACE_CONTROLLER_FINALIZER: &str = "kubernetes";

fn text(template: &str) -> HealthText {
    HealthText::new(template)
}

fn as_written(reason: &str) -> HealthText {
    HealthText::as_written(reason)
}

fn plural(forms: PluralForms, count: f64) -> HealthText {
    HealthText::plural(forms.one, forms.other, count)
}

// ---------------------------------------------------------------------------
// Reading rows, as JavaScript reads them.
// ---------------------------------------------------------------------------

type Object = Map<String, Value>;

/// `asObject`: the value when it is an object (not a list), else nothing.
fn as_object(value: Option<&Value>) -> Option<&Object> {
    value.and_then(Value::as_object)
}

fn field<'a>(source: Option<&'a Object>, key: &str) -> Option<&'a Value> {
    source.and_then(|source| source.get(key))
}

/// `asArray`: a list's objects (and lists, which JavaScript takes for objects).
fn as_array(value: Option<&Value>) -> Vec<&Value> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter(|item| item.is_object() || item.is_array())
            .collect(),
        _ => Vec::new(),
    }
}

/// `readString`: a text, trimmed; `""` for anything else.
fn read_string<'a>(source: Option<&'a Object>, key: &str) -> &'a str {
    match field(source, key) {
        Some(Value::String(value)) => trim(value),
        _ => "",
    }
}

/// `readNumber`: `Number(value)` when finite; nothing for a missing value, `null`
/// or `""`.
fn read_number(source: Option<&Object>, key: &str) -> Option<f64> {
    let value = field(source, key)?;
    if value.is_null() || value.as_str() == Some("") {
        return None;
    }
    Some(value_to_number(value)).filter(|number| number.is_finite())
}

/// `readBoolean`: `true`, or the text `"true"`.
fn read_boolean(source: Option<&Object>, key: &str) -> bool {
    match field(source, key) {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(value)) => value == "true",
        _ => false,
    }
}

/// `readStrings`: a list of names, blanks and anything else left out.
fn read_strings<'a>(source: Option<&'a Object>, key: &str) -> Vec<&'a str> {
    match field(source, key) {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(trim)
            .filter(|item| !item.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

fn ms(time: DateTime<Utc>) -> i64 {
    time.timestamp_millis()
}

/// The text, or nothing when it is empty (`text || undefined`).
fn non_empty(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_string())
}

/// The first text that is not empty (`a || b || undefined`).
fn first_non_empty(texts: &[&str]) -> Option<String> {
    texts
        .iter()
        .find(|text| !text.is_empty())
        .map(|text| text.to_string())
}

/// `a || b` of two messages that may be missing.
fn either_message(first: Option<String>, second: Option<String>) -> Option<String> {
    first.filter(|message| !message.is_empty()).or(second)
}

/// `sinceOf`: the first time Kubernetes recorded, or nothing.
fn since_of(times: &[Option<i64>]) -> Option<i64> {
    times.iter().flatten().next().copied()
}

#[derive(Debug, Clone, Copy)]
struct Condition<'a> {
    condition_type: &'a str,
    status: &'a str,
    reason: &'a str,
    message: &'a str,
    last_transition_time: Option<i64>,
}

fn read_conditions(status: Option<&Object>) -> Vec<Condition<'_>> {
    as_array(field(status, "conditions"))
        .into_iter()
        .map(|condition| {
            let condition = condition.as_object();
            Condition {
                condition_type: read_string(condition, "type"),
                status: read_string(condition, "status"),
                reason: read_string(condition, "reason"),
                message: read_string(condition, "message"),
                last_transition_time: value_to_time(field(condition, "lastTransitionTime")),
            }
        })
        .collect()
}

/// `findCondition`: the first condition of the type.
fn find_condition<'a>(conditions: &[Condition<'a>], condition_type: &str) -> Option<Condition<'a>> {
    conditions
        .iter()
        .find(|condition| condition.condition_type == condition_type)
        .copied()
}

#[derive(Debug, Clone, Copy)]
struct ContainerStatus<'a> {
    name: &'a str,
    ready: bool,
    state: &'a str,
    reason: &'a str,
    message: &'a str,
    // The current state's exit code, while it is terminated.
    exit_code: Option<f64>,
    last_termination_reason: &'a str,
    last_termination_exit_code: Option<f64>,
    last_terminated_at: Option<i64>,
    restart_count: f64,
}

fn read_container_statuses<'a>(status: Option<&'a Object>, key: &str) -> Vec<ContainerStatus<'a>> {
    as_array(field(status, key))
        .into_iter()
        .map(|container| {
            let container = container.as_object();
            let restart_count = read_number(container, "restartCount").unwrap_or(0.0);
            ContainerStatus {
                name: read_string(container, "name"),
                ready: read_boolean(container, "ready"),
                state: read_string(container, "state"),
                reason: read_string(container, "reason"),
                message: read_string(container, "message"),
                exit_code: read_number(container, "exitCode"),
                last_termination_reason: read_string(container, "lastTerminationReason"),
                last_termination_exit_code: read_number(container, "lastTerminationExitCode"),
                last_terminated_at: value_to_time(field(container, "lastTerminatedAt")),
                // Math.max(0, ...): never below nothing, and -0 is 0.
                restart_count: if restart_count > 0.0 {
                    restart_count
                } else {
                    0.0
                },
            }
        })
        .collect()
}

/// `notReadySinceOf`: since when a pod has not been ready, by its Ready condition's
/// last change while it is not True, else its ContainersReady condition's.
fn not_ready_since_of(conditions: &[Condition<'_>]) -> Option<i64> {
    ["Ready", "ContainersReady"]
        .iter()
        .find_map(|condition_type| {
            find_condition(conditions, condition_type)
                .filter(|condition| condition.status != "True")
                .and_then(|condition| condition.last_transition_time)
        })
}

/// `KUBERNETES_FAILING_WAIT_REASONS`: waits that mean a container cannot run as it
/// is. A container waiting in ContainerCreating or PodInitializing is starting.
pub const KUBERNETES_FAILING_WAIT_REASONS: [&str; 11] = [
    "CrashLoopBackOff",
    "ImagePullBackOff",
    "ErrImagePull",
    "ErrImageNeverPull",
    "InvalidImageName",
    "CreateContainerConfigError",
    "CreateContainerError",
    "RunContainerError",
    "ContainerCannotRun",
    "PreStartHookError",
    "PostStartHookError",
];

/// Whether a container waiting for `reason` cannot run as it is.
pub fn is_failing_wait_reason(reason: &str) -> bool {
    KUBERNETES_FAILING_WAIT_REASONS.contains(&reason)
}

// ---------------------------------------------------------------------------
// Owners
// ---------------------------------------------------------------------------

/// `KubernetesObjectRef`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct ObjectRef {
    /// `kind`.
    pub kind: String,
    /// `namespace`.
    pub namespace: String,
    /// `name`.
    pub name: String,
}

/// An owner, as `metadata.ownerReferences` names it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct Owner {
    /// `kind`.
    pub kind: String,
    /// `name`.
    pub name: String,
}

/// `getKubernetesOwners`: the object's owners, from the stored `{items}` wrapper or
/// a bare list; those without a kind or a name left out.
pub fn owners(owner_references: Option<&Value>) -> Vec<Owner> {
    let items = match owner_references {
        Some(list @ Value::Array(_)) => as_array(Some(list)),
        other => as_array(field(as_object(other), "items")),
    };
    items
        .into_iter()
        .map(|owner| {
            let owner = owner.as_object();
            Owner {
                kind: read_string(owner, "kind").to_string(),
                name: read_string(owner, "name").to_string(),
            }
        })
        .filter(|owner| !owner.kind.is_empty() && !owner.name.is_empty())
        .collect()
}

/// `getDeploymentNameFromReplicaSet`: the Deployment a ReplicaSet belongs to.
/// Kubernetes names a ReplicaSet `<deployment>-<pod-template-hash>`, and the pod
/// carries the hash as a label; without it, the hash is the last dash-separated
/// part, when it looks like one (`/-[a-z0-9]{5,10}$/`).
pub fn deployment_name_from_replica_set(
    replica_set: &str,
    pod_template_hash: Option<&str>,
) -> String {
    if let Some(hash) = pod_template_hash.filter(|hash| !hash.is_empty()) {
        if let Some(name) = replica_set
            .strip_suffix(hash)
            .and_then(|rest| rest.strip_suffix('-'))
        {
            return name.to_string();
        }
    }
    if let Some((name, hash)) = replica_set.rsplit_once('-') {
        let looks_like_hash = (5..=10).contains(&hash.len())
            && hash
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
        if looks_like_hash {
            return name.to_string();
        }
    }
    replica_set.to_string()
}

/// `getDeploymentConfigNameFromReplicationController`: the DeploymentConfig a
/// ReplicationController belongs to. OpenShift labels the pods with the config's
/// name, and names the controller `<deploymentconfig>-<version>`.
pub fn deployment_config_name_from_replication_controller(
    replication_controller: &str,
    labels: Option<&Value>,
) -> String {
    let labels = as_object(labels);
    let labelled = [
        read_string(labels, "openshift.io/deployment-config.name"),
        read_string(labels, "deploymentconfig"),
    ]
    .into_iter()
    .find(|name| !name.is_empty());
    if let Some(name) = labelled {
        return name.to_string();
    }
    if let Some((name, version)) = replication_controller.rsplit_once('-') {
        if !version.is_empty() && version.bytes().all(|byte| byte.is_ascii_digit()) {
            return name.to_string();
        }
    }
    replication_controller.to_string()
}

/// `getKubernetesPodWorkload`: the workload a pod belongs to, the one whose page a
/// reader opens for it: a ReplicaSet's Deployment, a ReplicationController's
/// DeploymentConfig, a StatefulSet, a DaemonSet or a Job. `None` for a pod nothing
/// owns, and for a node's static pods.
pub fn pod_workload(row: &HealthRow) -> Option<ObjectRef> {
    let namespace = row.namespace_key.as_deref().unwrap_or("");
    let labels = as_object(row.labels.as_ref());
    for owner in owners(row.owner_references.as_ref()) {
        let reference = |kind: &str, name: String| ObjectRef {
            kind: kind.to_string(),
            namespace: namespace.to_string(),
            name,
        };
        match owner.kind.as_str() {
            "ReplicaSet" => {
                let hash = read_string(labels, "pod-template-hash");
                return Some(reference(
                    "Deployment",
                    deployment_name_from_replica_set(&owner.name, Some(hash)),
                ));
            }
            "ReplicationController" => {
                return Some(reference(
                    "DeploymentConfig",
                    deployment_config_name_from_replication_controller(
                        &owner.name,
                        row.labels.as_ref(),
                    ),
                ));
            }
            "StatefulSet" | "DaemonSet" | "Job" => {
                return Some(reference(&owner.kind, owner.name.clone()));
            }
            _ => {}
        }
    }
    None
}

/// `getKubernetesJobCronJob`: the CronJob that created a Job, if one did.
pub fn job_cron_job(row: &HealthRow) -> Option<ObjectRef> {
    owners(row.owner_references.as_ref())
        .into_iter()
        .find(|owner| owner.kind == "CronJob")
        .map(|owner| ObjectRef {
            kind: "CronJob".to_string(),
            namespace: row.namespace_key.clone().unwrap_or_default(),
            name: owner.name,
        })
}

// ---------------------------------------------------------------------------
// The rules, kind by kind
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct Clock {
    observed_at: i64,
    // How old the object was when it was observed; None when unknown (Infinity).
    age: Option<i64>,
}

impl Clock {
    /// `clock.age < KUBERNETES_HEALTH_GRACE_MS`: young enough to be still starting.
    fn is_starting(self) -> bool {
        self.age.is_some_and(|age| age < KUBERNETES_HEALTH_GRACE_MS)
    }

    /// When the object was created, when that is known.
    fn created_at(self) -> Option<i64> {
        self.age.map(|age| self.observed_at - age)
    }
}

/// `clockOf`: the row's `lastSeenAt`, else `now`, and its age then.
fn clock_of(row: &HealthRow, now: DateTime<Utc>) -> Clock {
    let observed_at = ms(row.last_seen_at.unwrap_or(now));
    Clock {
        observed_at,
        age: row
            .resource_creation_timestamp
            .map(|created_at| observed_at - ms(created_at)),
    }
}

fn healthy(status: HealthText, tone: Tone) -> HealthAssessment {
    HealthAssessment {
        severity: None,
        status,
        tone,
        reasons: Vec::new(),
        message: None,
        since: None,
        container: None,
    }
}

/// `worse`: the worse of two severities.
fn worse(a: Option<Severity>, b: Option<Severity>) -> Option<Severity> {
    if a == Some(Severity::Critical) || b == Some(Severity::Critical) {
        Some(Severity::Critical)
    } else {
        a.or(b)
    }
}

fn severity_rank(severity: Option<Severity>) -> u8 {
    match severity {
        Some(Severity::Critical) => 2,
        Some(Severity::Warning) => 1,
        None => 0,
    }
}

/// `withStorage`: an object's verdict with its disk's. The disk leads when it is
/// the worse (a Ready node almost out of disk reads "Disk almost full"), and
/// otherwise adds its reasons after the object's own.
fn with_storage(assessment: HealthAssessment, storage: Option<StorageVerdict>) -> HealthAssessment {
    let Some(storage) = storage else {
        return assessment;
    };
    let severity = if storage.level == StorageUsageLevel::Critical {
        Severity::Critical
    } else {
        Severity::Warning
    };
    if severity_rank(Some(severity)) > severity_rank(assessment.severity) {
        let mut reasons = storage.reasons;
        reasons.extend(assessment.reasons);
        return HealthAssessment {
            severity: Some(severity),
            status: storage.status,
            tone: if severity == Severity::Critical {
                Tone::Danger
            } else {
                Tone::Warning
            },
            reasons,
            ..assessment
        };
    }
    let mut reasons = assessment.reasons;
    reasons.extend(storage.reasons);
    HealthAssessment {
        reasons,
        ..assessment
    }
}

/// `getKubernetesLastRestartReason`: how a container's previous run ended, as a
/// list says it under its state ("Last restart: Error, exit code 2"). An OOM
/// kill's code and a clean exit's add nothing to the word.
pub fn last_restart_reason(reason: &str, exit_code: Option<f64>) -> HealthText {
    match exit_code {
        Some(code) if reason != "OOMKilled" && code != 0.0 => HealthText::with_values(
            REASON_LAST_RESTART_WITH_CODE,
            [
                ("reason", reason.to_string()),
                ("code", number_to_string(code)),
            ],
        ),
        _ => HealthText::with_values(REASON_LAST_RESTART, [("reason", reason.to_string())]),
    }
}

fn last_restart_of(container: &ContainerStatus<'_>) -> HealthText {
    last_restart_reason(
        container.last_termination_reason,
        container.last_termination_exit_code,
    )
}

/// `endedReason`: how a container's own run ended, in Kubernetes' word with its
/// exit code when that says more ("Error, exit code 1").
fn ended_reason(word: &str, exit_code: Option<f64>) -> HealthText {
    match exit_code {
        Some(code) if code != 0.0 && !word.ends_with("OOMKilled") => HealthText::with_values(
            REASON_ENDED_WITH_CODE,
            [
                ("reason", word.to_string()),
                ("code", number_to_string(code)),
            ],
        ),
        _ => as_written(word),
    }
}

/// A container that ended for a reason other than completing its work.
fn ended_badly(container: &ContainerStatus<'_>) -> bool {
    container.state == "terminated"
        && !container.reason.is_empty()
        && container.reason != "Completed"
}

/// The pod's phase: the column, else its status's.
fn pod_phase<'a>(row: &'a HealthRow, status: Option<&'a Object>) -> &'a str {
    match row.phase.as_deref() {
        Some(phase) if !phase.is_empty() => phase,
        _ => read_string(status, "phase"),
    }
}

/// `assessKubernetesPod`.
pub fn assess_pod(row: &HealthRow, now: DateTime<Utc>) -> HealthAssessment {
    let clock = clock_of(row, now);
    let status = as_object(row.status.as_ref());
    let phase = pod_phase(row, status);
    let containers = read_container_statuses(status, "containerStatuses");
    let init_containers = read_container_statuses(status, "initContainerStatuses");
    let conditions = read_conditions(status);
    let pod_reason = read_string(status, "reason");
    let pod_message = read_string(status, "message");
    let workload = pod_workload(row);
    let created_at = row.resource_creation_timestamp.map(ms);

    if phase == "Succeeded" {
        return healthy(text(STATUS_COMPLETED), Tone::Neutral);
    }

    // A container that cannot run says the most: why the pod is broken, in
    // Kubernetes' own word, and how its previous run ended.
    let failing_init = init_containers.iter().find(|container| {
        (container.state == "waiting" && is_failing_wait_reason(container.reason))
            || ended_badly(container)
    });
    let failing = containers
        .iter()
        .find(|container| container.state == "waiting" && is_failing_wait_reason(container.reason));

    if phase != "Failed" {
        if let Some(container) = failing.or(failing_init) {
            let word = if failing.is_some() {
                container.reason.to_string()
            } else {
                format!("Init:{}", container.reason)
            };
            // A failed init container ended rather than waits: say how.
            let mut reasons = vec![if container.state == "terminated" {
                ended_reason(&word, container.exit_code)
            } else {
                as_written(&word)
            }];
            if !container.last_termination_reason.is_empty() {
                reasons.push(last_restart_of(container));
            }
            return HealthAssessment {
                severity: Some(Severity::Critical),
                status: as_written(&word),
                tone: Tone::Danger,
                reasons,
                message: non_empty(container.message),
                // Since it stopped being ready, else since its last run ended,
                // else since it was created.
                since: since_of(&[
                    not_ready_since_of(&conditions),
                    container.last_terminated_at,
                    created_at,
                ]),
                container: non_empty(container.name),
            };
        }
    }

    if phase == "Failed" {
        let evicted = pod_reason == "Evicted";
        // When it failed: its Ready condition turned False then, and a
        // container's last run ended then. A pod whose controller replaced it
        // long ago is history; a Job's pods are the Job's.
        let ready = find_condition(&conditions, "Ready");
        let failed_at = ready
            .and_then(|ready| ready.last_transition_time)
            .or_else(|| {
                containers
                    .iter()
                    .filter_map(|container| container.last_terminated_at)
                    .max()
            });
        let is_recent =
            failed_at.is_some_and(|at| clock.observed_at - at <= KUBERNETES_HEALTH_RECENT_MS);
        let failed_container = containers.iter().find(|container| ended_badly(container));
        let mut reasons = vec![text(if evicted {
            REASON_EVICTED
        } else {
            REASON_FAILED
        })];
        if let (false, Some(failed)) = (evicted, failed_container) {
            reasons.push(ended_reason(failed.reason, failed.exit_code));
        }
        let is_jobs = workload
            .as_ref()
            .is_some_and(|workload| workload.kind == "Job");
        let severity = (is_recent && !is_jobs).then_some(Severity::Warning);
        return HealthAssessment {
            severity,
            status: text(if evicted {
                STATUS_EVICTED
            } else {
                STATUS_FAILED
            }),
            // As Needs attention colours it: to look at, or history.
            tone: if severity.is_some() {
                Tone::Warning
            } else {
                Tone::Neutral
            },
            reasons,
            message: first_non_empty(&[
                pod_message,
                failed_container.map_or("", |container| container.message),
            ]),
            since: failed_at,
            container: failed_container.and_then(|container| non_empty(container.name)),
        };
    }

    if phase == "Pending" {
        let scheduled = find_condition(&conditions, "PodScheduled");
        let unschedulable = scheduled.is_some_and(|scheduled| {
            scheduled.status == "False" && scheduled.reason == "Unschedulable"
        });
        let waiting = init_containers
            .iter()
            .chain(containers.iter())
            .find(|container| container.state == "waiting" && !container.reason.is_empty());
        let still_starting = clock.is_starting();
        let reasons = if unschedulable {
            vec![text(REASON_CANNOT_BE_SCHEDULED)]
        } else if let Some(waiting) = waiting {
            vec![as_written(waiting.reason)]
        } else {
            vec![text(REASON_PENDING)]
        };
        let own_message = if unschedulable {
            scheduled.map_or("", |scheduled| scheduled.message)
        } else {
            waiting.map_or("", |waiting| waiting.message)
        };
        return HealthAssessment {
            severity: (!still_starting).then_some(Severity::Warning),
            status: text(STATUS_PENDING),
            tone: Tone::Warning,
            reasons: if still_starting { Vec::new() } else { reasons },
            message: first_non_empty(&[own_message, pod_message]),
            // Pending since the scheduler gave up on it, else since it was made.
            since: since_of(&[
                if unschedulable {
                    scheduled.and_then(|scheduled| scheduled.last_transition_time)
                } else {
                    None
                },
                created_at,
            ]),
            container: waiting.and_then(|waiting| non_empty(waiting.name)),
        };
    }

    if phase == "Running" {
        let not_ready: Vec<&ContainerStatus<'_>> = containers
            .iter()
            .filter(|container| !container.ready)
            .collect();
        let ready = find_condition(&conditions, "Ready");
        let not_ready_since = match ready {
            Some(ready) if ready.status != "True" => {
                ready.last_transition_time.or_else(|| clock.created_at())
            }
            _ => None,
        };
        let not_ready_long = !not_ready.is_empty()
            && match not_ready_since {
                None => !clock.is_starting(),
                Some(since) => clock.observed_at - since >= KUBERNETES_HEALTH_GRACE_MS,
            };

        // A container that died just now and is being restarted.
        let just_ended = containers.iter().find(|container| ended_badly(container));
        // A container the kernel killed for its memory limit within the hour.
        let oom_killed = containers.iter().find(|container| {
            container.last_termination_reason == "OOMKilled"
                && container
                    .last_terminated_at
                    .is_some_and(|at| clock.observed_at - at <= KUBERNETES_HEALTH_RECENT_MS)
        });

        let mut reasons = Vec::new();
        if let Some(ended) = just_ended {
            reasons.push(ended_reason(ended.reason, ended.exit_code));
        } else if not_ready_long {
            reasons.push(text(REASON_NOT_READY));
        }
        if let Some(killed) = oom_killed {
            reasons.push(last_restart_of(killed));
        }

        if !reasons.is_empty() {
            let status = match just_ended {
                Some(ended) => as_written(ended.reason),
                None if !not_ready.is_empty() => text(STATUS_NOT_READY),
                None => text(STATUS_RUNNING),
            };
            let about = just_ended
                .or(if not_ready_long {
                    not_ready.first().copied()
                } else {
                    None
                })
                .or(oom_killed);
            return HealthAssessment {
                severity: Some(Severity::Warning),
                status,
                tone: if just_ended.is_some() || !not_ready.is_empty() {
                    Tone::Warning
                } else {
                    Tone::Positive
                },
                reasons,
                message: first_non_empty(&[
                    just_ended.map_or("", |ended| ended.message),
                    if not_ready_long {
                        ready.map_or("", |ready| ready.message)
                    } else {
                        ""
                    },
                ]),
                since: if just_ended.is_some() || not_ready_long {
                    not_ready_since
                } else {
                    oom_killed.and_then(|killed| killed.last_terminated_at)
                },
                container: about.and_then(|container| non_empty(container.name)),
            };
        }

        return if not_ready.is_empty() {
            healthy(text(STATUS_RUNNING), Tone::Positive)
        } else {
            healthy(text(STATUS_NOT_READY), Tone::Warning)
        };
    }

    if phase == "Unknown" {
        return HealthAssessment {
            severity: Some(Severity::Warning),
            status: text(STATUS_UNKNOWN),
            tone: Tone::Warning,
            reasons: vec![text(REASON_UNKNOWN_STATE)],
            message: non_empty(pod_message),
            since: not_ready_since_of(&conditions),
            container: None,
        };
    }

    healthy(text(STATUS_NO_DATA), Tone::Neutral)
}

/// `assessKubernetesContainer`: one container of a pod, for its own page - its
/// waiting or terminated reason in Kubernetes' own word, its exit code, how its
/// last run ended and since when, and its restarts. `is_init` is whether the page
/// knows it for an init container (`None`: the main containers are looked in
/// first). `None` when the pod does not report the container.
pub fn assess_container(
    row: &HealthRow,
    name: &str,
    is_init: Option<bool>,
    now: DateTime<Utc>,
) -> Option<ContainerAssessment> {
    let status = as_object(row.status.as_ref());
    let named = |key: &str| {
        read_container_statuses(status, key)
            .into_iter()
            .find(|candidate| candidate.name == name)
    };
    let from_init = if is_init == Some(false) {
        None
    } else {
        named("initContainerStatuses")
    };
    let from_main = if is_init == Some(true) {
        None
    } else {
        named("containerStatuses")
    };
    let (found, found_in_init) = match (is_init, from_main, from_init) {
        (Some(true), _, init) => (init?, true),
        (_, Some(main), _) => (main, false),
        (_, None, init) => (init?, true),
    };

    let clock = clock_of(row, now);
    let conditions = read_conditions(status);
    let created_at = row.resource_creation_timestamp.map(ms);

    let last_termination = (!found.last_termination_reason.is_empty()).then(|| LastTermination {
        reason: found.last_termination_reason.to_string(),
        exit_code: found.last_termination_exit_code,
        at: found.last_terminated_at,
    });
    let base = |severity: Option<Severity>,
                status: HealthText,
                tone: Tone,
                reasons: Vec<HealthText>,
                message: Option<String>,
                since: Option<i64>| ContainerAssessment {
        container: found.name.to_string(),
        is_init: found_in_init,
        restarts: found.restart_count,
        ready: found.ready,
        state: found.state.to_string(),
        exit_code: found.exit_code,
        last_termination: last_termination.clone(),
        severity,
        status,
        tone,
        reasons,
        message,
        since,
    };

    // A run that ended in the last hour for its memory says so.
    let is_recent_oom_kill = found.last_termination_reason == "OOMKilled"
        && found
            .last_terminated_at
            .is_some_and(|at| clock.observed_at - at <= KUBERNETES_HEALTH_RECENT_MS);

    if found.state == "waiting" && is_failing_wait_reason(found.reason) {
        let mut reasons = vec![as_written(found.reason)];
        if !found.last_termination_reason.is_empty() {
            reasons.push(last_restart_of(&found));
        }
        return Some(base(
            Some(Severity::Critical),
            as_written(found.reason),
            Tone::Danger,
            reasons,
            non_empty(found.message),
            since_of(&[
                not_ready_since_of(&conditions),
                found.last_terminated_at,
                created_at,
            ]),
        ));
    }

    if found.state == "waiting" {
        // ContainerCreating, PodInitializing: starting, in Kubernetes' word.
        let status = if found.reason.is_empty() {
            text(STATUS_PENDING)
        } else {
            as_written(found.reason)
        };
        return Some(base(
            None,
            status,
            Tone::Warning,
            Vec::new(),
            non_empty(found.message),
            None,
        ));
    }

    if found.state == "terminated" {
        if found.reason.is_empty() || found.reason == "Completed" {
            return Some(base(
                None,
                text(STATUS_COMPLETED),
                Tone::Neutral,
                Vec::new(),
                None,
                None,
            ));
        }
        let ended = ended_reason(found.reason, found.exit_code);
        return Some(base(
            Some(Severity::Warning),
            ended.clone(),
            Tone::Danger,
            vec![ended],
            non_empty(found.message),
            not_ready_since_of(&conditions),
        ));
    }

    if !found.ready {
        let ready = find_condition(&conditions, "Ready");
        let not_ready_since = not_ready_since_of(&conditions);
        let is_long = match not_ready_since {
            None => !clock.is_starting(),
            Some(since) => clock.observed_at - since >= KUBERNETES_HEALTH_GRACE_MS,
        };
        let mut reasons = if is_long {
            vec![text(REASON_NOT_READY)]
        } else {
            Vec::new()
        };
        if is_recent_oom_kill {
            reasons.push(last_restart_of(&found));
        }
        let severity = (!reasons.is_empty()).then_some(Severity::Warning);
        return Some(base(
            severity,
            text(STATUS_NOT_READY),
            Tone::Warning,
            reasons,
            if is_long {
                ready.and_then(|ready| non_empty(ready.message))
            } else {
                None
            },
            if is_long { not_ready_since } else { None },
        ));
    }

    if is_recent_oom_kill {
        return Some(base(
            Some(Severity::Warning),
            text(STATUS_RUNNING),
            Tone::Positive,
            vec![last_restart_of(&found)],
            None,
            found.last_terminated_at,
        ));
    }

    Some(base(
        None,
        text(STATUS_RUNNING),
        Tone::Positive,
        Vec::new(),
        None,
        None,
    ))
}

/// `assessKubernetesNode`: its conditions and, from a fresh reading, its disks.
pub fn assess_node(row: &HealthRow, now: DateTime<Utc>) -> HealthAssessment {
    with_storage(
        assess_node_state(row),
        assess_kubernetes_node_storage(
            row.kind.as_deref(),
            &row.storage,
            clock_of(row, now).observed_at,
        ),
    )
}

/// What a node's conditions say about it: ready, reachable, under pressure.
fn assess_node_state(row: &HealthRow) -> HealthAssessment {
    let status = as_object(row.status.as_ref());
    let spec = as_object(row.spec.as_ref());
    let conditions = read_conditions(status);
    let ready = find_condition(&conditions, "Ready");
    let network = find_condition(&conditions, "NetworkUnavailable");
    let is_cordoned = read_boolean(spec, "unschedulable");
    let network_unavailable = network.is_some_and(|network| network.status == "True");

    let not_ready =
        row.is_ready == Some(false) || ready.is_some_and(|ready| ready.status != "True");

    if not_ready {
        // Unknown is a node that stopped talking to the API server: crashed,
        // powered off or cut off, which Kubernetes taints unreachable. False is a
        // kubelet that says it is unwell.
        let is_unreachable = ready.is_some_and(|ready| ready.status == "Unknown");
        let mut reasons = vec![text(if is_unreachable {
            REASON_UNREACHABLE
        } else {
            REASON_NOT_READY
        })];
        if network_unavailable {
            reasons.push(text(REASON_NETWORK_UNAVAILABLE));
        }
        return HealthAssessment {
            severity: Some(Severity::Critical),
            status: text(if is_unreachable {
                STATUS_UNREACHABLE
            } else {
                STATUS_NOT_READY
            }),
            tone: Tone::Danger,
            reasons,
            message: ready.and_then(|ready| non_empty(ready.message)),
            since: ready.and_then(|ready| ready.last_transition_time),
            container: None,
        };
    }

    if let Some(network) = network.filter(|_| network_unavailable) {
        return HealthAssessment {
            severity: Some(Severity::Critical),
            status: text(REASON_NETWORK_UNAVAILABLE),
            tone: Tone::Danger,
            reasons: vec![text(REASON_NETWORK_UNAVAILABLE)],
            message: non_empty(network.message),
            since: network.last_transition_time,
            container: None,
        };
    }

    let pressures: Vec<(&str, &str)> = [
        (
            REASON_MEMORY_PRESSURE,
            "MemoryPressure",
            row.has_memory_pressure,
        ),
        (REASON_DISK_PRESSURE, "DiskPressure", row.has_disk_pressure),
        (REASON_PID_PRESSURE, "PIDPressure", row.has_pid_pressure),
    ]
    .into_iter()
    .filter(|(_, condition_type, flag)| {
        *flag == Some(true)
            || find_condition(&conditions, condition_type)
                .is_some_and(|condition| condition.status == "True")
    })
    .map(|(word, condition_type, _)| (word, condition_type))
    .collect();

    if let Some((word, condition_type)) = pressures.first().copied() {
        let condition = find_condition(&conditions, condition_type);
        return HealthAssessment {
            severity: Some(Severity::Warning),
            status: text(word),
            tone: Tone::Warning,
            reasons: pressures.iter().map(|(word, _)| text(word)).collect(),
            message: condition.and_then(|condition| non_empty(condition.message)),
            since: condition.and_then(|condition| condition.last_transition_time),
            container: None,
        };
    }

    if is_cordoned {
        return healthy(text(STATUS_SCHEDULING_DISABLED), Tone::Neutral);
    }

    if row.is_ready == Some(true) || ready.is_some_and(|ready| ready.status == "True") {
        return healthy(text(STATUS_READY), Tone::Positive);
    }

    healthy(text(STATUS_NO_DATA), Tone::Neutral)
}

/// `replicaFailureOf`: its controller could not create its pods (a ReplicaFailure
/// condition, as a Deployment and a DeploymentConfig report it).
fn replica_failure_of<'a>(conditions: &[Condition<'a>]) -> Option<Condition<'a>> {
    conditions
        .iter()
        .find(|condition| {
            condition.condition_type == "ReplicaFailure" && condition.status == "True"
        })
        .copied()
}

fn cannot_create_pods(failure: &Condition<'_>) -> HealthText {
    let reason = if failure.reason.is_empty() {
        failure.condition_type
    } else {
        failure.reason
    };
    HealthText::with_values(REASON_CANNOT_CREATE_PODS, [("reason", reason.to_string())])
}

/// `withReplicaFailure`: a shortfall's verdict with the reason its pods are
/// missing, when the controller says it could not create them.
fn with_replica_failure(
    assessment: HealthAssessment,
    failure: Option<Condition<'_>>,
) -> HealthAssessment {
    let Some(failure) = failure.filter(|_| assessment.severity.is_some()) else {
        return assessment;
    };
    let mut reasons = assessment.reasons;
    reasons.push(cannot_create_pods(&failure));
    HealthAssessment {
        reasons,
        message: either_message(assessment.message, non_empty(failure.message)),
        since: assessment.since.or(failure.last_transition_time),
        ..assessment
    }
}

/// `assessReplicaShortfall`: replicas short of the ones wanted. All of them gone is
/// critical once the workload has had time to start; some of them, a warning -
/// unless a rollout under way explains it.
fn assess_replica_shortfall(
    have: f64,
    want: f64,
    clock: Clock,
    is_rolling_out: bool,
    shortfall: HealthText,
    healthy_status: HealthText,
) -> HealthAssessment {
    if have >= want {
        return healthy(healthy_status, Tone::Positive);
    }
    let still_starting = clock.is_starting();
    if have <= 0.0 && !still_starting {
        return HealthAssessment {
            severity: Some(Severity::Critical),
            status: shortfall.clone(),
            tone: Tone::Danger,
            reasons: vec![shortfall],
            message: None,
            since: None,
            container: None,
        };
    }
    if is_rolling_out || still_starting {
        return healthy(text(STATUS_ROLLING_OUT), Tone::Neutral);
    }
    HealthAssessment {
        severity: Some(Severity::Warning),
        status: shortfall.clone(),
        tone: Tone::Warning,
        reasons: vec![shortfall],
        message: None,
        since: None,
        container: None,
    }
}

fn available_of(available: f64, desired: f64) -> HealthText {
    HealthText::with_values(
        REASON_AVAILABLE_OF,
        [
            ("available", number_to_string(available)),
            ("desired", number_to_string(desired)),
        ],
    )
}

/// `assessKubernetesDeployment`.
pub fn assess_deployment(row: &HealthRow, now: DateTime<Utc>) -> HealthAssessment {
    let clock = clock_of(row, now);
    let spec = as_object(row.spec.as_ref());
    let status = as_object(row.status.as_ref());
    let desired = read_number(spec, "replicas");
    let available = read_number(status, "availableReplicas").unwrap_or(0.0);
    let conditions = read_conditions(status);
    let progressing = find_condition(&conditions, "Progressing");
    let replica_failure = replica_failure_of(&conditions);

    let Some(desired) = desired else {
        return healthy(text(STATUS_NO_DATA), Tone::Neutral);
    };

    // Past its progress deadline: Kubernetes itself gave up waiting.
    if let Some(progressing) = progressing.filter(|progressing| {
        progressing.status == "False" && progressing.reason == "ProgressDeadlineExceeded"
    }) {
        let mut reasons = vec![text(REASON_ROLLOUT_STUCK)];
        if available < desired {
            reasons.push(available_of(available, desired));
        }
        // Often why it is stuck: its new pods could not be created.
        if let Some(failure) = &replica_failure {
            reasons.push(cannot_create_pods(failure));
        }
        return HealthAssessment {
            severity: Some(Severity::Critical),
            status: text(STATUS_ROLLOUT_STUCK),
            tone: Tone::Danger,
            reasons,
            message: first_non_empty(&[
                progressing.message,
                replica_failure.map_or("", |failure| failure.message),
            ]),
            // When Kubernetes gave up on it.
            since: progressing.last_transition_time,
            container: None,
        };
    }

    if desired == 0.0 {
        return healthy(text(STATUS_SCALED_TO_ZERO), Tone::Neutral);
    }

    let is_paused = read_boolean(spec, "paused");
    // A new ReplicaSet is being rolled out until Kubernetes reports
    // NewReplicaSetAvailable; its deadline turns a stuck one critical.
    let is_rolling_out = progressing.is_some_and(|progressing| {
        progressing.status == "True" && progressing.reason == "ReplicaSetUpdated"
    });

    // Every replica available, the new ones still replacing the old: it is
    // rolling out, which "Available" would hide.
    if is_rolling_out && available >= desired {
        return healthy(text(STATUS_ROLLING_OUT), Tone::Neutral);
    }

    with_replica_failure(
        assess_replica_shortfall(
            available,
            desired,
            clock,
            is_rolling_out,
            available_of(available, desired),
            text(if is_paused {
                STATUS_PAUSED
            } else {
                STATUS_AVAILABLE
            }),
        ),
        replica_failure,
    )
}

/// `assessKubernetesStatefulSet`.
pub fn assess_stateful_set(row: &HealthRow, now: DateTime<Utc>) -> HealthAssessment {
    let clock = clock_of(row, now);
    let spec = as_object(row.spec.as_ref());
    let status = as_object(row.status.as_ref());
    let ready = read_number(status, "readyReplicas").unwrap_or(0.0);
    let current_revision = read_string(status, "currentRevision");
    let update_revision = read_string(status, "updateRevision");

    let Some(desired) = read_number(spec, "replicas") else {
        return healthy(text(STATUS_NO_DATA), Tone::Neutral);
    };
    if desired == 0.0 {
        return healthy(text(STATUS_SCALED_TO_ZERO), Tone::Neutral);
    }

    assess_replica_shortfall(
        ready,
        desired,
        clock,
        // An update replaces the pods one at a time, each briefly not ready.
        !current_revision.is_empty()
            && !update_revision.is_empty()
            && current_revision != update_revision,
        HealthText::with_values(
            REASON_READY_OF,
            [
                ("ready", number_to_string(ready)),
                ("desired", number_to_string(desired)),
            ],
        ),
        text(STATUS_READY),
    )
}

/// `assessKubernetesDaemonSet`.
pub fn assess_daemon_set(row: &HealthRow, now: DateTime<Utc>) -> HealthAssessment {
    let clock = clock_of(row, now);
    let status = as_object(row.status.as_ref());
    let desired = read_number(status, "desiredNumberScheduled").unwrap_or(0.0);
    let ready = read_number(status, "numberReady").unwrap_or(0.0);
    let misscheduled = read_number(status, "numberMisscheduled").unwrap_or(0.0);
    let updated = read_number(status, "updatedNumberScheduled");

    if desired == 0.0 {
        return if misscheduled > 0.0 {
            HealthAssessment {
                severity: Some(Severity::Warning),
                status: text(STATUS_NO_NODES),
                tone: Tone::Warning,
                reasons: vec![plural(REASON_MISSCHEDULED, misscheduled)],
                message: None,
                since: None,
                container: None,
            }
        } else {
            healthy(text(STATUS_NO_NODES), Tone::Neutral)
        };
    }

    let assessment = assess_replica_shortfall(
        ready,
        desired,
        clock,
        updated.is_some_and(|updated| updated < desired),
        HealthText::with_values(
            REASON_READY_ON_NODES,
            [
                ("ready", number_to_string(ready)),
                ("desired", number_to_string(desired)),
            ],
        ),
        text(STATUS_READY),
    );

    if misscheduled <= 0.0 {
        return assessment;
    }

    let mut reasons = assessment.reasons;
    reasons.push(plural(REASON_MISSCHEDULED, misscheduled));
    HealthAssessment {
        severity: worse(assessment.severity, Some(Severity::Warning)),
        tone: if assessment.tone == Tone::Danger {
            Tone::Danger
        } else {
            Tone::Warning
        },
        reasons,
        ..assessment
    }
}

/// `assessKubernetesJob`.
pub fn assess_job(row: &HealthRow) -> HealthAssessment {
    let status = as_object(row.status.as_ref());
    let conditions = read_conditions(status);
    let failed = conditions
        .iter()
        .find(|condition| condition.condition_type == "Failed" && condition.status == "True");

    if let Some(failed) = failed {
        let mut reasons = vec![text(REASON_FAILED)];
        if !failed.reason.is_empty() {
            reasons.push(as_written(failed.reason));
        }
        return HealthAssessment {
            severity: Some(Severity::Warning),
            status: text(STATUS_FAILED),
            tone: Tone::Warning,
            reasons,
            message: non_empty(failed.message),
            since: failed.last_transition_time,
            container: None,
        };
    }

    let complete = conditions
        .iter()
        .any(|condition| condition.condition_type == "Complete" && condition.status == "True");
    if complete {
        return healthy(text(STATUS_COMPLETED), Tone::Neutral);
    }

    if read_number(status, "active").unwrap_or(0.0) > 0.0 {
        return healthy(text(STATUS_RUNNING), Tone::Positive);
    }

    healthy(text(STATUS_PENDING), Tone::Neutral)
}

/// `assessKubernetesCronJob`: a CronJob on its own (see
/// [`assess_cron_job_with_runs`] for its newest run).
pub fn assess_cron_job(row: &HealthRow) -> HealthAssessment {
    let spec = as_object(row.spec.as_ref());
    let status = as_object(row.status.as_ref());
    if read_boolean(spec, "suspend") {
        return healthy(text(STATUS_SUSPENDED), Tone::Neutral);
    }
    if read_number(status, "activeCount").unwrap_or(0.0) > 0.0 {
        return healthy(text(STATUS_RUNNING), Tone::Positive);
    }
    healthy(text(STATUS_SCHEDULED), Tone::Positive)
}

/// `assessKubernetesVolumeClaim`: a bound claim is fine until its disk is nearly
/// full, by a reading a running pod reported lately.
pub fn assess_volume_claim(row: &HealthRow, now: DateTime<Utc>) -> HealthAssessment {
    let clock = clock_of(row, now);
    let phase = read_string(as_object(row.status.as_ref()), "phase");

    match phase {
        "Lost" => HealthAssessment {
            severity: Some(Severity::Critical),
            status: text(STATUS_LOST),
            tone: Tone::Danger,
            reasons: vec![text(REASON_VOLUME_LOST)],
            message: None,
            since: None,
            container: None,
        },
        "Pending" => {
            let still_starting = clock.is_starting();
            HealthAssessment {
                severity: (!still_starting).then_some(Severity::Warning),
                status: text(STATUS_PENDING),
                tone: Tone::Warning,
                reasons: if still_starting {
                    Vec::new()
                } else {
                    vec![text(REASON_WAITING_FOR_VOLUME)]
                },
                message: None,
                since: None,
                container: None,
            }
        }
        "Bound" => with_storage(
            healthy(text(STATUS_BOUND), Tone::Positive),
            assess_kubernetes_volume_claim_storage(
                row.kind.as_deref(),
                &row.storage,
                clock.observed_at,
            ),
        ),
        "" => healthy(text(STATUS_NO_DATA), Tone::Neutral),
        phase => healthy(as_written(phase), Tone::Neutral),
    }
}

/// `assessKubernetesVolume`.
pub fn assess_volume(row: &HealthRow) -> HealthAssessment {
    match read_string(as_object(row.status.as_ref()), "phase") {
        "Failed" => HealthAssessment {
            severity: Some(Severity::Critical),
            status: text(STATUS_FAILED),
            tone: Tone::Danger,
            reasons: vec![text(REASON_RECLAIM_FAILED)],
            message: None,
            since: None,
            container: None,
        },
        "Bound" => healthy(text(STATUS_BOUND), Tone::Positive),
        "Available" => healthy(text(STATUS_AVAILABLE), Tone::Positive),
        "Released" => healthy(text(STATUS_RELEASED), Tone::Neutral),
        "Pending" => healthy(text(STATUS_PENDING), Tone::Warning),
        "" => healthy(text(STATUS_NO_DATA), Tone::Neutral),
        phase => healthy(as_written(phase), Tone::Neutral),
    }
}

/// `assessKubernetesAutoscaler`: an autoscaler that cannot read its metrics or
/// change its target holds the replica count wherever it is.
pub fn assess_autoscaler(row: &HealthRow) -> HealthAssessment {
    let spec = as_object(row.spec.as_ref());
    let status = as_object(row.status.as_ref());
    let conditions = read_conditions(status);
    let min_replicas = read_number(spec, "minReplicas").unwrap_or(1.0);
    let max_replicas = read_number(spec, "maxReplicas");
    let current = read_number(status, "currentReplicas");

    let stuck = conditions.iter().find(|condition| {
        (condition.condition_type == "ScalingActive" || condition.condition_type == "AbleToScale")
            && condition.status == "False"
            // A target scaled to zero switches scaling off on purpose.
            && condition.reason != "ScalingDisabled"
    });

    if let Some(stuck) = stuck {
        let reason = if stuck.reason.is_empty() {
            stuck.condition_type
        } else {
            stuck.reason
        };
        return HealthAssessment {
            severity: Some(Severity::Warning),
            status: text(STATUS_CANNOT_SCALE),
            tone: Tone::Warning,
            reasons: vec![HealthText::with_values(
                REASON_CANNOT_SCALE,
                [("reason", reason.to_string())],
            )],
            message: non_empty(stuck.message),
            since: None,
            container: None,
        };
    }

    if let (Some(max_replicas), Some(current)) = (max_replicas, current) {
        if max_replicas > min_replicas && current >= max_replicas {
            return HealthAssessment {
                severity: Some(Severity::Warning),
                status: text(STATUS_AT_MAXIMUM),
                tone: Tone::Warning,
                reasons: vec![plural(REASON_AT_MAXIMUM, max_replicas)],
                message: find_condition(&conditions, "ScalingLimited")
                    .and_then(|condition| non_empty(condition.message)),
                since: None,
                container: None,
            };
        }
    }

    healthy(text(STATUS_ACTIVE), Tone::Positive)
}

/// `DEPLOYMENT_CONFIG_ROLLOUT_ENDED_ON_PURPOSE`: a DeploymentConfig's rollout
/// someone cancelled (`oc rollout cancel`) or paused. Neither is a failure.
fn deployment_config_rollout_ended_on_purpose(reason: &str) -> bool {
    matches!(reason, "RolloutCancelled" | "DeploymentConfigPaused")
}

/// `assessKubernetesDeploymentConfig`: an OpenShift DeploymentConfig, its rollout
/// as OpenShift's conditions say it, then its replicas.
pub fn assess_deployment_config(row: &HealthRow, now: DateTime<Utc>) -> HealthAssessment {
    let clock = clock_of(row, now);
    let spec = as_object(row.spec.as_ref());
    let status = as_object(row.status.as_ref());
    let desired = read_number(spec, "replicas").unwrap_or(0.0);
    let available = read_number(status, "availableReplicas").unwrap_or(0.0);
    let conditions = read_conditions(status);
    let progressing = find_condition(&conditions, "Progressing");
    let replica_failure = replica_failure_of(&conditions);
    let shortfall = available_of(available, desired);

    if read_boolean(spec, "paused") {
        return healthy(text(STATUS_PAUSED), Tone::Neutral);
    }

    if let Some(progressing) = progressing.filter(|progressing| {
        progressing.status == "False"
            && !progressing.reason.is_empty()
            && !deployment_config_rollout_ended_on_purpose(progressing.reason)
    }) {
        let is_past_deadline = progressing.reason == "ProgressDeadlineExceeded";
        let mut reasons = if is_past_deadline {
            vec![text(REASON_ROLLOUT_STUCK)]
        } else {
            vec![text(REASON_ROLLOUT_FAILED), as_written(progressing.reason)]
        };
        if desired > 0.0 && available < desired {
            reasons.push(shortfall);
        }
        if let Some(failure) = &replica_failure {
            reasons.push(cannot_create_pods(failure));
        }
        return HealthAssessment {
            severity: Some(Severity::Critical),
            status: text(if is_past_deadline {
                STATUS_ROLLOUT_STUCK
            } else {
                STATUS_ROLLOUT_FAILED
            }),
            tone: Tone::Danger,
            reasons,
            message: first_non_empty(&[
                progressing.message,
                replica_failure.map_or("", |failure| failure.message),
            ]),
            since: progressing.last_transition_time,
            container: None,
        };
    }

    if desired == 0.0 {
        return healthy(text(STATUS_SCALED_TO_ZERO), Tone::Neutral);
    }
    if available >= desired {
        return healthy(text(STATUS_AVAILABLE), Tone::Positive);
    }
    let has_had_time = !clock.is_starting();
    if available <= 0.0 && has_had_time {
        return with_replica_failure(
            HealthAssessment {
                severity: Some(Severity::Critical),
                status: shortfall.clone(),
                tone: Tone::Danger,
                reasons: vec![shortfall],
                message: None,
                since: None,
                container: None,
            },
            replica_failure,
        );
    }
    // Short, and its pods cannot be created: no rollout explains that.
    if replica_failure.is_some() && has_had_time {
        return with_replica_failure(
            HealthAssessment {
                severity: Some(Severity::Warning),
                status: shortfall.clone(),
                tone: Tone::Warning,
                reasons: vec![shortfall],
                message: None,
                since: None,
                container: None,
            },
            replica_failure,
        );
    }
    healthy(text(STATUS_ROLLING_OUT), Tone::Neutral)
}

/// `assessKubernetesNamespace`: Active, or Terminating while Kubernetes deletes
/// what is in it. One stuck says why, from the conditions the namespace controller
/// sets on it: it could not discover, read or delete its content (a failure, at
/// once), or resources or finalizers remain after the grace period. A finalizer an
/// operator put on the namespace itself holds it too.
pub fn assess_namespace(row: &HealthRow, now: DateTime<Utc>) -> HealthAssessment {
    let status = as_object(row.status.as_ref());
    let phase = read_string(status, "phase");

    if phase != "Terminating" {
        return healthy(
            if phase == "Active" || phase.is_empty() {
                text(STATUS_ACTIVE)
            } else {
                as_written(phase)
            },
            Tone::Positive,
        );
    }

    let clock = clock_of(row, now);
    let conditions = read_conditions(status);
    let failures: Vec<&Condition<'_>> = conditions
        .iter()
        .filter(|condition| {
            condition.status == "True"
                && namespace_deletion_failure(condition.condition_type).is_some()
        })
        .collect();
    let waits: Vec<&Condition<'_>> = conditions
        .iter()
        .filter(|condition| {
            condition.status == "True"
                && namespace_deletion_wait(condition.condition_type).is_some()
        })
        .collect();
    // An operator's finalizer on the namespace itself, not the controller's.
    let finalizers: Vec<&str> = read_strings(as_object(row.spec.as_ref()), "finalizers")
        .into_iter()
        .filter(|finalizer| *finalizer != NAMESPACE_CONTROLLER_FINALIZER)
        .collect();

    let mut reasons: Vec<HealthText> = failures
        .iter()
        .filter_map(|condition| namespace_deletion_failure(condition.condition_type))
        .chain(
            waits
                .iter()
                .filter_map(|condition| namespace_deletion_wait(condition.condition_type)),
        )
        .map(text)
        .collect();
    let finalizers_said = waits
        .iter()
        .any(|condition| condition.condition_type == "NamespaceFinalizersRemaining");
    if !finalizers.is_empty() && !finalizers_said {
        if let Some(word) = namespace_deletion_wait("NamespaceFinalizersRemaining") {
            reasons.push(text(word));
        }
    }

    let since = conditions
        .iter()
        .filter(|condition| {
            namespace_deletion_failure(condition.condition_type).is_some()
                || namespace_deletion_wait(condition.condition_type).is_some()
        })
        .filter_map(|condition| condition.last_transition_time)
        .min();

    let is_stuck = !reasons.is_empty()
        && (!failures.is_empty()
            || since.is_some_and(|since| clock.observed_at - since >= KUBERNETES_HEALTH_GRACE_MS));

    if !is_stuck {
        return healthy(text(STATUS_TERMINATING), Tone::Warning);
    }

    // Kubernetes' own words for what holds it, each as it wrote it.
    let mut messages: Vec<String> = failures
        .iter()
        .chain(waits.iter())
        .map(|condition| condition.message)
        .filter(|message| !message.is_empty())
        .map(str::to_string)
        .collect();
    if messages.is_empty() && !finalizers.is_empty() {
        messages.push(finalizers.join(", "));
    }

    HealthAssessment {
        severity: Some(Severity::Warning),
        status: text(STATUS_TERMINATING),
        tone: Tone::Warning,
        reasons,
        message: (!messages.is_empty()).then(|| messages.join("; ")),
        since,
        container: None,
    }
}

/// `assessKubernetesResource`: any inventory row's verdict, by its kind. Kinds with
/// no rules of their own (a Service, a Route, OpenShift's operators) only say their
/// state.
pub fn assess_resource(row: &HealthRow, now: DateTime<Utc>) -> HealthAssessment {
    match row.kind.as_deref() {
        Some("Pod") => assess_pod(row, now),
        Some("Node") => assess_node(row, now),
        Some("Deployment") => assess_deployment(row, now),
        Some("StatefulSet") => assess_stateful_set(row, now),
        Some("DaemonSet") => assess_daemon_set(row, now),
        Some("Job") => assess_job(row),
        Some("CronJob") => assess_cron_job(row),
        Some("PersistentVolumeClaim") => assess_volume_claim(row, now),
        Some("PersistentVolume") => assess_volume(row),
        Some("HorizontalPodAutoscaler") => assess_autoscaler(row),
        Some("DeploymentConfig") => assess_deployment_config(row, now),
        Some("Namespace") => assess_namespace(row, now),
        _ => healthy(
            match row.phase.as_deref() {
                Some(phase) if !phase.is_empty() => as_written(phase),
                _ => text(STATUS_NO_DATA),
            },
            if row.is_ready == Some(false) {
                Tone::Warning
            } else {
                Tone::Neutral
            },
        ),
    }
}

/// `getKubernetesHealthSeverity`: what the ingest stores as the row's
/// `healthSeverity`, measured against the row's `lastSeenAt` (else `now`). A row
/// the rules cannot read is never flagged; it never fails the ingest.
pub fn health_severity(row: &HealthRow, now: DateTime<Utc>) -> Option<Severity> {
    assess_resource(row, now).severity
}

// ---------------------------------------------------------------------------
// What needs attention in a cluster
// ---------------------------------------------------------------------------
//
// People run workloads, not pods: three replicas of `checkout` crash-looping is
// one problem with one page to open - the Deployment - not three. So a pod's
// findings fold into the workload it belongs to when that workload is in the
// inventory. A pod nothing owns is its own finding. A Job is a CronJob's run: only
// the newest run of each CronJob counts, and folds into the CronJob as "Last run
// failed". A part's own page passes `fold_pods: false`: there each of its pods is
// a row of its own.

/// `KubernetesAttentionFinding`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttentionFinding {
    /// `key`: unique in the cluster, `"Deployment:payments/checkout"`, `"Node:node-3"`.
    pub key: String,
    /// `kind`.
    pub kind: String,
    /// `namespace`.
    pub namespace: String,
    /// `name`.
    pub name: String,
    /// `severity`.
    pub severity: Severity,
    /// `reasons`.
    pub reasons: Vec<HealthText>,
    /// `message`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// `podCount`: how many of its pods need attention, for a workload that has some.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pod_count: Option<u64>,
    /// `pod`: for a claim, a pod in its namespace that mounts it, which the
    /// cluster's Needs attention read adds. The rules leave it out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pod: Option<String>,
}

/// `KUBERNETES_ATTENTION_KIND_ORDER`: the order the kinds are listed in at one
/// severity.
pub const KUBERNETES_ATTENTION_KIND_ORDER: [&str; 11] = [
    "Node",
    "Deployment",
    "StatefulSet",
    "DaemonSet",
    "DeploymentConfig",
    "CronJob",
    "Job",
    "Pod",
    "PersistentVolumeClaim",
    "PersistentVolume",
    "HorizontalPodAutoscaler",
];

/// `WORKLOAD_KINDS`: the kinds a pod's findings fold into.
fn is_workload_kind(kind: &str) -> bool {
    matches!(
        kind,
        "Deployment" | "StatefulSet" | "DaemonSet" | "Job" | "CronJob" | "DeploymentConfig"
    )
}

/// `kubernetesObjectKey`: `"Kind:namespace/name"`, or `"Kind:name"` for an object
/// with no namespace.
pub fn object_key(kind: &str, namespace: &str, name: &str) -> String {
    if namespace.is_empty() {
        format!("{kind}:{name}")
    } else {
        format!("{kind}:{namespace}/{name}")
    }
}

fn key_of_row(row: &HealthRow) -> String {
    object_key(
        row.kind.as_deref().unwrap_or(""),
        row.namespace_key.as_deref().unwrap_or(""),
        row.name.as_deref().unwrap_or(""),
    )
}

/// `sameText`: the same template, values and count.
fn same_text(a: &HealthText, b: &HealthText) -> bool {
    let values = |text: &HealthText| {
        text.values
            .as_ref()
            .map_or(&[][..], |values| &values.0[..])
            .to_vec()
    };
    a.text == b.text
        && values(a) == values(b)
        && a.plural.as_ref().map(|plural| plural.count)
            == b.plural.as_ref().map(|plural| plural.count)
}

/// `addReasons`: each reason once.
fn add_reasons(into: &mut Vec<HealthText>, reasons: Vec<HealthText>) {
    for reason in reasons {
        if !into.iter().any(|existing| same_text(existing, &reason)) {
            into.push(reason);
        }
    }
}

fn kind_rank(kind: &str) -> usize {
    KUBERNETES_ATTENTION_KIND_ORDER
        .iter()
        .position(|listed| *listed == kind)
        .unwrap_or(KUBERNETES_ATTENTION_KIND_ORDER.len())
}

/// `sortKubernetesAttentionFindings`: critical first, then by kind
/// ([`KUBERNETES_ATTENTION_KIND_ORDER`], others after), then by namespace and name
/// as `localeCompare` orders them (numbers by their value).
pub fn sort_attention_findings(findings: &mut [AttentionFinding]) {
    findings.sort_by(|a, b| {
        if a.severity != b.severity {
            return if a.severity == Severity::Critical {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        kind_rank(&a.kind)
            .cmp(&kind_rank(&b.kind))
            .then_with(|| locale_compare(&a.namespace, &b.namespace))
            .then_with(|| locale_compare(&a.name, &b.name))
    });
}

/// A JavaScript `Map` keyed by text: a new key goes last, a key set again keeps
/// its place, and one deleted and set again goes last.
#[derive(Debug)]
struct OrderedMap<V> {
    slots: Vec<Option<(String, V)>>,
    index: HashMap<String, usize>,
}

impl<V> OrderedMap<V> {
    fn new() -> Self {
        Self {
            slots: Vec::new(),
            index: HashMap::new(),
        }
    }

    fn get(&self, key: &str) -> Option<&V> {
        let position = *self.index.get(key)?;
        self.slots
            .get(position)
            .and_then(Option::as_ref)
            .map(|(_, value)| value)
    }

    fn get_mut(&mut self, key: &str) -> Option<&mut V> {
        let position = *self.index.get(key)?;
        self.slots
            .get_mut(position)
            .and_then(Option::as_mut)
            .map(|(_, value)| value)
    }

    fn set(&mut self, key: String, value: V) {
        if let Some(existing) = self.get_mut(&key) {
            *existing = value;
            return;
        }
        self.index.insert(key.clone(), self.slots.len());
        self.slots.push(Some((key, value)));
    }

    fn remove(&mut self, key: &str) -> Option<V> {
        let position = self.index.remove(key)?;
        self.slots
            .get_mut(position)
            .and_then(Option::take)
            .map(|(_, value)| value)
    }

    fn iter(&self) -> impl Iterator<Item = (&str, &V)> {
        self.slots
            .iter()
            .flatten()
            .map(|(key, value)| (key.as_str(), value))
    }

    fn into_values(self) -> impl Iterator<Item = V> {
        self.slots.into_iter().flatten().map(|(_, value)| value)
    }
}

/// The newest Job of each CronJob, by CronJob key, in the order JavaScript's `Map`
/// keeps them.
fn newest_jobs_map<'a>(rows: impl IntoIterator<Item = &'a HealthRow>) -> OrderedMap<&'a HealthRow> {
    let mut newest: OrderedMap<&HealthRow> = OrderedMap::new();
    for row in rows {
        if row.kind.as_deref() != Some("Job") {
            continue;
        }
        let Some(cron_job) = job_cron_job(row) else {
            continue;
        };
        let key = object_key("CronJob", &cron_job.namespace, &cron_job.name);
        let is_newer = match newest.get(&key) {
            None => true,
            Some(current) => {
                let row_time = row.resource_creation_timestamp.map_or(0, ms);
                let current_time = current.resource_creation_timestamp.map_or(0, ms);
                row_time > current_time
                    || (row_time == current_time
                        && locale_compare(
                            row.name.as_deref().unwrap_or(""),
                            current.name.as_deref().unwrap_or(""),
                        ) == Ordering::Greater)
            }
        };
        if is_newer {
            newest.set(key, row);
        }
    }
    newest
}

/// `getNewestKubernetesJobs`: the newest Job of each CronJob, by when it was created
/// (Kubernetes names them by their scheduled time, so a tie falls back to the
/// name), keyed by the CronJob's [`object_key`], in the order Node's `Map` holds
/// them.
pub fn newest_jobs<'a>(
    rows: impl IntoIterator<Item = &'a HealthRow>,
) -> Vec<(String, &'a HealthRow)> {
    newest_jobs_map(rows)
        .iter()
        .map(|(key, row)| (key.to_string(), *row))
        .collect()
}

#[derive(Debug, Clone)]
struct FindingDraft {
    key: String,
    kind: String,
    namespace: String,
    name: String,
    severity: Option<Severity>,
    reasons: Vec<HealthText>,
    message: Option<String>,
    // The worst message among its pods, used when it has none of its own.
    pod_message: Option<String>,
    pod_message_severity: Option<Severity>,
    pod_count: u64,
}

/// `draftFor`: the row's draft, made the first time it is asked for.
fn draft_for<'d>(
    drafts: &'d mut OrderedMap<FindingDraft>,
    row: &HealthRow,
) -> Option<&'d mut FindingDraft> {
    let key = key_of_row(row);
    if drafts.get(&key).is_none() {
        drafts.set(
            key.clone(),
            FindingDraft {
                key: key.clone(),
                kind: row.kind.clone().unwrap_or_default(),
                namespace: row.namespace_key.clone().unwrap_or_default(),
                name: row.name.clone().unwrap_or_default(),
                severity: None,
                reasons: Vec::new(),
                message: None,
                pod_message: None,
                pod_message_severity: None,
                pod_count: 0,
            },
        );
    }
    drafts.get_mut(&key)
}

/// `getKubernetesAttentionFindings`: what needs attention among the rows, pods
/// folded into their workloads and Jobs into their CronJobs unless `fold_pods` is
/// false (a part's own page), the most urgent first.
pub fn attention_findings(
    rows: &[HealthRow],
    now: DateTime<Utc>,
    fold_pods: bool,
) -> Vec<AttentionFinding> {
    let mut by_key: OrderedMap<&HealthRow> = OrderedMap::new();
    for row in rows {
        let has_kind = row.kind.as_deref().is_some_and(|kind| !kind.is_empty());
        let has_name = row.name.as_deref().is_some_and(|name| !name.is_empty());
        if has_kind && has_name {
            by_key.set(key_of_row(row), row);
        }
    }
    let known: Vec<&HealthRow> = by_key.iter().map(|(_, row)| *row).collect();
    let newest = newest_jobs_map(known.iter().copied());

    // A CronJob's run that a newer run replaced is history: neither it nor its
    // pods need attention.
    let is_superseded_job = |job: &HealthRow| {
        job_cron_job(job).is_some_and(|cron_job| {
            newest
                .get(&object_key("CronJob", &cron_job.namespace, &cron_job.name))
                .is_some_and(|newest| key_of_row(newest) != key_of_row(job))
        })
    };

    let mut drafts: OrderedMap<FindingDraft> = OrderedMap::new();

    for row in &known {
        match row.kind.as_deref() {
            Some("Pod") => continue,
            Some("Job") if is_superseded_job(row) => continue,
            _ => {}
        }
        let assessment = assess_resource(row, now);
        if assessment.severity.is_none() {
            continue;
        }
        if let Some(draft) = draft_for(&mut drafts, row) {
            draft.severity = worse(draft.severity, assessment.severity);
            add_reasons(&mut draft.reasons, assessment.reasons);
            draft.message = either_message(draft.message.take(), assessment.message);
        }
    }

    for row in &known {
        if row.kind.as_deref() != Some("Pod") {
            continue;
        }
        let assessment = assess_pod(row, now);
        if assessment.severity.is_none() {
            continue;
        }
        let owner = pod_workload(row).and_then(|workload| {
            by_key
                .get(&object_key(
                    &workload.kind,
                    &workload.namespace,
                    &workload.name,
                ))
                .copied()
        });
        if owner
            .is_some_and(|owner| owner.kind.as_deref() == Some("Job") && is_superseded_job(owner))
        {
            continue;
        }
        let folds_into = owner
            .filter(|owner| fold_pods && is_workload_kind(owner.kind.as_deref().unwrap_or("")));
        match folds_into {
            None => {
                if let Some(draft) = draft_for(&mut drafts, row) {
                    draft.severity = worse(draft.severity, assessment.severity);
                    add_reasons(&mut draft.reasons, assessment.reasons);
                    draft.message = either_message(draft.message.take(), assessment.message);
                }
            }
            Some(owner) => {
                if let Some(draft) = draft_for(&mut drafts, owner) {
                    draft.severity = worse(draft.severity, assessment.severity);
                    add_reasons(&mut draft.reasons, assessment.reasons);
                    draft.pod_count += 1;
                    let is_worse_message = draft.pod_message.as_deref().is_none_or(str::is_empty)
                        || (assessment.severity == Some(Severity::Critical)
                            && draft.pod_message_severity != Some(Severity::Critical));
                    if let Some(message) = assessment.message.filter(|message| !message.is_empty())
                    {
                        if is_worse_message {
                            draft.pod_message = Some(message);
                            draft.pod_message_severity = assessment.severity;
                        }
                    }
                }
            }
        }
    }

    // A CronJob's newest run that needs attention is the CronJob's: "Last run
    // failed", and why. Folded only when the CronJob is in the inventory, so the
    // row always opens a page that exists.
    if fold_pods {
        for (cron_job_key, job) in newest.iter() {
            let Some(job_draft) = drafts.get(&key_of_row(job)).cloned() else {
                continue;
            };
            let Some(cron_job) = by_key.get(cron_job_key).copied() else {
                continue;
            };
            if job_draft.severity.is_none() {
                continue;
            }
            let failed = assess_job(job).severity.is_some();
            let mut reasons: Vec<HealthText> = Vec::new();
            if failed {
                reasons.push(text(REASON_LAST_RUN_FAILED));
            }
            reasons.extend(
                job_draft
                    .reasons
                    .iter()
                    .filter(|reason| reason.text != REASON_FAILED)
                    .cloned(),
            );
            if let Some(draft) = draft_for(&mut drafts, cron_job) {
                draft.severity = worse(draft.severity, job_draft.severity);
                add_reasons(&mut draft.reasons, reasons);
                draft.message = either_message(
                    either_message(draft.message.take(), job_draft.message.clone()),
                    job_draft.pod_message.clone(),
                );
                draft.pod_count += job_draft.pod_count;
            }
            drafts.remove(&job_draft.key);
        }
    }

    let mut findings: Vec<AttentionFinding> = drafts
        .into_values()
        .filter_map(|draft| {
            let severity = draft.severity?;
            Some(AttentionFinding {
                key: draft.key,
                kind: draft.kind,
                namespace: draft.namespace,
                name: draft.name,
                severity,
                reasons: draft.reasons,
                message: either_message(draft.message, draft.pod_message)
                    .filter(|message| !message.is_empty()),
                pod_count: (draft.pod_count > 0).then_some(draft.pod_count),
                pod: None,
            })
        })
        .collect();
    sort_attention_findings(&mut findings);
    findings
}

/// `assessKubernetesCronJobWithRuns`: a CronJob's own verdict once its runs are
/// known: "Last run failed" when its newest Job failed, else its schedule's state.
pub fn assess_cron_job_with_runs(cron_job: &HealthRow, jobs: &[HealthRow]) -> HealthAssessment {
    let own = assess_cron_job(cron_job);
    let namespace = cron_job.namespace_key.as_deref().unwrap_or("");
    let name = cron_job.name.as_deref();
    let runs = jobs.iter().filter(|job| {
        job_cron_job(job)
            .is_some_and(|owner| Some(owner.name.as_str()) == name && owner.namespace == namespace)
    });
    let newest = newest_jobs_map(runs);
    let Some(newest) = newest
        .get(&object_key("CronJob", namespace, name.unwrap_or("")))
        .copied()
    else {
        return own;
    };
    if read_boolean(as_object(cron_job.spec.as_ref()), "suspend") {
        return own;
    }
    let run = assess_job(newest);
    let Some(severity) = run.severity else {
        return own;
    };
    let mut reasons = vec![text(REASON_LAST_RUN_FAILED)];
    reasons.extend(
        run.reasons
            .into_iter()
            .filter(|reason| reason.text != REASON_FAILED),
    );
    HealthAssessment {
        severity: Some(severity),
        status: text(STATUS_LAST_RUN_FAILED),
        tone: if severity == Severity::Critical {
            Tone::Danger
        } else {
            Tone::Warning
        },
        reasons,
        message: run.message,
        since: run.since,
        container: None,
    }
}

// ---------------------------------------------------------------------------
// How a pod counts in its cluster's hero
// ---------------------------------------------------------------------------

/// `KubernetesPodStatusBucket`: each pod once, by what kubectl's STATUS column
/// would say of it. A pod whose container cannot run reads "CrashLoopBackOff"
/// there, not "Running", although that is still its phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PodStatusBucket {
    /// `running`.
    Running,
    /// `pending`.
    Pending,
    /// `cannotRun`: a container that cannot run; the bucket's reason says which word.
    CannotRun,
    /// `failed`.
    Failed,
    /// `succeeded`.
    Succeeded,
    /// `unknown`: Kubernetes' own Unknown phase, the pod's node stopped reporting it.
    Unknown,
    /// `noData`: no phase recorded yet, never a problem.
    NoData,
}

impl PodStatusBucket {
    /// As Node's enum writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Pending => "pending",
            Self::CannotRun => "cannotRun",
            Self::Failed => "failed",
            Self::Succeeded => "succeeded",
            Self::Unknown => "unknown",
            Self::NoData => "noData",
        }
    }
}

/// `KubernetesPodStatusBucketOf`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PodStatusBucketOf {
    /// `bucket`.
    pub bucket: PodStatusBucket,
    /// `reason`: for CannotRun, the word kubectl shows ("CrashLoopBackOff", "Init:Error").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `getKubernetesPodStatusBucket`: a pod that cannot run is exactly one the rules
/// call critical; the rest go by their phase.
pub fn pod_status_bucket(row: &HealthRow, now: DateTime<Utc>) -> PodStatusBucketOf {
    let assessment = assess_pod(row, now);
    if assessment.severity == Some(Severity::Critical) {
        return PodStatusBucketOf {
            bucket: PodStatusBucket::CannotRun,
            reason: assessment.status.value("reason").and_then(non_empty),
        };
    }
    let bucket = match pod_phase(row, as_object(row.status.as_ref())) {
        "Running" => PodStatusBucket::Running,
        "Pending" => PodStatusBucket::Pending,
        "Failed" => PodStatusBucket::Failed,
        "Succeeded" => PodStatusBucket::Succeeded,
        "Unknown" => PodStatusBucket::Unknown,
        _ => PodStatusBucket::NoData,
    };
    PodStatusBucketOf {
        bucket,
        reason: None,
    }
}

/// The cluster's health, as its pill says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub enum ClusterHealth {
    /// Nothing needs attention.
    Healthy,
    /// Something needs a look.
    Degraded,
    /// Something is critical.
    Unhealthy,
}

impl ClusterHealth {
    /// As Node writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Healthy => "Healthy",
            Self::Degraded => "Degraded",
            Self::Unhealthy => "Unhealthy",
        }
    }
}

/// `getKubernetesClusterHealth`: from the severities of what needs attention,
/// anything critical makes it Unhealthy, anything else Degraded, nothing Healthy.
pub fn cluster_health(severities: impl IntoIterator<Item = Severity>) -> ClusterHealth {
    let mut any = false;
    for severity in severities {
        if severity == Severity::Critical {
            return ClusterHealth::Unhealthy;
        }
        any = true;
    }
    if any {
        ClusterHealth::Degraded
    } else {
        ClusterHealth::Healthy
    }
}

#[cfg(test)]
mod tests;
