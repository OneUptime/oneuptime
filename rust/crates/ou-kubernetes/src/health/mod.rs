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

mod assess;
mod findings_and_summary;

use assess::*;
pub use assess::{
    assess_autoscaler, assess_container, assess_cron_job, assess_daemon_set, assess_deployment,
    assess_deployment_config, assess_job, assess_namespace, assess_node, assess_pod,
    assess_resource, assess_stateful_set, assess_volume, assess_volume_claim, health_severity,
    last_restart_reason,
};
pub use findings_and_summary::{
    assess_cron_job_with_runs, attention_findings, cluster_health, newest_jobs, object_key,
    pod_status_bucket, sort_attention_findings, AttentionFinding, ClusterHealth, PodStatusBucket,
    PodStatusBucketOf, KUBERNETES_ATTENTION_KIND_ORDER,
};

#[cfg(test)]
mod tests;
