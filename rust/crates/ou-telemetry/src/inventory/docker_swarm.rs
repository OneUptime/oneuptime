//! What a Docker Swarm cluster holds (`DockerSwarmResource`), as Node's ingest wrote
//! it: the swarm agent's inventory snapshot logs (`DockerSwarmInventoryExtractor`
//! into `DockerSwarmResourceService.bulkUpsert`, with the cluster's counts through
//! `DockerSwarmClusterService.updateLastSeen`), and the latest CPU and memory of each
//! task's container (`bufferDockerSwarmTaskMetric` into `bulkUpdateLatestMetrics`).

use super::container_host::{
    coalesced_columns_changed_sql, cpu_value_to_percent, number_points, parse_id, point_time,
    point_value, resource_text, InventoryWriteError,
};
use super::heartbeat::{self, MetadataValue, DOCKER_SWARM_CLUSTER};
use super::js::{
    js_date, js_number, js_number_to_json, js_number_to_string, js_number_value, js_parse_int,
};
use super::snapshot_throttle::SnapshotThrottle;
use super::{long_text, short_text, UPSERT_BATCH_SIZE};
use crate::otlp_codec::{KeyValue, ResourceMetrics};
use crate::pipelines::{is_js_whitespace, trim_js};
use crate::unpacked::json_in_a_record;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use sha1::{Digest, Sha1};
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::BTreeMap;

/// `INVENTORY_KIND_ATTRIBUTE`: the log record attribute naming a snapshot record's kind.
pub const SWARM_KIND_ATTRIBUTE: &str = "oneuptime.dockerswarm.kind";

/// `DOCKER_SWARM_TASK_METRIC_NAMES`: the readings a task's row mirrors.
pub const SWARM_TASK_METRIC_NAMES: [&str; 3] = [
    "container.cpu.utilization",
    "container.memory.usage.total",
    "container.memory.percent",
];

const OTLP_ANY_VALUE_MAX_DEPTH: usize = 16;
const OTLP_ANY_VALUE_MAX_ENTRIES: usize = 10_000;

/// One object of a Swarm snapshot (`ParsedDockerSwarmResource`).
#[derive(Debug, Clone, PartialEq)]
pub struct SwarmResource {
    /// `Node`, `Service`, `Task`, `Stack`, `Network`, `Secret`, `Config` or `Volume`.
    pub kind: &'static str,
    /// `node/<id>`, `service/<id>`, `task/<id>`, `stack/<name>`, ...
    pub external_id: String,
    /// Its name.
    pub name: Option<String>,
    /// Its state.
    pub state: Option<String>,
    /// A node's role.
    pub role: Option<String>,
    /// A service's mode.
    pub service_mode: Option<String>,
    /// A service's desired replicas.
    pub desired_replicas: Option<f64>,
    /// A service's running replicas.
    pub running_replicas: Option<f64>,
    /// A service's or task's image.
    pub image: Option<String>,
    /// Its stack.
    pub stack_name: Option<String>,
    /// A task's service.
    pub service_name: Option<String>,
    /// A task's or volume's node.
    pub node_hostname: Option<String>,
    /// A network's or volume's driver.
    pub driver: Option<String>,
    /// Whether it is ready.
    pub is_ready: Option<bool>,
    /// What else the snapshot says of it.
    pub attributes: Option<Map<String, Value>>,
    /// When the snapshot saw it.
    pub last_seen_at: DateTime<Utc>,
}

impl SwarmResource {
    fn empty(kind: &'static str, external_id: String, last_seen_at: DateTime<Utc>) -> Self {
        Self {
            kind,
            external_id,
            name: None,
            state: None,
            role: None,
            service_mode: None,
            desired_replicas: None,
            running_replicas: None,
            image: None,
            stack_name: None,
            service_name: None,
            node_hostname: None,
            driver: None,
            is_ready: None,
            attributes: None,
            last_seen_at,
        }
    }
}

/// `canonicalDockerSwarmKind`, which is also Node's gate (`isInventoriedDockerSwarmKind`).
pub fn canonical_swarm_kind(kind: &str) -> Option<&'static str> {
    match trim_js(kind).to_lowercase().as_str() {
        "node" | "nodes" => Some("Node"),
        "service" | "services" => Some("Service"),
        "task" | "tasks" => Some("Task"),
        "stack" | "stacks" => Some("Stack"),
        "network" | "networks" => Some("Network"),
        "secret" | "secrets" => Some("Secret"),
        "config" | "configs" => Some("Config"),
        "volume" | "volumes" => Some("Volume"),
        _ => None,
    }
}

/// `extractDockerSwarmInventoryResource`: the object a snapshot record's body
/// describes (its JSON or OTLP map, or the `data` in it), or `None`.
pub fn extract_swarm_resource(
    kind: &str,
    body: &str,
    last_seen_at: DateTime<Utc>,
) -> Option<SwarmResource> {
    let canonical = canonical_swarm_kind(kind)?;
    let body = parse_log_body(body)?;
    let data = match body.get("data") {
        Some(Value::Object(inner)) => inner,
        _ => &body,
    };
    let last_seen_at = js_date(last_seen_at);
    match canonical {
        "Node" => parse_node(data, last_seen_at),
        "Service" => parse_service(data, last_seen_at),
        "Task" => parse_task(data, last_seen_at),
        "Stack" => parse_stack(data, last_seen_at),
        "Network" => parse_network(data, last_seen_at),
        "Secret" => parse_secret_or_config("Secret", data, last_seen_at),
        "Config" => parse_secret_or_config("Config", data, last_seen_at),
        _ => parse_volume(data, last_seen_at),
    }
}

/// `parseLogBody`: the body's JSON object, an OTLP map read as plain JSON.
fn parse_log_body(body: &str) -> Option<Map<String, Value>> {
    let written = json_in_a_record(body)?;
    let parsed = if is_otlp_kvlist_value(&written) {
        read_otlp_any_value(&written, 0)
    } else {
        written
    };
    match parsed {
        Value::Object(object) => Some(object),
        _ => None,
    }
}

fn otlp_field<'a>(wrapper: &'a Map<String, Value>, camel: &str, snake: &str) -> Option<&'a Value> {
    wrapper.get(camel).or_else(|| wrapper.get(snake))
}

/// `isOtlpKvlistValue`.
fn is_otlp_kvlist_value(value: &Value) -> bool {
    matches!(value, Value::Object(wrapper)
        if matches!(otlp_field(wrapper, "kvlistValue", "kvlist_value"), Some(Value::Object(_))))
}

/// JavaScript's `String(value)` for what a JSON value can be.
fn js_string_of(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => js_number_to_string(number.as_f64().unwrap_or(f64::NAN)),
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string_of(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// JavaScript's `Number(value)` for what a JSON value can be.
fn js_number_of(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => js_number(text),
        Value::Array(items) => match items.as_slice() {
            [] => 0.0,
            [only] => js_number(&js_string_of(only)),
            _ => f64::NAN,
        },
        Value::Object(_) => f64::NAN,
    }
}

/// `readOtlpAnyValue`: an OTLP value as the plain JSON it holds.
fn read_otlp_any_value(value: &Value, depth: usize) -> Value {
    let Value::Object(wrapper) = value else {
        return Value::Null;
    };
    if depth > OTLP_ANY_VALUE_MAX_DEPTH {
        return Value::Null;
    }
    if let Some(text) = otlp_field(wrapper, "stringValue", "string_value") {
        return Value::String(js_string_of(text));
    }
    for (camel, snake) in [("intValue", "int_value"), ("doubleValue", "double_value")] {
        if let Some(number) = otlp_field(wrapper, camel, snake) {
            return js_number_value(js_number_of(number));
        }
    }
    if let Some(flag) = otlp_field(wrapper, "boolValue", "bool_value") {
        return Value::Bool(matches!(flag, Value::Bool(true)) || flag.as_str() == Some("true"));
    }
    if let Some(Value::Object(kvlist)) = otlp_field(wrapper, "kvlistValue", "kvlist_value") {
        let mut result = Map::new();
        if let Some(Value::Array(entries)) = kvlist.get("values") {
            for entry in entries.iter().take(OTLP_ANY_VALUE_MAX_ENTRIES) {
                let Value::Object(pair) = entry else {
                    continue;
                };
                let Some(Value::String(key)) = pair.get("key") else {
                    continue;
                };
                if key == "__proto__" {
                    continue;
                }
                let item = pair
                    .get("value")
                    .map_or(Value::Null, |value| read_otlp_any_value(value, depth + 1));
                result.insert(key.clone(), item);
            }
        }
        return Value::Object(result);
    }
    if let Some(Value::Object(array)) = otlp_field(wrapper, "arrayValue", "array_value") {
        return match array.get("values") {
            Some(Value::Array(items)) => Value::Array(
                items
                    .iter()
                    .take(OTLP_ANY_VALUE_MAX_ENTRIES)
                    .map(|item| read_otlp_any_value(item, depth + 1))
                    .collect(),
            ),
            _ => Value::Array(Vec::new()),
        };
    }
    Value::Null
}

/// `readString`: text that is not white space alone (trimmed), or a number as text.
fn read_string(data: &Map<String, Value>, key: &str) -> Option<String> {
    match data.get(key) {
        Some(Value::String(text)) if !trim_js(text).is_empty() => Some(trim_js(text).to_string()),
        Some(Value::Number(number)) => {
            Some(js_number_to_string(number.as_f64().unwrap_or(f64::NAN)))
        }
        _ => None,
    }
}

/// `readCount`: a whole count sent as text, when it is a number from zero up.
fn read_count(data: &Map<String, Value>, key: &str) -> Option<f64> {
    let value = js_number(&read_string(data, key)?);
    (value.is_finite() && value >= 0.0).then_some(value)
}

fn text(value: Option<String>) -> Value {
    value.map_or(Value::Null, Value::String)
}

fn count(value: Option<f64>) -> Value {
    value.map_or(Value::Null, js_number_value)
}

fn read_id(data: &Map<String, Value>) -> Option<String> {
    read_string(data, "ID").or_else(|| read_string(data, "Id"))
}

/// `"x".split(sep)[0] || null` when the text holds `sep`.
fn first_part(value: &str, separator: char) -> Option<String> {
    value
        .split(separator)
        .next()
        .filter(|part| !part.is_empty())
        .map(str::to_string)
}

fn parse_node(data: &Map<String, Value>, last_seen_at: DateTime<Utc>) -> Option<SwarmResource> {
    let id = read_id(data)?;
    let mut node = SwarmResource::empty("Node", format!("node/{id}"), last_seen_at);
    node.name = read_string(data, "Hostname");
    node.state = read_string(data, "Status");
    node.is_ready = node
        .state
        .as_ref()
        .map(|state| state.to_lowercase() == "ready");
    let manager_status = read_string(data, "ManagerStatus");
    node.role = Some(
        if manager_status.is_some() {
            "manager"
        } else {
            "worker"
        }
        .to_string(),
    );
    let nano_cpus = read_count(data, "NanoCPUs");
    let memory_bytes = read_count(data, "MemoryBytes");
    let is_leader = manager_status
        .as_ref()
        .is_some_and(|status| status.to_lowercase() == "leader");
    let mut attributes = Map::new();
    attributes.insert(
        "availability".into(),
        text(read_string(data, "Availability")),
    );
    attributes.insert("managerStatus".into(), text(manager_status));
    attributes.insert(
        "engineVersion".into(),
        text(read_string(data, "EngineVersion")),
    );
    attributes.insert("tlsStatus".into(), text(read_string(data, "TLSStatus")));
    attributes.insert("isLeader".into(), Value::Bool(is_leader));
    attributes.insert("addr".into(), text(read_string(data, "Addr")));
    attributes.insert("message".into(), text(read_string(data, "Message")));
    attributes.insert(
        "cpus".into(),
        count(
            nano_cpus
                .filter(|cpus| *cpus > 0.0)
                .map(|cpus| cpus / 1_000_000_000.0),
        ),
    );
    attributes.insert(
        "memoryBytes".into(),
        count(memory_bytes.filter(|bytes| *bytes > 0.0)),
    );
    node.attributes = Some(attributes);
    Some(node)
}

/// `isDockerSwarmJobMode`.
fn is_job_mode(mode: Option<&str>) -> bool {
    matches!(
        trim_js(mode.unwrap_or_default()).to_lowercase().as_str(),
        "replicated-job" | "global-job"
    )
}

/// `parseReplicas`: the first `<running>/<desired>` in Docker's replica text.
fn parse_replicas(raw: Option<&str>) -> Option<(f64, f64)> {
    let raw = raw?;
    let bytes = raw.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if !bytes[index].is_ascii_digit() || (index > 0 && bytes[index - 1].is_ascii_digit()) {
            index += 1;
            continue;
        }
        let running_end = index + raw[index..].bytes().take_while(u8::is_ascii_digit).count();
        let after_running = raw[running_end..].trim_start_matches(is_js_whitespace);
        if let Some(after_slash) = after_running.strip_prefix('/') {
            let desired_text = after_slash.trim_start_matches(is_js_whitespace);
            let desired_len = desired_text.bytes().take_while(u8::is_ascii_digit).count();
            if desired_len > 0 {
                let running = raw[index..running_end].parse::<f64>().ok()?;
                let desired = desired_text[..desired_len].parse::<f64>().ok()?;
                return Some((running, desired));
            }
        }
        index = running_end;
    }
    None
}

fn parse_service(data: &Map<String, Value>, last_seen_at: DateTime<Utc>) -> Option<SwarmResource> {
    let id = read_id(data)?;
    let mut service = SwarmResource::empty("Service", format!("service/{id}"), last_seen_at);
    service.name = read_string(data, "Name");
    service.service_mode = read_string(data, "Mode");
    service.image = read_string(data, "Image");
    let replicas = parse_replicas(read_string(data, "Replicas").as_deref());
    service.running_replicas = replicas.map(|(running, _)| running);
    service.desired_replicas = replicas.map(|(_, desired)| desired);
    service.state = replicas.map(|(running, desired)| {
        format!(
            "{}/{}",
            js_number_to_string(running),
            js_number_to_string(desired)
        )
    });
    service.is_ready = if is_job_mode(service.service_mode.as_deref()) {
        None
    } else {
        replicas.map(|(running, desired)| running >= desired && desired > 0.0)
    };
    service.stack_name = read_string(data, "StackNamespace").or_else(|| {
        service
            .name
            .as_deref()
            .filter(|name| name.contains('_'))
            .and_then(|name| first_part(name, '_'))
    });
    let mut attributes = Map::new();
    attributes.insert("ports".into(), text(read_string(data, "Ports")));
    attributes.insert(
        "completedTasks".into(),
        count(read_count(data, "CompletedTasks")),
    );
    attributes.insert("createdAt".into(), text(read_string(data, "CreatedAt")));
    attributes.insert("updatedAt".into(), text(read_string(data, "UpdatedAt")));
    attributes.insert("updateState".into(), text(read_string(data, "UpdateState")));
    attributes.insert(
        "updateMessage".into(),
        text(read_string(data, "UpdateMessage")),
    );
    attributes.insert(
        "updateStartedAt".into(),
        text(read_string(data, "UpdateStartedAt")),
    );
    attributes.insert(
        "updateCompletedAt".into(),
        text(read_string(data, "UpdateCompletedAt")),
    );
    attributes.insert(
        "recentFailedTasks".into(),
        count(read_count(data, "RecentFailedTasks")),
    );
    attributes.insert(
        "lastTaskError".into(),
        text(read_string(data, "LastTaskError")),
    );
    attributes.insert(
        "lastTaskState".into(),
        text(read_string(data, "LastTaskState")),
    );
    attributes.insert(
        "lastTaskErrorAt".into(),
        text(read_string(data, "LastTaskErrorAt")),
    );
    attributes.insert(
        "lastTaskExitCode".into(),
        text(read_string(data, "LastTaskExitCode")),
    );
    service.attributes = Some(attributes);
    Some(service)
}

fn parse_task(data: &Map<String, Value>, last_seen_at: DateTime<Utc>) -> Option<SwarmResource> {
    let id = read_id(data)?;
    let mut task = SwarmResource::empty("Task", format!("task/{id}"), last_seen_at);
    task.name = read_string(data, "Name");
    task.image = read_string(data, "Image");
    task.node_hostname = read_string(data, "Node");
    let current_state = read_string(data, "CurrentState");
    task.state = current_state.as_deref().map(|state| {
        state
            .split(is_js_whitespace)
            .next()
            .unwrap_or_default()
            .to_lowercase()
    });
    task.is_ready = task.state.as_ref().map(|state| state == "running");
    task.service_name = read_string(data, "Service").or_else(|| {
        task.name
            .as_deref()
            .filter(|name| name.contains('.'))
            .and_then(|name| first_part(name, '.'))
    });
    task.stack_name = task
        .service_name
        .as_deref()
        .filter(|service| service.contains('_'))
        .and_then(|service| first_part(service, '_'));
    let mut attributes = Map::new();
    attributes.insert(
        "desiredState".into(),
        text(read_string(data, "DesiredState")),
    );
    attributes.insert("currentState".into(), text(current_state));
    attributes.insert("error".into(), text(read_string(data, "Error")));
    attributes.insert("since".into(), text(read_string(data, "Since")));
    attributes.insert("slot".into(), text(read_string(data, "Slot")));
    attributes.insert("containerId".into(), text(read_string(data, "ContainerID")));
    attributes.insert("exitCode".into(), text(read_string(data, "ExitCode")));
    task.attributes = Some(attributes);
    Some(task)
}

fn parse_stack(data: &Map<String, Value>, last_seen_at: DateTime<Utc>) -> Option<SwarmResource> {
    let name = read_string(data, "Name")?;
    let mut stack = SwarmResource::empty("Stack", format!("stack/{name}"), last_seen_at);
    stack.name = Some(name.clone());
    stack.stack_name = Some(name);
    let services = read_string(data, "Services");
    // `parseInt` of text that is not a number is NaN: Node wrote "NaN services".
    let service_count = services.as_deref().map(js_parse_int);
    stack.state = service_count.map(|count| {
        format!(
            "{} services",
            count.map_or_else(|| "NaN".to_string(), js_number_to_string)
        )
    });
    let mut attributes = Map::new();
    attributes.insert("serviceCount".into(), count(service_count.flatten()));
    attributes.insert(
        "orchestrator".into(),
        text(read_string(data, "Orchestrator")),
    );
    stack.attributes = Some(attributes);
    Some(stack)
}

fn parse_network(data: &Map<String, Value>, last_seen_at: DateTime<Utc>) -> Option<SwarmResource> {
    let id = read_id(data);
    let name = read_string(data, "Name");
    let key = id.or_else(|| name.clone())?;
    let mut network = SwarmResource::empty("Network", format!("network/{key}"), last_seen_at);
    network.name = name;
    network.driver = read_string(data, "Driver");
    let scope = read_string(data, "Scope");
    network.state = scope.clone();
    let mut attributes = Map::new();
    attributes.insert("scope".into(), text(scope));
    attributes.insert("internal".into(), text(read_string(data, "Internal")));
    attributes.insert("ipv6".into(), text(read_string(data, "IPv6")));
    network.attributes = Some(attributes);
    Some(network)
}

fn parse_secret_or_config(
    kind: &'static str,
    data: &Map<String, Value>,
    last_seen_at: DateTime<Utc>,
) -> Option<SwarmResource> {
    let id = read_id(data);
    let name = read_string(data, "Name");
    let key = id.or_else(|| name.clone())?;
    let mut resource =
        SwarmResource::empty(kind, format!("{}/{key}", kind.to_lowercase()), last_seen_at);
    resource.name = name;
    let mut attributes = Map::new();
    attributes.insert("createdAt".into(), text(read_string(data, "CreatedAt")));
    attributes.insert("updatedAt".into(), text(read_string(data, "UpdatedAt")));
    resource.attributes = Some(attributes);
    Some(resource)
}

fn parse_volume(data: &Map<String, Value>, last_seen_at: DateTime<Utc>) -> Option<SwarmResource> {
    let name = read_string(data, "Name")?;
    let node_hostname = read_string(data, "Node").or_else(|| read_string(data, "NodeHostname"));
    // Volumes are per node: the node keeps two nodes' volumes of one name apart.
    let external_id = match &node_hostname {
        Some(node) => format!("volume/{name}@{node}"),
        None => format!("volume/{name}"),
    };
    let mut volume = SwarmResource::empty("Volume", external_id, last_seen_at);
    volume.name = Some(name);
    volume.driver = read_string(data, "Driver");
    volume.node_hostname = node_hostname;
    volume.state = read_string(data, "Scope");
    let mut attributes = Map::new();
    attributes.insert("scope".into(), text(read_string(data, "Scope")));
    attributes.insert("mountpoint".into(), text(read_string(data, "Mountpoint")));
    attributes.insert("sizeBytes".into(), count(read_count(data, "SizeBytes")));
    attributes.insert(
        "diskTotalBytes".into(),
        count(read_count(data, "DiskTotalBytes")),
    );
    attributes.insert(
        "diskAvailableBytes".into(),
        count(read_count(data, "DiskAvailableBytes")),
    );
    volume.attributes = Some(attributes);
    Some(volume)
}

/// A task's latest readings in one request (`DockerSwarmTaskMetricBufferEntry`).
#[derive(Debug, Clone, PartialEq)]
pub struct SwarmTaskReading {
    /// `task/<id>`.
    pub external_id: String,
    /// Its latest CPU, in percent.
    pub cpu_percent: Option<f64>,
    /// Its latest memory, in bytes.
    pub memory_bytes: Option<f64>,
    /// Its latest memory, in percent.
    pub memory_percent: Option<f64>,
    /// The time of its latest reading.
    pub observed_at: DateTime<Utc>,
}

/// `bufferDockerSwarmTaskMetric` for every reading of one resource: a task container
/// is named `<service>.<slot|node>.<task id>`.
pub fn observe_task_metrics(
    readings: &mut BTreeMap<String, SwarmTaskReading>,
    resource_metrics: &ResourceMetrics,
    received_at: DateTime<Utc>,
) {
    let attributes: &[KeyValue] = resource_metrics
        .resource
        .as_ref()
        .map(|resource| resource.attributes.as_slice())
        .unwrap_or_default();
    let Some(container_name) = resource_text(attributes, "container.name") else {
        return;
    };
    let segments: Vec<&str> = container_name.split('.').collect();
    if segments.len() < 3 {
        return;
    }
    let Some(task_id) = segments.last().filter(|id| !id.is_empty()) else {
        return;
    };
    let external_id = format!("task/{task_id}");
    for (name, unit, point) in number_points(resource_metrics, &SWARM_TASK_METRIC_NAMES) {
        let Some(value) = point_value(point) else {
            continue;
        };
        let reading = SwarmTaskReading {
            external_id: external_id.clone(),
            cpu_percent: (name == "container.cpu.utilization")
                .then(|| cpu_value_to_percent(value, unit.as_deref())),
            memory_bytes: (name == "container.memory.usage.total").then(|| value.trunc().max(0.0)),
            memory_percent: (name == "container.memory.percent").then_some(value),
            observed_at: point_time(point, received_at),
        };
        fold_task_reading(readings, reading);
    }
}

/// `foldDockerSwarmTaskSnapshot`.
fn fold_task_reading(readings: &mut BTreeMap<String, SwarmTaskReading>, reading: SwarmTaskReading) {
    let Some(existing) = readings.get_mut(&reading.external_id) else {
        readings.insert(reading.external_id.clone(), reading);
        return;
    };
    let newer = reading.observed_at >= existing.observed_at;
    if reading.cpu_percent.is_some() && newer {
        existing.cpu_percent = reading.cpu_percent;
    }
    if reading.memory_bytes.is_some() && newer {
        existing.memory_bytes = reading.memory_bytes;
    }
    if reading.memory_percent.is_some() && newer {
        existing.memory_percent = reading.memory_percent;
    }
    if reading.observed_at > existing.observed_at {
        existing.observed_at = reading.observed_at;
    }
}

/// What a request says of its Swarm clusters, by cluster row id.
#[derive(Debug, Default)]
pub struct SwarmInventory {
    /// Snapshot objects, in the order they came.
    pub resources: BTreeMap<String, Vec<SwarmResource>>,
    /// Task readings, by task.
    pub task_readings: BTreeMap<String, BTreeMap<String, SwarmTaskReading>>,
}

impl SwarmInventory {
    /// Whether it holds nothing to write.
    pub fn is_empty(&self) -> bool {
        self.resources.values().all(Vec::is_empty)
            && self.task_readings.values().all(BTreeMap::is_empty)
    }

    /// Writes the snapshot objects and, from them, the cluster's counts. Never
    /// fails: a failure is logged.
    pub async fn flush_resources(self, pool: &PgPool, project_id: &str) {
        for (cluster_id, resources) in self.resources {
            if resources.is_empty() {
                continue;
            }
            let rows = sanitized_resources(resources);
            if let Err(err) = upsert_swarm_resources(pool, project_id, &cluster_id, &rows).await {
                tracing::error!(
                    cluster_id,
                    error = %err,
                    "Error upserting DockerSwarmResource inventory for cluster {cluster_id}"
                );
                continue;
            }
            let counts = SwarmClusterCounts::of(&rows);
            heartbeat::write_heartbeat(
                pool,
                &DOCKER_SWARM_CLUSTER,
                &cluster_id,
                &counts.metadata(),
                &counts.fingerprint(),
            )
            .await;
        }
    }

    /// Writes the tasks' latest readings onto their rows, at most once a window per
    /// task. Never fails: a failure is logged.
    pub async fn flush_task_readings(self, pool: &PgPool, project_id: &str) {
        let throttle = SnapshotThrottle::global();
        for (cluster_id, readings) in self.task_readings {
            if readings.is_empty() {
                continue;
            }
            let selection = throttle
                .filter_due(
                    "docker-swarm-task",
                    readings.into_values().collect(),
                    |reading: &SwarmTaskReading| format!("{cluster_id}:{}", reading.external_id),
                    |_| "1".to_string(),
                )
                .await;
            if selection.due.is_empty() {
                continue;
            }
            match update_task_metrics(pool, project_id, &cluster_id, &selection.due).await {
                Ok(()) => selection.commit(),
                Err(err) => {
                    selection.release().await;
                    tracing::warn!(
                        cluster_id,
                        error = %err,
                        "Docker Swarm task metric writeback failed for cluster {cluster_id}"
                    );
                }
            }
        }
    }
}

/// A Swarm cluster's counts from one snapshot: only the kinds it carried.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SwarmClusterCounts {
    /// `nodeCount`.
    pub node_count: Option<i32>,
    /// `readyNodeCount`.
    pub ready_node_count: Option<i32>,
    /// `managerNodeCount`.
    pub manager_node_count: Option<i32>,
    /// `serviceCount`.
    pub service_count: Option<i32>,
    /// `taskCount`.
    pub task_count: Option<i32>,
    /// `runningTaskCount`.
    pub running_task_count: Option<i32>,
    /// `stackCount`.
    pub stack_count: Option<i32>,
    /// `networkCount`.
    pub network_count: Option<i32>,
}

impl SwarmClusterCounts {
    /// The counts of the kinds `rows` hold; a kind they do not hold is left as it was.
    pub fn of(rows: &[SwarmResource]) -> Self {
        let count = |test: &dyn Fn(&SwarmResource) -> bool| -> i32 {
            i32::try_from(rows.iter().filter(|row| test(row)).count()).unwrap_or(i32::MAX)
        };
        let saw = |kind: &str| rows.iter().any(|row| row.kind == kind);
        let mut counts = Self::default();
        if saw("Node") {
            counts.node_count = Some(count(&|row| row.kind == "Node"));
            counts.ready_node_count = Some(count(&|row| {
                row.kind == "Node" && row.is_ready == Some(true)
            }));
            counts.manager_node_count = Some(count(&|row| {
                row.kind == "Node" && row.role.as_deref() == Some("manager")
            }));
        }
        if saw("Service") {
            counts.service_count = Some(count(&|row| row.kind == "Service"));
        }
        if saw("Task") {
            counts.task_count = Some(count(&|row| row.kind == "Task"));
            counts.running_task_count = Some(count(&|row| {
                row.kind == "Task" && row.is_ready == Some(true)
            }));
        }
        if saw("Stack") {
            counts.stack_count = Some(count(&|row| row.kind == "Stack"));
        }
        if saw("Network") {
            counts.network_count = Some(count(&|row| row.kind == "Network"));
        }
        counts
    }

    fn columns(&self) -> [(&'static str, Option<i32>); 8] {
        [
            ("nodeCount", self.node_count),
            ("readyNodeCount", self.ready_node_count),
            ("managerNodeCount", self.manager_node_count),
            ("serviceCount", self.service_count),
            ("taskCount", self.task_count),
            ("runningTaskCount", self.running_task_count),
            ("stackCount", self.stack_count),
            ("networkCount", self.network_count),
        ]
    }

    /// The counts `updateLastSeen` writes (a zero too).
    pub fn metadata(&self) -> Vec<(&'static str, MetadataValue)> {
        self.columns()
            .into_iter()
            .filter_map(|(column, value)| {
                value.map(|value| (column, MetadataValue::Integer(value)))
            })
            .collect()
    }

    /// `updateLastSeen`'s `extrasFingerprint`: the SHA-1 of its extras as
    /// `JSON.stringify` wrote them (no versions from a snapshot).
    pub fn fingerprint(&self) -> String {
        let mut json = String::from(r#"{"dockerVersion":null,"swarmId":null,"agentVersion":null"#);
        for (column, value) in self.columns() {
            json.push_str(&format!(
                r#","{column}":{}"#,
                value.map_or_else(
                    || "null".to_string(),
                    |value| js_number_to_json(f64::from(value))
                )
            ));
        }
        json.push('}');
        hex::encode(Sha1::digest(json.as_bytes()))
    }
}

/// `sanitizeResource`, and one row per object: a statement may not write a row
/// twice, so of one object sent twice the newest is kept.
fn sanitized_resources(resources: Vec<SwarmResource>) -> Vec<SwarmResource> {
    let mut rows: Vec<SwarmResource> = Vec::with_capacity(resources.len());
    let mut index_of: BTreeMap<(&'static str, String), usize> = BTreeMap::new();
    for resource in resources {
        let sanitized = SwarmResource {
            external_id: short_text(&resource.external_id),
            name: resource.name.as_deref().map(short_text),
            state: resource.state.as_deref().map(short_text),
            role: resource.role.as_deref().map(short_text),
            service_mode: resource.service_mode.as_deref().map(short_text),
            image: resource.image.as_deref().map(long_text),
            stack_name: resource.stack_name.as_deref().map(short_text),
            service_name: resource.service_name.as_deref().map(short_text),
            node_hostname: resource.node_hostname.as_deref().map(short_text),
            driver: resource.driver.as_deref().map(short_text),
            ..resource
        };
        if sanitized.external_id != resource.external_id {
            tracing::warn!(
                "DockerSwarmResource externalId exceeds 100 chars; truncated to \"{}\".",
                sanitized.external_id
            );
        }
        let key = (sanitized.kind, sanitized.external_id.clone());
        match index_of.get(&key) {
            Some(&index) => {
                if rows
                    .get(index)
                    .is_some_and(|kept| sanitized.last_seen_at >= kept.last_seen_at)
                {
                    rows[index] = sanitized;
                }
            }
            None => {
                index_of.insert(key, rows.len());
                rows.push(sanitized);
            }
        }
    }
    rows
}

/// A replica count as the integer column holds it.
fn replicas(value: Option<f64>) -> Option<i32> {
    value.and_then(|value| {
        let value = value.trunc();
        (value >= f64::from(i32::MIN) && value <= f64::from(i32::MAX)).then_some(value as i32)
    })
}

/// `DockerSwarmResourceService.bulkUpsert`.
pub async fn upsert_swarm_resources(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    rows: &[SwarmResource],
) -> Result<(), InventoryWriteError> {
    let project = parse_id(project_id)?;
    let cluster = parse_id(cluster_id)?;
    for chunk in rows.chunks(UPSERT_BATCH_SIZE) {
        let mut query = QueryBuilder::<Postgres>::new(
            r#"INSERT INTO "DockerSwarmResource" ("projectId", "dockerSwarmClusterId", "kind", "externalId", "name", "state", "role", "serviceMode", "desiredReplicas", "runningReplicas", "image", "stackName", "serviceName", "nodeHostname", "driver", "isReady", "attributes", "lastSeenAt", "version",
                "createdByActorType") "#,
        );
        query.push_values(chunk, |mut row, resource| {
            row.push_bind(project)
                .push_bind(cluster)
                .push_bind(resource.kind)
                .push_bind(&resource.external_id)
                .push_bind(resource.name.as_deref())
                .push_bind(resource.state.as_deref())
                .push_bind(resource.role.as_deref())
                .push_bind(resource.service_mode.as_deref())
                .push_bind(replicas(resource.desired_replicas))
                .push_bind(replicas(resource.running_replicas))
                .push_bind(resource.image.as_deref())
                .push_bind(resource.stack_name.as_deref())
                .push_bind(resource.service_name.as_deref())
                .push_bind(resource.node_hostname.as_deref())
                .push_bind(resource.driver.as_deref())
                .push_bind(resource.is_ready)
                .push_bind(
                    resource
                        .attributes
                        .as_ref()
                        .map(|attributes| Value::Object(attributes.clone()).to_string()),
                )
                .push_unseparated("::jsonb")
                .push_bind(resource.last_seen_at)
                .push_bind(0_i32)
                .push("'System'");
        });
        let coalesced: String = [
            "name",
            "state",
            "role",
            "serviceMode",
            "desiredReplicas",
            "runningReplicas",
            "image",
            "stackName",
            "serviceName",
            "nodeHostname",
            "driver",
            "isReady",
        ]
        .iter()
        .map(|column| {
            format!(
                r#""{column}" = COALESCE(EXCLUDED."{column}", "DockerSwarmResource"."{column}"), "#
            )
        })
        .collect();
        query.push(format!(
            r#" ON CONFLICT ("projectId", "dockerSwarmClusterId", "kind", "externalId") DO UPDATE SET
              {coalesced}
              "attributes" = CASE
                WHEN EXCLUDED."attributes" IS NULL OR EXCLUDED."attributes" = "DockerSwarmResource"."attributes"
                  THEN "DockerSwarmResource"."attributes"
                ELSE EXCLUDED."attributes"
              END,
              "lastSeenAt" = EXCLUDED."lastSeenAt",
              "updatedAt" = CASE WHEN {changed} THEN now() ELSE "DockerSwarmResource"."updatedAt" END
            WHERE EXCLUDED."lastSeenAt" >= "DockerSwarmResource"."lastSeenAt""#,
            changed = coalesced_columns_changed_sql(
                "DockerSwarmResource",
                &[
                    "name",
                    "state",
                    "role",
                    "serviceMode",
                    "desiredReplicas",
                    "runningReplicas",
                    "image",
                    "stackName",
                    "serviceName",
                    "nodeHostname",
                    "driver",
                    "isReady",
                    "attributes",
                ],
            ),
        ));
        query.build().execute(pool).await?;
    }
    Ok(())
}

/// `DockerSwarmResourceService.bulkUpdateLatestMetrics` for tasks: their rows'
/// latest readings, never written over by an older reading. A task not inventoried
/// yet is left for the next snapshot.
pub async fn update_task_metrics(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    readings: &[SwarmTaskReading],
) -> Result<(), InventoryWriteError> {
    let project = parse_id(project_id)?;
    let cluster = parse_id(cluster_id)?;
    for chunk in readings.chunks(UPSERT_BATCH_SIZE) {
        let mut query = QueryBuilder::<Postgres>::new(
            r#"UPDATE "DockerSwarmResource" AS p SET
              "latestCpuPercent" = COALESCE(v."cpu", p."latestCpuPercent"),
              "latestMemoryBytes" = COALESCE(v."mem", p."latestMemoryBytes"),
              "maxMemoryBytes" = COALESCE(v."maxMem", p."maxMemoryBytes"),
              "latestMemoryPercent" = COALESCE(v."memPct", p."latestMemoryPercent"),
              "metricsUpdatedAt" = v."observedAt",
              "updatedAt" = now()
            FROM (VALUES "#,
        );
        let mut rows = query.separated(", ");
        for reading in chunk {
            rows.push("(");
            rows.push_bind_unseparated(short_text("Task"));
            rows.push_unseparated(", ");
            rows.push_bind_unseparated(short_text(&reading.external_id));
            rows.push_unseparated(", ");
            rows.push_bind_unseparated(reading.cpu_percent.map(js_number_to_string));
            rows.push_unseparated("::numeric, ");
            rows.push_bind_unseparated(reading.memory_bytes.map(|bytes| format!("{bytes:.0}")));
            rows.push_unseparated("::bigint, NULL::bigint, ");
            rows.push_bind_unseparated(reading.memory_percent.map(js_number_to_string));
            rows.push_unseparated("::numeric, ");
            rows.push_bind_unseparated(reading.observed_at);
            rows.push_unseparated("::timestamptz)");
        }
        query.push(
            r#") AS v("kind", "externalId", "cpu", "mem", "maxMem", "memPct", "observedAt")
            WHERE p."projectId" = "#,
        );
        query
            .push_bind(project)
            .push(r#" AND p."dockerSwarmClusterId" = "#)
            .push_bind(cluster)
            .push(
                r#" AND p."kind" = v."kind" AND p."externalId" = v."externalId"
              AND (p."metricsUpdatedAt" IS NULL OR v."observedAt" >= p."metricsUpdatedAt")"#,
            );
        query.build().execute(pool).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at() -> DateTime<Utc> {
        DateTime::<Utc>::from_timestamp_millis(1_790_298_620_523).unwrap_or_default()
    }

    fn extract(kind: &str, body: Value) -> Option<SwarmResource> {
        extract_swarm_resource(kind, &body.to_string(), at())
    }

    fn envelope(kind: &str, data: Value) -> Value {
        json!({ "oneuptime.dockerswarm.kind": kind, "data": data })
    }

    #[test]
    fn reads_only_the_modeled_kinds_and_objects() {
        assert_eq!(canonical_swarm_kind(" Nodes "), Some("Node"));
        assert_eq!(canonical_swarm_kind("CONFIGS"), Some("Config"));
        assert_eq!(canonical_swarm_kind("Container"), None);
        assert_eq!(canonical_swarm_kind(""), None);
        assert!(extract_swarm_resource("Node", "this is not json {", at()).is_none());
        assert!(extract_swarm_resource("Node", "[1,2,3]", at()).is_none());
        assert!(extract_swarm_resource("Node", "42", at()).is_none());
        assert!(extract("Node", json!({})).is_none());
        assert!(extract("Node", envelope("Node", json!({ "Hostname": "no-id" }))).is_none());
        // A bare payload, without the envelope.
        let stack = extract("Stack", json!({ "Name": "web", "Services": "2" }));
        assert_eq!(stack.map(|s| s.external_id), Some("stack/web".to_string()));
    }

    #[test]
    fn reads_nodes_as_node_did() -> Result<(), String> {
        let leader = extract(
            "Node",
            envelope(
                "Node",
                json!({ "ID": "abc123", "Hostname": "mgr-1", "Status": "Ready", "Availability": "Active",
                        "ManagerStatus": "Leader", "EngineVersion": "24.0.7", "TLSStatus": "Ready",
                        "NanoCPUs": "4000000000", "MemoryBytes": "8589934592" }),
            ),
        );
        let leader = leader.ok_or("a leader node is read")?;
        assert_eq!(leader.external_id, "node/abc123");
        assert_eq!(leader.name.as_deref(), Some("mgr-1"));
        assert_eq!(leader.is_ready, Some(true));
        assert_eq!(leader.role.as_deref(), Some("manager"));
        let attributes = Value::Object(leader.attributes.unwrap_or_default());
        assert_eq!(attributes["isLeader"], json!(true));
        assert_eq!(attributes["cpus"].to_string(), "4");
        assert_eq!(attributes["memoryBytes"].to_string(), "8589934592");
        assert_eq!(attributes["message"], Value::Null);

        let worker = extract(
            "Node",
            envelope(
                "Node",
                json!({ "Id": "w1", "Status": "Down", "ManagerStatus": "", "NanoCPUs": "0" }),
            ),
        );
        let worker = worker.ok_or("a worker node is read")?;
        assert_eq!(worker.external_id, "node/w1");
        assert_eq!(worker.role.as_deref(), Some("worker"));
        assert_eq!(worker.is_ready, Some(false));
        let attributes = Value::Object(worker.attributes.unwrap_or_default());
        assert_eq!(attributes["isLeader"], json!(false));
        assert_eq!(attributes["managerStatus"], Value::Null);
        assert_eq!(attributes["cpus"], Value::Null);
        Ok(())
    }

    #[test]
    fn reads_services_replicas_and_stacks_as_node_did() {
        let service = |replicas: &str, name: &str, mode: &str| {
            extract(
                "Service",
                envelope(
                    "Service",
                    json!({ "ID": "svc1", "Name": name, "Mode": mode, "Replicas": replicas, "Image": "nginx:latest" }),
                ),
            )
        };
        let partial = service("3/5", "api", "replicated");
        assert_eq!(
            partial.as_ref().and_then(|s| s.state.clone()).as_deref(),
            Some("3/5")
        );
        assert_eq!(partial.as_ref().and_then(|s| s.is_ready), Some(false));
        assert_eq!(partial.as_ref().and_then(|s| s.stack_name.clone()), None);
        let converged = service("5/5 (max 2 per node)", "mystack_api", "replicated");
        assert_eq!(converged.as_ref().and_then(|s| s.is_ready), Some(true));
        assert_eq!(
            converged
                .as_ref()
                .and_then(|s| s.stack_name.clone())
                .as_deref(),
            Some("mystack")
        );
        assert_eq!(
            service("0/0", "api", "replicated").and_then(|s| s.is_ready),
            Some(false)
        );
        let job = service("1/1", "api", "replicated-job");
        assert_eq!(job.as_ref().and_then(|s| s.is_ready), None);
        assert_eq!(job.and_then(|s| s.running_replicas), Some(1.0));
        let unknown = service("n/a", "api", "replicated");
        assert_eq!(unknown.as_ref().and_then(|s| s.state.clone()), None);
        assert_eq!(unknown.and_then(|s| s.is_ready), None);
        assert_eq!(parse_replicas(Some("running 07 / 3")), Some((7.0, 3.0)));
        assert_eq!(parse_replicas(Some("1x2/3")), Some((2.0, 3.0)));

        let stack = extract(
            "Stack",
            envelope("Stack", json!({ "Name": "shop", "Services": "abc" })),
        );
        assert_eq!(
            stack.as_ref().and_then(|s| s.state.clone()).as_deref(),
            Some("NaN services")
        );
        let attributes = Value::Object(stack.and_then(|s| s.attributes).unwrap_or_default());
        assert_eq!(attributes["serviceCount"], Value::Null);
    }

    #[test]
    fn reads_tasks_networks_secrets_and_volumes_as_node_did() -> Result<(), String> {
        let task = extract(
            "Task",
            envelope(
                "Task",
                json!({ "ID": "t1", "Name": "shop_api.1", "CurrentState": "Running 2 hours ago", "Node": "node-a", "ExitCode": 0 }),
            ),
        );
        let task = task.ok_or("a task is read")?;
        assert_eq!(task.state.as_deref(), Some("running"));
        assert_eq!(task.is_ready, Some(true));
        assert_eq!(task.service_name.as_deref(), Some("shop_api"));
        assert_eq!(task.stack_name.as_deref(), Some("shop"));
        let attributes = Value::Object(task.attributes.unwrap_or_default());
        // A number is read as its text.
        assert_eq!(attributes["exitCode"], json!("0"));

        let network = extract(
            "Network",
            envelope(
                "Network",
                json!({ "Name": "ingress", "Driver": "overlay", "Scope": "swarm" }),
            ),
        );
        assert_eq!(
            network.as_ref().map(|n| n.external_id.as_str()),
            Some("network/ingress")
        );
        assert_eq!(network.and_then(|n| n.state).as_deref(), Some("swarm"));
        let secret = extract(
            "Secret",
            envelope("Secret", json!({ "ID": "s1", "Name": "db" })),
        );
        assert_eq!(secret.map(|s| s.external_id), Some("secret/s1".to_string()));
        let volume = extract(
            "Volume",
            envelope(
                "Volume",
                json!({ "Name": "data", "Node": "node-a", "SizeBytes": 2048, "DiskTotalBytes": "x" }),
            ),
        );
        assert_eq!(
            volume.as_ref().map(|v| v.external_id.as_str()),
            Some("volume/data@node-a")
        );
        let attributes = Value::Object(volume.and_then(|v| v.attributes).unwrap_or_default());
        assert_eq!(attributes["sizeBytes"].to_string(), "2048");
        assert_eq!(attributes["diskTotalBytes"], Value::Null);
        Ok(())
    }

    #[test]
    fn reads_an_otlp_map_body_as_the_swarm_agent_sends_it() -> Result<(), String> {
        let body = json!({ "kvlistValue": { "values": [
            { "key": "ID", "value": { "stringValue": "n1" } },
            { "key": "Hostname", "value": { "stringValue": "worker-1" } },
            { "key": "Status", "value": { "stringValue": "ready" } },
            { "key": "NanoCPUs", "value": { "intValue": "2000000000" } },
            { "key": "MemoryBytes", "value": { "doubleValue": 1024.0 } },
            { "key": "__proto__", "value": { "stringValue": "x" } },
        ] } });
        let node = extract_swarm_resource("Node", &body.to_string(), at());
        let node = node.ok_or("an OTLP map body is read")?;
        assert_eq!(node.external_id, "node/n1");
        assert_eq!(node.is_ready, Some(true));
        let attributes = Value::Object(node.attributes.unwrap_or_default());
        assert_eq!(attributes["cpus"].to_string(), "2");
        assert_eq!(attributes["memoryBytes"].to_string(), "1024");
        Ok(())
    }

    #[test]
    fn counts_only_the_kinds_a_snapshot_carried() {
        let node = |id: &str, ready: bool, role: &str| SwarmResource {
            is_ready: Some(ready),
            role: Some(role.to_string()),
            ..SwarmResource::empty("Node", format!("node/{id}"), at())
        };
        let task = |id: &str, ready: bool| SwarmResource {
            is_ready: Some(ready),
            ..SwarmResource::empty("Task", format!("task/{id}"), at())
        };
        let counts = SwarmClusterCounts::of(&[
            node("a", true, "manager"),
            node("b", false, "worker"),
            task("x", true),
            task("y", false),
        ]);
        assert_eq!(counts.node_count, Some(2));
        assert_eq!(counts.ready_node_count, Some(1));
        assert_eq!(counts.manager_node_count, Some(1));
        assert_eq!(counts.task_count, Some(2));
        assert_eq!(counts.running_task_count, Some(1));
        assert_eq!(counts.service_count, None);
        assert_eq!(counts.metadata().len(), 5);
        // Node: sha1 of JSON.stringify of the extras, versions null.
        let expected = hex::encode(Sha1::digest(
            br#"{"dockerVersion":null,"swarmId":null,"agentVersion":null,"nodeCount":2,"readyNodeCount":1,"managerNodeCount":1,"serviceCount":null,"taskCount":2,"runningTaskCount":1,"stackCount":null,"networkCount":null}"#,
        ));
        assert_eq!(counts.fingerprint(), expected);
    }

    #[test]
    fn keeps_the_newest_of_an_object_sent_twice() {
        let older = SwarmResource {
            name: Some("old".into()),
            ..SwarmResource::empty("Node", "node/a".into(), at())
        };
        let newer = SwarmResource {
            name: Some("new".into()),
            last_seen_at: at() + chrono::Duration::seconds(5),
            ..SwarmResource::empty("Node", "node/a".into(), at())
        };
        let rows = sanitized_resources(vec![newer, older]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name.as_deref(), Some("new"));
    }
}
