//! The health rules' tests, ported from Node's: `KubernetesHealth.test.ts` (`rules`),
//! `KubernetesHealthFailureDetail.test.ts` (`failure_detail`), and the cases of
//! `KubernetesDiskHealth.test.ts` (`disk`), `KubernetesWhyItFailed.test.ts`
//! (`why_it_failed`) and `KubernetesObjectParserDiagnosis.test.ts` (`ingest`) that pin
//! these rules: the same rows, the same verdicts and the same words.
//!
//! The builders below are Node's test helpers, with their defaults: `pod()` is
//! `pod({})`, and each method sets one of its fields.

use super::*;
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Map, Value};

mod disk;
mod failure_detail;
mod ingest;
mod rules;
mod serialized;
mod why_it_failed;

const MINUTE: i64 = 60 * 1000;

/// `SEEN`, 2026-11-01T12:00:00.000Z: when the agent saw the rows, which every rule
/// measures against.
const SEEN_MS: i64 = 1_793_534_400_000;

fn seen() -> DateTime<Utc> {
    DateTime::from_timestamp_millis(SEEN_MS).unwrap_or_default()
}

/// `SEEN` moved by `minutes`.
fn seen_plus(minutes: i64) -> DateTime<Utc> {
    seen() + Duration::minutes(minutes)
}

/// The time `minutes` before `SEEN`.
fn time_ago(minutes: i64) -> DateTime<Utc> {
    seen() - Duration::minutes(minutes)
}

/// `ago(minutes)`: that time as `toISOString` writes it, as a status holds times.
fn ago(minutes: i64) -> String {
    iso(time_ago(minutes))
}

fn iso(time: DateTime<Utc>) -> String {
    time.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// `at(minutes)`: that time in epoch milliseconds, as `since` says it.
fn at(minutes: i64) -> i64 {
    SEEN_MS - minutes * MINUTE
}

/// `owners(...)`: the `{items}` wrapper the ingest stores.
fn owners(items: &[(&str, &str)]) -> Value {
    json!({
        "items": items
            .iter()
            .map(|(kind, name)| json!({ "kind": kind, "name": name, "uid": format!("{kind}-{name}") }))
            .collect::<Vec<_>>(),
    })
}

/// `condition(type, status, { reason, message, at })`, its time 600 minutes back by
/// default.
fn condition(condition_type: &str, status: &str) -> Condition {
    Condition {
        condition_type: condition_type.to_string(),
        status: status.to_string(),
        reason: String::new(),
        message: String::new(),
        at: ago(600),
    }
}

#[derive(Debug, Clone)]
struct Condition {
    condition_type: String,
    status: String,
    reason: String,
    message: String,
    at: String,
}

impl Condition {
    fn reason(self, reason: &str) -> Self {
        Self {
            reason: reason.to_string(),
            ..self
        }
    }

    fn message(self, message: &str) -> Self {
        Self {
            message: message.to_string(),
            ..self
        }
    }

    fn at(self, at: String) -> Self {
        Self { at, ..self }
    }
}

impl From<Condition> for Value {
    fn from(condition: Condition) -> Self {
        json!({
            "type": condition.condition_type,
            "status": condition.status,
            "reason": condition.reason,
            "message": condition.message,
            "lastTransitionTime": condition.at,
        })
    }
}

fn conditions(items: impl IntoIterator<Item = Condition>) -> Vec<Value> {
    items.into_iter().map(Value::from).collect()
}

/// `container({...})`: a container's status as the parser stores it.
fn container() -> Container {
    Container {
        name: "app".to_string(),
        ready: true,
        restart_count: 0,
        state: "running".to_string(),
        reason: String::new(),
        message: None,
        exit_code: None,
        last_termination: None,
    }
}

#[derive(Debug, Clone)]
struct Container {
    name: String,
    ready: bool,
    restart_count: i64,
    state: String,
    reason: String,
    message: Option<String>,
    exit_code: Option<Value>,
    last_termination: Option<(String, Value, String)>,
}

impl Container {
    fn name(self, name: &str) -> Self {
        Self {
            name: name.to_string(),
            ..self
        }
    }

    fn ready(self, ready: bool) -> Self {
        Self { ready, ..self }
    }

    fn state(self, state: &str) -> Self {
        Self {
            state: state.to_string(),
            ..self
        }
    }

    fn reason(self, reason: &str) -> Self {
        Self {
            reason: reason.to_string(),
            ..self
        }
    }

    /// `state: "waiting", reason`.
    fn waiting(self, reason: &str) -> Self {
        self.state("waiting").reason(reason)
    }

    /// `state: "terminated", reason`.
    fn terminated(self, reason: &str) -> Self {
        self.state("terminated").reason(reason)
    }

    fn message(self, message: &str) -> Self {
        Self {
            message: Some(message.to_string()),
            ..self
        }
    }

    fn exit_code(self, code: i64) -> Self {
        Self {
            exit_code: Some(json!(code)),
            ..self
        }
    }

    fn restarts(self, restart_count: i64) -> Self {
        Self {
            restart_count,
            ..self
        }
    }

    /// `lastTerminationReason`, `lastTerminationExitCode` (`null` when none) and
    /// `lastTerminatedAt` (`""` when none), which Node's helper sets together.
    fn last_termination(self, reason: &str, exit_code: Option<i64>, at: &str) -> Self {
        Self {
            last_termination: Some((reason.to_string(), json!(exit_code), at.to_string())),
            ..self
        }
    }
}

impl From<Container> for Value {
    fn from(container: Container) -> Self {
        let mut object = Map::new();
        object.insert("name".into(), json!(container.name));
        object.insert("ready".into(), json!(container.ready));
        object.insert("restartCount".into(), json!(container.restart_count));
        object.insert("state".into(), json!(container.state));
        object.insert("reason".into(), json!(container.reason));
        object.insert("image".into(), json!("registry.example.com/app:1.4.2"));
        if let Some(message) = container.message {
            object.insert("message".into(), json!(message));
        }
        if let Some(exit_code) = container.exit_code {
            object.insert("exitCode".into(), exit_code);
        }
        if let Some((reason, exit_code, at)) = container.last_termination {
            object.insert("lastTerminationReason".into(), json!(reason));
            object.insert("lastTerminationExitCode".into(), exit_code);
            object.insert("lastTerminatedAt".into(), json!(at));
        }
        Value::Object(object)
    }
}

fn containers(items: impl IntoIterator<Item = Container>) -> Vec<Value> {
    items.into_iter().map(Value::from).collect()
}

/// `pod({...})`: a pod of the checkout Deployment's name, running and ready.
fn pod() -> Pod {
    Pod {
        name: "checkout-7d9f8b6c5-x2k4q".to_string(),
        namespace: "payments".to_string(),
        phase: Some("Running".to_string()),
        containers: containers([container()]),
        init_containers: Vec::new(),
        conditions: conditions([condition("Ready", "True")]),
        reason: String::new(),
        message: String::new(),
        owner_references: owners(&[]),
        labels: json!({}),
        created_minutes_ago: 600,
    }
}

#[derive(Debug, Clone)]
struct Pod {
    name: String,
    namespace: String,
    phase: Option<String>,
    containers: Vec<Value>,
    init_containers: Vec<Value>,
    conditions: Vec<Value>,
    reason: String,
    message: String,
    owner_references: Value,
    labels: Value,
    created_minutes_ago: i64,
}

impl Pod {
    fn name(self, name: &str) -> Self {
        Self {
            name: name.to_string(),
            ..self
        }
    }

    fn namespace(self, namespace: &str) -> Self {
        Self {
            namespace: namespace.to_string(),
            ..self
        }
    }

    fn phase(self, phase: &str) -> Self {
        Self {
            phase: Some(phase.to_string()),
            ..self
        }
    }

    fn containers(self, items: impl IntoIterator<Item = Container>) -> Self {
        Self {
            containers: containers(items),
            ..self
        }
    }

    fn init_containers(self, items: impl IntoIterator<Item = Container>) -> Self {
        Self {
            init_containers: containers(items),
            ..self
        }
    }

    fn conditions(self, items: impl IntoIterator<Item = Condition>) -> Self {
        Self {
            conditions: conditions(items),
            ..self
        }
    }

    fn reason(self, reason: &str) -> Self {
        Self {
            reason: reason.to_string(),
            ..self
        }
    }

    fn message(self, message: &str) -> Self {
        Self {
            message: message.to_string(),
            ..self
        }
    }

    fn owners(self, owner_references: Value) -> Self {
        Self {
            owner_references,
            ..self
        }
    }

    fn labels(self, labels: Value) -> Self {
        Self { labels, ..self }
    }

    fn created_minutes_ago(self, created_minutes_ago: i64) -> Self {
        Self {
            created_minutes_ago,
            ..self
        }
    }

    fn row(self) -> HealthRow {
        let mut status = Map::new();
        if let Some(phase) = &self.phase {
            status.insert("phase".into(), json!(phase));
        }
        status.insert("conditions".into(), Value::Array(self.conditions));
        status.insert("containerStatuses".into(), Value::Array(self.containers));
        status.insert(
            "initContainerStatuses".into(),
            Value::Array(self.init_containers),
        );
        if !self.reason.is_empty() {
            status.insert("reason".into(), json!(self.reason));
        }
        if !self.message.is_empty() {
            status.insert("message".into(), json!(self.message));
        }
        HealthRow {
            kind: Some("Pod".to_string()),
            namespace_key: Some(self.namespace),
            name: Some(self.name),
            phase: self.phase,
            labels: Some(self.labels),
            owner_references: Some(self.owner_references),
            spec: Some(json!({ "nodeName": "node-1", "containers": [] })),
            status: Some(Value::Object(status)),
            last_seen_at: Some(seen()),
            resource_creation_timestamp: Some(time_ago(self.created_minutes_ago)),
            ..HealthRow::default()
        }
    }
}

/// `node({...})`: node-1, ready, under no pressure, a month old.
fn node() -> NodeRow {
    NodeRow {
        name: "node-1".to_string(),
        is_ready: Some(true),
        conditions: conditions([condition("Ready", "True")]),
        memory: false,
        disk: false,
        pid: false,
        unschedulable: false,
    }
}

#[derive(Debug, Clone)]
struct NodeRow {
    name: String,
    is_ready: Option<bool>,
    conditions: Vec<Value>,
    memory: bool,
    disk: bool,
    pid: bool,
    unschedulable: bool,
}

impl NodeRow {
    fn name(self, name: &str) -> Self {
        Self {
            name: name.to_string(),
            ..self
        }
    }

    /// `isReady`, `None` for an empty column.
    fn ready(self, is_ready: Option<bool>) -> Self {
        Self { is_ready, ..self }
    }

    fn conditions(self, items: impl IntoIterator<Item = Condition>) -> Self {
        Self {
            conditions: conditions(items),
            ..self
        }
    }

    fn memory(self, memory: bool) -> Self {
        Self { memory, ..self }
    }

    fn disk(self, disk: bool) -> Self {
        Self { disk, ..self }
    }

    fn pid(self, pid: bool) -> Self {
        Self { pid, ..self }
    }

    fn unschedulable(self, unschedulable: bool) -> Self {
        Self {
            unschedulable,
            ..self
        }
    }

    fn row(self) -> HealthRow {
        HealthRow {
            kind: Some("Node".to_string()),
            namespace_key: Some(String::new()),
            name: Some(self.name),
            is_ready: self.is_ready,
            has_memory_pressure: Some(self.memory),
            has_disk_pressure: Some(self.disk),
            has_pid_pressure: Some(self.pid),
            spec: Some(json!({ "unschedulable": self.unschedulable, "taints": [] })),
            status: Some(json!({ "conditions": self.conditions })),
            last_seen_at: Some(seen()),
            resource_creation_timestamp: Some(time_ago(60 * 24 * 30)),
            ..HealthRow::default()
        }
    }
}

/// `workload(kind, {...})`: the checkout object of the payments namespace, ten hours
/// old, with an empty spec and status.
fn workload(kind: &str) -> Workload {
    Workload {
        kind: kind.to_string(),
        name: "checkout".to_string(),
        namespace: "payments".to_string(),
        phase: None,
        owner_references: owners(&[]),
        spec: json!({}),
        status: json!({}),
        created_minutes_ago: 600,
    }
}

#[derive(Debug, Clone)]
struct Workload {
    kind: String,
    name: String,
    namespace: String,
    phase: Option<String>,
    owner_references: Value,
    spec: Value,
    status: Value,
    created_minutes_ago: i64,
}

impl Workload {
    fn name(self, name: &str) -> Self {
        Self {
            name: name.to_string(),
            ..self
        }
    }

    fn namespace(self, namespace: &str) -> Self {
        Self {
            namespace: namespace.to_string(),
            ..self
        }
    }

    fn owners(self, owner_references: Value) -> Self {
        Self {
            owner_references,
            ..self
        }
    }

    fn spec(self, spec: Value) -> Self {
        Self { spec, ..self }
    }

    fn status(self, status: Value) -> Self {
        Self { status, ..self }
    }

    fn created_minutes_ago(self, created_minutes_ago: i64) -> Self {
        Self {
            created_minutes_ago,
            ..self
        }
    }

    fn row(self) -> HealthRow {
        HealthRow {
            kind: Some(self.kind),
            namespace_key: Some(self.namespace),
            name: Some(self.name),
            phase: self.phase,
            owner_references: Some(self.owner_references),
            spec: Some(self.spec),
            status: Some(self.status),
            last_seen_at: Some(seen()),
            resource_creation_timestamp: Some(time_ago(self.created_minutes_ago)),
            ..HealthRow::default()
        }
    }
}

/// `deployment(desired, available, {...})`: the checkout Deployment, its last
/// rollout done (`NewReplicaSetAvailable`).
fn deployment(desired: i64, available: i64) -> DeploymentRow {
    DeploymentRow {
        desired,
        available,
        name: "checkout".to_string(),
        namespace: "payments".to_string(),
        progressing: condition("Progressing", "True").reason("NewReplicaSetAvailable"),
        paused: false,
        created_minutes_ago: 600,
    }
}

#[derive(Debug, Clone)]
struct DeploymentRow {
    desired: i64,
    available: i64,
    name: String,
    namespace: String,
    progressing: Condition,
    paused: bool,
    created_minutes_ago: i64,
}

impl DeploymentRow {
    fn name(self, name: &str) -> Self {
        Self {
            name: name.to_string(),
            ..self
        }
    }

    fn namespace(self, namespace: &str) -> Self {
        Self {
            namespace: namespace.to_string(),
            ..self
        }
    }

    fn progressing(self, progressing: Condition) -> Self {
        Self {
            progressing,
            ..self
        }
    }

    fn paused(self, paused: bool) -> Self {
        Self { paused, ..self }
    }

    fn created_minutes_ago(self, created_minutes_ago: i64) -> Self {
        Self {
            created_minutes_ago,
            ..self
        }
    }

    fn row(self) -> HealthRow {
        workload("Deployment")
            .name(&self.name)
            .namespace(&self.namespace)
            .created_minutes_ago(self.created_minutes_ago)
            .spec(json!({
                "replicas": self.desired,
                "strategy": "RollingUpdate",
                "selector": {},
                "paused": self.paused,
            }))
            .status(json!({
                "replicas": self.desired,
                "readyReplicas": self.available,
                "availableReplicas": self.available,
                "unavailableReplicas": (self.desired - self.available).max(0),
                "updatedReplicas": self.desired,
                "conditions": [Value::from(self.progressing)],
            }))
            .row()
    }
}

/// `words(value)`: a reason or a status as the Dashboard fills it in English - the
/// plural's "one" form for a count of one, each value and the count put in.
fn words(value: &HealthText) -> String {
    let mut filled = match &value.plural {
        Some(plural) if plural.count == 1.0 => plural.one.clone(),
        _ => value.text.clone(),
    };
    let mut values: Vec<(String, String)> = value
        .values
        .as_ref()
        .map(|values| values.0.clone())
        .unwrap_or_default();
    if let Some(plural) = &value.plural {
        values.push(("count".to_string(), number_to_string(plural.count)));
    }
    for (key, replacement) in values {
        filled = filled.replace(&format!("{{{{{key}}}}}"), &replacement);
    }
    filled
}

/// `reasonWords(assessment)`.
fn reason_words(reasons: &[HealthText]) -> Vec<String> {
    reasons.iter().map(words).collect()
}

/// A value as JSON, as a route would return it.
fn to_json<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or_default()
}

#[test]
fn words_fill_in_values_and_counts_as_the_dashboard_does() {
    assert_eq!(
        words(&HealthText::with_values(
            "{{ready}} of {{desired}} ready",
            [("ready", "2".to_string()), ("desired", "3".to_string())],
        )),
        "2 of 3 ready"
    );
    assert_eq!(
        words(&HealthText::plural(
            "Runs on {{count}} node it should not",
            "Runs on {{count}} nodes it should not",
            1.0,
        )),
        "Runs on 1 node it should not"
    );
    assert_eq!(
        seen(),
        "2026-11-01T12:00:00.000Z"
            .parse::<DateTime<Utc>>()
            .unwrap_or_default()
    );
    assert_eq!(ago(90), "2026-11-01T10:30:00.000Z");
}

#[test]
fn enum_strings_and_replication_controller_and_replicaset_name_helpers_cover_all_variants() {
    assert_eq!(Severity::parse("critical"), Some(Severity::Critical));
    assert_eq!(Severity::parse("warning"), Some(Severity::Warning));
    assert_eq!(Severity::parse("info"), None);

    assert_eq!(Tone::Positive.as_str(), "positive");
    assert_eq!(Tone::Warning.as_str(), "warning");
    assert_eq!(Tone::Danger.as_str(), "danger");
    assert_eq!(Tone::Neutral.as_str(), "neutral");

    assert_eq!(
        deployment_name_from_replica_set("web-7d9f8b", Some("7d9f8b")),
        "web"
    );
    assert_eq!(deployment_name_from_replica_set("web-7d9f8b", None), "web");
    assert_eq!(deployment_name_from_replica_set("plain", None), "plain");

    assert_eq!(
        deployment_config_name_from_replication_controller(
            "api-12",
            Some(&json!({"openshift.io/deployment-config.name": "api-custom"}))
        ),
        "api-custom"
    );
    assert_eq!(
        deployment_config_name_from_replication_controller("api-12", None),
        "api"
    );
    assert_eq!(
        deployment_config_name_from_replication_controller("api-nonnum", None),
        "api-nonnum"
    );

    let rc_pod = HealthRow {
        kind: Some("Pod".to_string()),
        name: Some("api-12-abc".to_string()),
        namespace_key: Some("apps".to_string()),
        owner_references: Some(json!([{"kind": "ReplicationController", "name": "api-12"}])),
        ..HealthRow::default()
    };
    assert_eq!(
        pod_workload(&rc_pod),
        Some(ObjectRef {
            kind: "DeploymentConfig".to_string(),
            namespace: "apps".to_string(),
            name: "api".to_string(),
        })
    );
}

#[test]
fn running_not_ready_pod_without_transition_time_falls_back_to_creation_time() {
    let old_pod = HealthRow {
        kind: Some("Pod".to_string()),
        name: Some("web-0".to_string()),
        namespace_key: Some("apps".to_string()),
        last_seen_at: Some(seen()),
        resource_creation_timestamp: Some(time_ago(15)),
        status: Some(json!({
            "phase": "Running",
            "conditions": [{"type": "Ready", "status": "False"}],
            "containerStatuses": [{"name": "app", "ready": false, "state": {"running": {}}}]
        })),
        ..HealthRow::default()
    };
    let old_assessment = assess_pod(&old_pod, seen());
    assert_eq!(old_assessment.severity, Some(Severity::Warning));
    assert_eq!(old_assessment.since, Some(at(15)));

    let young_pod = HealthRow {
        resource_creation_timestamp: Some(time_ago(1)),
        ..old_pod
    };
    let young_assessment = assess_pod(&young_pod, seen());
    assert_eq!(young_assessment.severity, None);
}

#[test]
fn daemon_set_reports_misscheduled_pods_when_desired_is_zero_or_short() {
    let zero_misscheduled = HealthRow {
        kind: Some("DaemonSet".to_string()),
        name: Some("agent".to_string()),
        last_seen_at: Some(seen()),
        resource_creation_timestamp: Some(time_ago(30)),
        status: Some(json!({
            "desiredNumberScheduled": 0,
            "numberReady": 0,
            "numberMisscheduled": 2
        })),
        ..HealthRow::default()
    };
    let warn = assess_daemon_set(&zero_misscheduled, seen());
    assert_eq!(warn.severity, Some(Severity::Warning));
    assert_eq!(warn.tone, Tone::Warning);
    assert_eq!(warn.status, text(STATUS_NO_NODES));
    assert_eq!(warn.reasons.len(), 1);

    let zero_clean = HealthRow {
        status: Some(json!({
            "desiredNumberScheduled": 0,
            "numberReady": 0,
            "numberMisscheduled": 0
        })),
        ..zero_misscheduled.clone()
    };
    let neutral = assess_daemon_set(&zero_clean, seen());
    assert_eq!(neutral.severity, None);
    assert_eq!(neutral.tone, Tone::Neutral);

    let danger_misscheduled = HealthRow {
        status: Some(json!({
            "desiredNumberScheduled": 3,
            "numberReady": 0,
            "numberMisscheduled": 1
        })),
        ..zero_misscheduled
    };
    let danger = assess_daemon_set(&danger_misscheduled, seen());
    assert_eq!(danger.severity, Some(Severity::Critical));
    assert_eq!(danger.tone, Tone::Danger);
    assert_eq!(danger.reasons.len(), 2);
}
