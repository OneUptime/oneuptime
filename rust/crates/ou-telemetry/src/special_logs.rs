//! Special telemetry log parsers and stampers matching Node's `OtelLogsIngestService.ts`:
//! - OTLP structured `AnyValue` body serialization (`{"kvlistValue":{"values":[...]}}`)
//! - Kubernetes object snapshot trimming (`managedFields`, `last-applied-configuration`)
//!   and 1-hour unchanged-snapshot deduplication
//! - Kubernetes Event stamping (`events.k8s.io/v1` and `core/v1`)
//! - OpenShift `ClusterOperator` / `ClusterVersion` status stamping
//! - Proxmox VE webhook notification severity & `vzdump` backup guest parsing
//! - OpenStack service log parsing (`oslo.log` text/JSON/journald) and mandatory
//!   linear-time secret redaction
//! - Apple MetricKit diagnostic `event.name` stamping
//! - GenAI message attribute preservation for scrubbing

use crate::inventory::openstack::notifications::OpenStackEvent;
use crate::openstack_logs::stamp_openstack_log_record;
use crate::otlp_codec::{AnyValue, KeyValue, LogItemV3};
use crate::stack_trace_parser::{read_metrickit_diagnostic_name, LOG_EVENT_NAME_ATTRIBUTE};
use crate::swift_demangle::js_trim;
use crate::unpacked::json_in_a_record;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

const MAX_KUBERNETES_EVENT_BODY_LENGTH: usize = 256 * 1024;
pub(crate) const MAX_OPENSTACK_LOG_BODY_LENGTH: usize = 1024 * 1024;
const MAX_PROXMOX_BACKUP_ROWS: usize = 10_000;
const K8S_SNAPSHOT_DEDUP_TTL: Duration = Duration::from_secs(60 * 60);
const K8S_SNAPSHOT_DEDUP_MAX_ENTRIES: usize = 50_000;

/// Replacement written by mandatory OpenStack log secret redaction.
pub const OPENSTACK_SCRUBBED_VALUE: &str = "[REDACTED]";

/// Attributes whose JSON-encoded structured values must stay as a single JSON
/// text string so scrub rules and LLM conversation readers find prompts/messages.
pub fn is_genai_json_text_attribute(key: &str) -> bool {
    matches!(
        key,
        "gen_ai.input.messages"
            | "gen_ai.output.messages"
            | "gen_ai.system_instructions"
            | "gen_ai.tool.definitions"
            | "gen_ai.prompt"
            | "gen_ai.completion"
            | "gen_ai.tool.call.arguments"
            | "gen_ai.tool.call.result"
            | "llm.prompts"
            | "llm.completions"
            | "content"
            | "message"
            | "tool_calls"
    )
}

/// Converts an OTLP `AnyValue` into its canonical OTLP JSON representation
/// (`{"stringValue": ...}`, `{"kvlistValue": {"values": [...]}}`, etc.), matching
/// what Node's `JSON.stringify(log["body"])` stored for map/list bodies so the
/// Dashboard's `parseKubernetesEventFromLogBody` and `KubernetesObjectParser` read it.
pub fn any_value_to_otlp_json(value: &AnyValue) -> Value {
    match value {
        AnyValue::Empty => Value::Null,
        AnyValue::String(s) => json!({ "stringValue": s }),
        AnyValue::Bool(b) => json!({ "boolValue": b }),
        AnyValue::Int(i) => json!({ "intValue": i.to_string() }),
        AnyValue::Double(d) => json!({ "doubleValue": d }),
        AnyValue::Bytes(b) => json!({ "bytesValue": hex::encode(b) }),
        AnyValue::Array(items) => json!({
            "arrayValue": {
                "values": items.iter().map(any_value_to_otlp_json).collect::<Vec<_>>()
            }
        }),
        AnyValue::KvList(kvs) => json!({
            "kvlistValue": {
                "values": kvs.iter().map(|kv| {
                    json!({
                        "key": kv.key,
                        "value": any_value_to_otlp_json(&kv.value)
                    })
                }).collect::<Vec<_>>()
            }
        }),
    }
}

/// Serializes a log record's `body` matching Node's `OtelLogsIngestService`:
/// string bodies stay plain strings; structured `KvList`/`Array` bodies keep
/// OTLP JSON form (`{"kvlistValue":{"values":[...]}}`).
pub fn log_body_to_stored_string(value: &AnyValue) -> String {
    match value {
        AnyValue::Empty => String::new(),
        AnyValue::String(s) => s.clone(),
        AnyValue::Bool(b) => b.to_string(),
        AnyValue::Int(i) => i.to_string(),
        AnyValue::Double(d) => d.to_string(),
        AnyValue::Bytes(b) => hex::encode(b),
        AnyValue::Array(_) | AnyValue::KvList(_) => {
            serde_json::to_string(&any_value_to_otlp_json(value)).unwrap_or_default()
        }
    }
}

/// Converts an OTLP JSON `kvlistValue` (camelCase or snake_case) or plain JSON object
/// into a plain `serde_json::Value` tree for parsing Kubernetes / OpenShift objects.
pub fn otlp_kv_json_to_plain(val: &Value) -> Value {
    match val {
        Value::Object(obj) => {
            if let Some(s) = obj.get("stringValue").or_else(|| obj.get("string_value")) {
                return s.clone();
            }
            if let Some(i) = obj.get("intValue").or_else(|| obj.get("int_value")) {
                if let Some(n) = i.as_i64() {
                    return Value::Number(n.into());
                }
                if let Some(s) = i.as_str() {
                    if let Ok(n) = s.parse::<i64>() {
                        return Value::Number(n.into());
                    }
                    return Value::String(s.to_string());
                }
                return i.clone();
            }
            if let Some(d) = obj.get("doubleValue").or_else(|| obj.get("double_value")) {
                return d.clone();
            }
            if let Some(b) = obj.get("boolValue").or_else(|| obj.get("bool_value")) {
                return b.clone();
            }
            if let Some(arr) = obj
                .get("arrayValue")
                .or_else(|| obj.get("array_value"))
                .and_then(|v| v.get("values"))
                .and_then(Value::as_array)
            {
                return Value::Array(arr.iter().map(otlp_kv_json_to_plain).collect());
            }
            if let Some(kvs) = obj
                .get("kvlistValue")
                .or_else(|| obj.get("kvlist_value"))
                .and_then(|v| v.get("values"))
                .and_then(Value::as_array)
            {
                let mut map = Map::new();
                for entry in kvs {
                    if let Some(k) = entry.get("key").and_then(Value::as_str) {
                        let v = entry
                            .get("value")
                            .map(otlp_kv_json_to_plain)
                            .unwrap_or(Value::Null);
                        map.insert(k.to_string(), v);
                    }
                }
                return Value::Object(map);
            }
            let mut map = Map::new();
            for (k, v) in obj {
                map.insert(k.clone(), otlp_kv_json_to_plain(v));
            }
            Value::Object(map)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(otlp_kv_json_to_plain).collect()),
        other => other.clone(),
    }
}

/// Strips `metadata.managedFields` and `metadata.annotations["kubectl.kubernetes.io/last-applied-configuration"]`
/// from a Kubernetes object `AnyValue` body before serialization (`#12489`).
pub fn trim_kubernetes_object_any_value(value: &mut AnyValue) {
    let AnyValue::KvList(kvs) = value else {
        return;
    };
    // Watch wrapper: { type: "MODIFIED", object: { metadata: ... } }
    if let Some(obj_kv) = kvs.iter_mut().find(|kv| kv.key == "object") {
        trim_kubernetes_metadata_kv(&mut obj_kv.value);
    } else {
        trim_kubernetes_metadata_kv_slice(kvs);
    }
}

fn trim_kubernetes_metadata_kv(value: &mut AnyValue) {
    if let AnyValue::KvList(kvs) = value {
        trim_kubernetes_metadata_kv_slice(kvs);
    }
}

fn trim_kubernetes_metadata_kv_slice(kvs: &mut [KeyValue]) {
    let Some(meta_kv) = kvs.iter_mut().find(|kv| kv.key == "metadata") else {
        return;
    };
    let AnyValue::KvList(meta_entries) = &mut meta_kv.value else {
        return;
    };
    meta_entries.retain(|kv| kv.key != "managedFields");
    if let Some(ann_kv) = meta_entries.iter_mut().find(|kv| kv.key == "annotations") {
        if let AnyValue::KvList(ann_entries) = &mut ann_kv.value {
            ann_entries.retain(|kv| kv.key != "kubectl.kubernetes.io/last-applied-configuration");
        }
    }
}

/// Strips `metadata.managedFields` and `kubectl.kubernetes.io/last-applied-configuration`
/// from a JSON string body (either OTLP `kvlistValue` JSON or plain JSON object).
pub fn trim_kubernetes_object_body_json(body: &str) -> Option<String> {
    let mut parsed = json_in_a_record(body)?;
    let modified = trim_k8s_json_value(&mut parsed);
    if modified {
        serde_json::to_string(&parsed).ok()
    } else {
        None
    }
}

fn kvlist_values_mut(val: &mut Value) -> Option<&mut Vec<Value>> {
    let key = if val.get("kvlistValue").is_some() {
        "kvlistValue"
    } else if val.get("kvlist_value").is_some() {
        "kvlist_value"
    } else {
        return None;
    };
    val.get_mut(key)?
        .get_mut("values")
        .and_then(Value::as_array_mut)
}

fn trim_k8s_json_value(val: &mut Value) -> bool {
    // OTLP kvlistValue wrapper
    if let Some(kvlist) = kvlist_values_mut(val) {
        if let Some(obj_entry) = kvlist
            .iter_mut()
            .find(|e| e.get("key").and_then(Value::as_str) == Some("object"))
        {
            if let Some(v) = obj_entry.get_mut("value") {
                return trim_k8s_json_value(v);
            }
            return false;
        }
        let Some(meta_entry) = kvlist
            .iter_mut()
            .find(|e| e.get("key").and_then(Value::as_str) == Some("metadata"))
        else {
            return false;
        };
        let Some(meta_vals) = meta_entry.get_mut("value").and_then(kvlist_values_mut) else {
            return false;
        };
        let before = meta_vals.len();
        meta_vals.retain(|e| e.get("key").and_then(Value::as_str) != Some("managedFields"));
        let mut changed = meta_vals.len() != before;
        if let Some(ann_entry) = meta_vals
            .iter_mut()
            .find(|e| e.get("key").and_then(Value::as_str) == Some("annotations"))
        {
            if let Some(ann_vals) = ann_entry.get_mut("value").and_then(kvlist_values_mut) {
                let ab = ann_vals.len();
                ann_vals.retain(|e| {
                    e.get("key").and_then(Value::as_str)
                        != Some("kubectl.kubernetes.io/last-applied-configuration")
                });
                if ann_vals.len() != ab {
                    changed = true;
                }
            }
        }
        return changed;
    }

    let Some(obj) = val.as_object_mut() else {
        return false;
    };

    // Plain JSON object
    if let Some(inner) = obj.get_mut("object") {
        if inner.is_object() {
            return trim_k8s_json_value(inner);
        }
    }
    let Some(meta) = obj.get_mut("metadata").and_then(Value::as_object_mut) else {
        return false;
    };
    let mut changed = meta.remove("managedFields").is_some();
    if let Some(ann) = meta.get_mut("annotations").and_then(Value::as_object_mut) {
        if ann
            .remove("kubectl.kubernetes.io/last-applied-configuration")
            .is_some()
        {
            changed = true;
        }
    }
    changed
}

/// Bounded in-memory deduplication cache for unchanged Kubernetes object snapshots
/// (matching Node's `KubernetesInventoryBatch.canHoldLogRow`, 1-hour re-emit window).
#[derive(Debug, Default)]
pub struct K8sSnapshotDedupCache {
    entries: Mutex<HashMap<String, ([u8; 32], Instant)>>,
}

impl K8sSnapshotDedupCache {
    /// Creates an empty snapshot deduplication cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if this Kubernetes object snapshot should be skipped because an
    /// identical snapshot for the same `(project, cluster, resource, namespace, name)` was
    /// stored within the last hour. Never suppresses `events`, `clusteroperators`, or
    /// `clusterversions`.
    pub fn should_skip_unchanged(
        &self,
        project_id: &str,
        attributes: &BTreeMap<String, String>,
        body: &str,
    ) -> bool {
        let Some(res_name) = attributes
            .get("k8s.resource.name")
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
        else {
            return false;
        };
        if matches!(
            res_name.as_str(),
            "events" | "clusteroperators" | "clusterversions"
        ) {
            return false;
        }
        let Some(parsed) = json_in_a_record(body) else {
            return false;
        };
        let plain = otlp_kv_json_to_plain(&parsed);
        let obj = plain
            .get("object")
            .filter(|v| v.is_object())
            .unwrap_or(&plain);
        let Some(meta) = obj.get("metadata").and_then(Value::as_object) else {
            return false;
        };
        let obj_name = meta.get("name").and_then(Value::as_str).unwrap_or_default();
        if obj_name.is_empty() {
            return false;
        }
        let namespace = meta
            .get("namespace")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let cluster = attributes
            .get("resource.k8s.cluster.name")
            .or_else(|| attributes.get("k8s.cluster.name"))
            .map(String::as_str)
            .unwrap_or_default();

        let key = format!("{project_id}\0{cluster}\0{res_name}\0{namespace}\0{obj_name}");
        let mut hasher = Sha256::new();
        hasher.update(body.as_bytes());
        let digest: [u8; 32] = hasher.finalize().into();

        let now = Instant::now();
        let mut guard = self.entries.lock();
        if guard.len() >= K8S_SNAPSHOT_DEDUP_MAX_ENTRIES {
            guard.retain(|_, (_, seen_at)| now.duration_since(*seen_at) < K8S_SNAPSHOT_DEDUP_TTL);
            if guard.len() >= K8S_SNAPSHOT_DEDUP_MAX_ENTRIES {
                guard.clear();
            }
        }
        if let Some((prev_digest, seen_at)) = guard.get(&key) {
            if *prev_digest == digest && now.duration_since(*seen_at) < K8S_SNAPSHOT_DEDUP_TTL {
                return true;
            }
        }
        guard.insert(key, (digest, now));
        false
    }
}

/// Returns `true` when `attributes` belongs to a Kubernetes object record (`k8s.resource.name` set).
pub fn is_kubernetes_object_log_record(attributes: &BTreeMap<String, String>) -> bool {
    attributes
        .get("k8s.resource.name")
        .is_some_and(|v| !v.trim().is_empty())
}

/// Returns `true` when `attributes` belongs to a Kubernetes Event record (`k8s.resource.name == "events"`).
pub fn is_kubernetes_event_log_record(attributes: &BTreeMap<String, String>) -> bool {
    attributes
        .get("k8s.resource.name")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("events"))
}

/// Returns `true` when `attributes` belongs to an OpenShift `clusteroperators` or `clusterversions` record.
pub fn is_openshift_status_log_record(attributes: &BTreeMap<String, String>) -> bool {
    attributes.get("k8s.resource.name").is_some_and(|v| {
        let lower = v.trim().to_ascii_lowercase();
        lower == "clusteroperators" || lower == "clusterversions"
    })
}

/// Returns `true` when `attributes` belongs to a Proxmox VE webhook notification.
pub fn is_proxmox_notification_log_record(attributes: &BTreeMap<String, String>) -> bool {
    attributes
        .get("scope.name")
        .is_some_and(|v| v.trim() == "proxmox-ve-notifications")
        || attributes.contains_key("pve.notification.type")
        || attributes.contains_key("pve.notification.severity")
}

/// `isOpenStackLogRecord`: a record an OpenStack cloud's collector sent, which names its cloud
/// on its resource. A record that only says `openstack.service` or `openstack.cloud.name` of
/// itself is not one.
pub fn is_openstack_log_record(attributes: &BTreeMap<String, String>) -> bool {
    attributes
        .get("resource.openstack.cloud.name")
        .is_some_and(|cloud| !cloud.is_empty())
}

fn json_str<'a>(obj: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut cur = obj;
    for &key in path {
        cur = cur.get(key)?;
    }
    cur.as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn json_i64(obj: &Value, path: &[&str]) -> Option<i64> {
    let mut cur = obj;
    for &key in path {
        cur = cur.get(key)?;
    }
    cur.as_i64()
        .or_else(|| cur.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn parse_k8s_timestamp(raw: Option<&str>) -> Option<DateTime<Utc>> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

/// Parsed Kubernetes Event extracted from a log body (`events.k8s.io/v1` or `core/v1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedKubernetesEvent {
    pub event_type: String,
    pub reason: String,
    pub message: String,
    pub action: String,
    pub uid: String,
    pub count: i64,
    pub first_seen_at: Option<DateTime<Utc>>,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub reporting_controller: String,
    pub reporting_instance: String,
    pub namespace: String,
    pub object_kind: String,
    pub object_name: String,
    pub object_uid: String,
    pub object_api_version: String,
    pub object_field_path: String,
}

/// Parses a Kubernetes Event from a stored log body (OTLP `kvlistValue` JSON or plain JSON,
/// with or without a watch `object` wrapper).
pub fn parse_kubernetes_event_from_log_body(body: &str) -> Option<ParsedKubernetesEvent> {
    if body.is_empty() || body.len() > MAX_KUBERNETES_EVENT_BODY_LENGTH {
        return None;
    }
    let parsed: Value = serde_json::from_str(body).ok()?;
    let plain = otlp_kv_json_to_plain(&parsed);
    let event = plain
        .get("object")
        .filter(|v| v.is_object())
        .unwrap_or(&plain);
    if !event.is_object() {
        return None;
    }

    let event_type = json_str(event, &["type"]).unwrap_or_default().to_string();
    let reason = json_str(event, &["reason"]).unwrap_or_default().to_string();
    let message = json_str(event, &["note"])
        .or_else(|| json_str(event, &["message"]))
        .unwrap_or_default()
        .to_string();
    let action = json_str(event, &["action"]).unwrap_or_default().to_string();
    let uid = json_str(event, &["metadata", "uid"])
        .unwrap_or_default()
        .to_string();

    if reason.is_empty() && message.is_empty() && uid.is_empty() {
        return None;
    }

    let count = json_i64(event, &["series", "count"])
        .or_else(|| json_i64(event, &["deprecatedCount"]))
        .or_else(|| json_i64(event, &["count"]))
        .unwrap_or(1)
        .max(1);

    let series_last = parse_k8s_timestamp(json_str(event, &["series", "lastObservedTime"]));
    let last_ts = parse_k8s_timestamp(
        json_str(event, &["deprecatedLastTimestamp"])
            .or_else(|| json_str(event, &["lastTimestamp"])),
    );
    let first_ts = parse_k8s_timestamp(
        json_str(event, &["deprecatedFirstTimestamp"])
            .or_else(|| json_str(event, &["firstTimestamp"])),
    );
    let event_time = parse_k8s_timestamp(json_str(event, &["eventTime"]));
    let created_at = parse_k8s_timestamp(json_str(event, &["metadata", "creationTimestamp"]));

    let first_seen_at = [first_ts, event_time, created_at]
        .into_iter()
        .flatten()
        .min();
    let last_seen_at = [series_last, last_ts, event_time, first_ts, created_at]
        .into_iter()
        .flatten()
        .max();

    let reporting_controller = json_str(event, &["reportingController"])
        .or_else(|| json_str(event, &["deprecatedSource", "component"]))
        .or_else(|| json_str(event, &["source", "component"]))
        .unwrap_or_default()
        .to_string();
    let reporting_instance = json_str(event, &["reportingInstance"])
        .or_else(|| json_str(event, &["deprecatedSource", "host"]))
        .or_else(|| json_str(event, &["source", "host"]))
        .unwrap_or_default()
        .to_string();

    let target = event
        .get("regarding")
        .filter(|v| v.is_object())
        .or_else(|| event.get("involvedObject").filter(|v| v.is_object()));

    let namespace = json_str(event, &["metadata", "namespace"])
        .or_else(|| target.and_then(|t| json_str(t, &["namespace"])))
        .unwrap_or_default()
        .to_string();
    let object_kind = target
        .and_then(|t| json_str(t, &["kind"]))
        .unwrap_or_default()
        .to_string();
    let object_name = target
        .and_then(|t| json_str(t, &["name"]))
        .unwrap_or_default()
        .to_string();
    let object_uid = target
        .and_then(|t| json_str(t, &["uid"]))
        .unwrap_or_default()
        .to_string();
    let object_api_version = target
        .and_then(|t| json_str(t, &["apiVersion"]))
        .unwrap_or_default()
        .to_string();
    let object_field_path = target
        .and_then(|t| json_str(t, &["fieldPath"]))
        .unwrap_or_default()
        .to_string();

    Some(ParsedKubernetesEvent {
        event_type,
        reason,
        message,
        action,
        uid,
        count,
        first_seen_at,
        last_seen_at,
        reporting_controller,
        reporting_instance,
        namespace,
        object_kind,
        object_name,
        object_uid,
        object_api_version,
        object_field_path,
    })
}

/// Stamps Kubernetes Event attributes, severity (`Warning` -> 13 / `Warning`), and timestamp
/// onto `row` (matching `OtelLogsIngestService.stampKubernetesEvent`).
pub fn stamp_kubernetes_event(row: &mut LogItemV3, has_record_time: bool) -> bool {
    let Some(body) = row.body.as_deref() else {
        return false;
    };
    let Some(ev) = parse_kubernetes_event_from_log_body(body) else {
        return false;
    };

    row.attributes
        .insert("event.domain".to_string(), "k8s".to_string());
    row.attributes
        .insert("k8s.event.count".to_string(), ev.count.to_string());

    let pairs: &[(&str, &str)] = &[
        ("k8s.event.type", &ev.event_type),
        ("k8s.event.reason", &ev.reason),
        ("k8s.event.message", &ev.message),
        ("k8s.event.action", &ev.action),
        ("k8s.event.uid", &ev.uid),
        ("k8s.event.reporting_controller", &ev.reporting_controller),
        ("k8s.event.reporting_instance", &ev.reporting_instance),
        ("k8s.namespace.name", &ev.namespace),
        ("k8s.object.kind", &ev.object_kind),
        ("k8s.object.name", &ev.object_name),
        ("k8s.object.uid", &ev.object_uid),
        ("k8s.object.api_version", &ev.object_api_version),
        ("k8s.object.fieldpath", &ev.object_field_path),
    ];
    for &(k, v) in pairs {
        if !v.is_empty() {
            row.attributes.insert(k.to_string(), v.to_string());
        }
    }
    if let Some(first) = ev.first_seen_at {
        row.attributes
            .insert("k8s.event.first_seen".to_string(), first.to_rfc3339());
    }
    if let Some(last) = ev.last_seen_at {
        row.attributes
            .insert("k8s.event.last_seen".to_string(), last.to_rfc3339());
        if !has_record_time {
            if let Some(ns) = last
                .timestamp_nanos_opt()
                .and_then(|n| u64::try_from(n).ok())
            {
                row.time_unix_nano = ns;
                row.time = crate::otlp_codec::format_ch_datetime64(ns, last);
            }
        }
    }

    // Warning Event -> Warning (13); Normal Event -> Information (9)
    if ev.event_type.eq_ignore_ascii_case("Warning") {
        row.severity_number = 13;
        row.severity_text = "Warning".to_string();
    } else if row.severity_number == 0 || row.severity_text == "Unspecified" {
        row.severity_number = 9;
        row.severity_text = "Information".to_string();
    }
    true
}

fn find_condition_status<'a>(conditions: &'a [Value], cond_type: &str) -> Option<&'a str> {
    conditions.iter().find_map(|c| {
        let t = c.get("type").and_then(Value::as_str)?;
        if t.eq_ignore_ascii_case(cond_type) {
            c.get("status").and_then(Value::as_str).map(str::trim)
        } else {
            None
        }
    })
}

/// Stamps OpenShift `ClusterOperator` / `ClusterVersion` state and condition attributes
/// onto `row` (matching `OpenShiftObjectAttributes.ts`).
pub fn stamp_openshift_status(row: &mut LogItemV3) -> bool {
    let Some(res_type) = row
        .attributes
        .get("k8s.resource.name")
        .map(|s| s.trim().to_ascii_lowercase())
    else {
        return false;
    };
    if res_type != "clusteroperators" && res_type != "clusterversions" {
        return false;
    }
    let Some(body) = row.body.as_deref() else {
        return false;
    };
    let Some(parsed) = json_in_a_record(body) else {
        return false;
    };
    let plain = otlp_kv_json_to_plain(&parsed);
    let obj = plain
        .get("object")
        .filter(|v| v.is_object())
        .unwrap_or(&plain);
    let Some(name) = json_str(obj, &["metadata", "name"]) else {
        return false;
    };
    let conditions = obj
        .get("status")
        .and_then(|s| s.get("conditions"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    if res_type == "clusteroperators" {
        row.attributes
            .insert("k8s.object.kind".to_string(), "ClusterOperator".to_string());
        row.attributes
            .insert("k8s.object.name".to_string(), name.to_string());

        let available = find_condition_status(conditions, "Available");
        let degraded = find_condition_status(conditions, "Degraded");
        let progressing = find_condition_status(conditions, "Progressing");
        let upgradeable = find_condition_status(conditions, "Upgradeable");

        if let Some(v) = available {
            row.attributes
                .insert("openshift.condition.available".to_string(), v.to_string());
        }
        if let Some(v) = degraded {
            row.attributes
                .insert("openshift.condition.degraded".to_string(), v.to_string());
        }
        if let Some(v) = progressing {
            row.attributes
                .insert("openshift.condition.progressing".to_string(), v.to_string());
        }
        if let Some(v) = upgradeable {
            row.attributes
                .insert("openshift.condition.upgradeable".to_string(), v.to_string());
        }

        let state = if degraded == Some("True") {
            "Degraded"
        } else if available == Some("False") {
            "Unavailable"
        } else if progressing == Some("True") {
            "Progressing"
        } else if available == Some("True") {
            "Available"
        } else {
            "Unknown"
        };
        row.attributes
            .insert("openshift.state".to_string(), state.to_string());

        if let Some(versions) = obj
            .get("status")
            .and_then(|s| s.get("versions"))
            .and_then(Value::as_array)
        {
            let op_ver = versions
                .iter()
                .find(|v| v.get("name").and_then(Value::as_str) == Some("operator"))
                .or_else(|| versions.first())
                .and_then(|v| v.get("version").and_then(Value::as_str));
            if let Some(v) = op_ver {
                row.attributes
                    .insert("openshift.version.current".to_string(), v.to_string());
            }
        }
        return true;
    }

    // ClusterVersion
    row.attributes
        .insert("k8s.object.kind".to_string(), "ClusterVersion".to_string());
    row.attributes
        .insert("k8s.object.name".to_string(), name.to_string());

    let available = find_condition_status(conditions, "Available");
    let failing = find_condition_status(conditions, "Failing");
    let progressing = find_condition_status(conditions, "Progressing");
    let upgradeable = find_condition_status(conditions, "Upgradeable");

    if let Some(v) = available {
        row.attributes
            .insert("openshift.condition.available".to_string(), v.to_string());
    }
    if let Some(v) = failing {
        row.attributes
            .insert("openshift.condition.failing".to_string(), v.to_string());
    }
    if let Some(v) = progressing {
        row.attributes
            .insert("openshift.condition.progressing".to_string(), v.to_string());
    }
    if let Some(v) = upgradeable {
        row.attributes
            .insert("openshift.condition.upgradeable".to_string(), v.to_string());
    }

    let state = if failing == Some("True") {
        "Failing"
    } else if progressing == Some("True") {
        "Updating"
    } else if available == Some("True") {
        "Available"
    } else {
        "Unknown"
    };
    row.attributes
        .insert("openshift.state".to_string(), state.to_string());

    if let Some(desired) = json_str(obj, &["status", "desired", "version"]) {
        row.attributes
            .insert("openshift.version.desired".to_string(), desired.to_string());
    }
    if let Some(history) = obj
        .get("status")
        .and_then(|s| s.get("history"))
        .and_then(Value::as_array)
    {
        if let Some(cur) = history
            .iter()
            .find(|h| h.get("state").and_then(Value::as_str) == Some("Completed"))
            .and_then(|h| h.get("version").and_then(Value::as_str))
        {
            row.attributes
                .insert("openshift.version.current".to_string(), cur.to_string());
        }
    }
    true
}

/// Guest backup outcome parsed from a Proxmox VE `vzdump` notification message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxmoxBackupGuestResult {
    pub vmid: u64,
    pub name: String,
    pub status: &'static str,
    pub duration_seconds: Option<u64>,
    pub bytes: Option<u64>,
    pub filename: Option<String>,
}

/// Parses Proxmox VE `vzdump` backup guest rows linearly (no regexes).
pub fn parse_proxmox_backup_guests(body: &str) -> Vec<ProxmoxBackupGuestResult> {
    let mut results = Vec::new();
    let mut in_details = false;
    for raw_line in body.lines() {
        let line = raw_line.trim();
        if line.starts_with("VMID") && line.contains("Status") {
            in_details = true;
            continue;
        }
        if !in_details {
            continue;
        }
        if line.is_empty() || line.starts_with("Total ") || line.starts_with("Logs") {
            if !results.is_empty() {
                break;
            }
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 3 {
            continue;
        }
        let Ok(vmid) = tokens[0].parse::<u64>() else {
            continue;
        };
        let Some(status_idx) = tokens
            .iter()
            .enumerate()
            .skip(1)
            .find_map(|(i, &tok)| matches!(tok, "ok" | "err" | "todo" | "failed").then_some(i))
        else {
            continue;
        };
        let name = if status_idx > 1 {
            tokens[1..status_idx].join(" ")
        } else {
            format!("VM {vmid}")
        };
        let status = if tokens[status_idx] == "ok" {
            "ok"
        } else {
            "failed"
        };
        let rest = &tokens[status_idx + 1..];
        let mut duration_secs: Option<u64> = None;
        let mut bytes: Option<u64> = None;
        let mut filename: Option<String> = None;
        let mut r_idx = 0usize;
        let mut dur_total = 0u64;
        let mut saw_dur = false;
        while r_idx < rest.len() {
            if let Some(secs) = parse_proxmox_duration_token(rest[r_idx]) {
                dur_total = dur_total.saturating_add(secs);
                saw_dur = true;
                r_idx += 1;
            } else {
                break;
            }
        }
        if saw_dur {
            duration_secs = Some(dur_total);
        }
        if r_idx + 1 < rest.len() {
            if let Some(b) = parse_proxmox_size_pair(rest[r_idx], rest[r_idx + 1]) {
                bytes = Some(b);
                r_idx += 2;
            }
        }
        if r_idx < rest.len() {
            filename = Some(rest[r_idx..].join(" "));
        }
        results.push(ProxmoxBackupGuestResult {
            vmid,
            name,
            status,
            duration_seconds: duration_secs,
            bytes,
            filename,
        });
        if results.len() >= MAX_PROXMOX_BACKUP_ROWS {
            break;
        }
    }
    results
}

fn parse_proxmox_duration_token(tok: &str) -> Option<u64> {
    let body = tok.strip_prefix('<').unwrap_or(tok);
    if body.len() < 2 {
        return None;
    }
    let unit = body.chars().last()?;
    let mult: f64 = match unit {
        'y' => 365.0 * 24.0 * 3600.0,
        'M' => 30.0 * 24.0 * 3600.0,
        'w' => 7.0 * 24.0 * 3600.0,
        'd' => 24.0 * 3600.0,
        'h' => 3600.0,
        'm' => 60.0,
        's' => 1.0,
        _ => return None,
    };
    let num: f64 = body[..body.len() - 1].parse().ok()?;
    if !num.is_finite() || num < 0.0 {
        return None;
    }
    Some((num * mult).round() as u64)
}

fn parse_proxmox_size_pair(num_tok: &str, unit_tok: &str) -> Option<u64> {
    let mult: f64 = match unit_tok {
        "B" => 1.0,
        "KiB" => 1024.0,
        "MiB" => 1024.0 * 1024.0,
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        "TiB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        "KB" => 1000.0,
        "MB" => 1_000_000.0,
        "GB" => 1_000_000_000.0,
        "TB" => 1_000_000_000_000.0,
        _ => return None,
    };
    let num: f64 = num_tok.parse().ok()?;
    if !num.is_finite() || num < 0.0 {
        return None;
    }
    Some((num * mult).round() as u64)
}

/// Stamps Proxmox VE webhook notification severity & backup summary onto `row`.
pub fn stamp_proxmox_notification(row: &mut LogItemV3) -> Vec<ProxmoxBackupGuestResult> {
    if let Some(sev) = row.attributes.get("pve.notification.severity").cloned() {
        let num = match sev.trim().to_ascii_lowercase().as_str() {
            "info" => 9,
            "notice" => 10,
            "warning" => 13,
            "error" => 17,
            _ => 0,
        };
        let (canonical, final_num) = crate::otlp_codec::normalize_severity_text("", num);
        row.severity_number = final_num;
        row.severity_text = canonical;
    }

    let is_backup = row
        .attributes
        .get("pve.notification.type")
        .is_some_and(|t| t.trim().eq_ignore_ascii_case("vzdump"));
    if !is_backup {
        return Vec::new();
    }
    let Some(body) = row.body.as_deref() else {
        return Vec::new();
    };
    let guests = parse_proxmox_backup_guests(body);
    if !guests.is_empty() {
        let ok_count = guests.iter().filter(|g| g.status == "ok").count();
        let failed_count = guests.len().saturating_sub(ok_count);
        row.attributes.insert(
            "pve.backup.guest_count".to_string(),
            guests.len().to_string(),
        );
        row.attributes
            .insert("pve.backup.ok_count".to_string(), ok_count.to_string());
        row.attributes.insert(
            "pve.backup.failed_count".to_string(),
            failed_count.to_string(),
        );
        let vmids = guests
            .iter()
            .map(|g| g.vmid.to_string())
            .collect::<Vec<_>>()
            .join(",");
        row.attributes.insert("pve.backup.vmids".to_string(), vmids);
    }
    guests
}

const OPENSTACK_SECRET_KEYS: &[&str] = &[
    "password",
    "password_hash",
    "passwd",
    "passphrase",
    "adminpass",
    "admin_pass",
    "new_pass",
    "pwd",
    "pswd",
    "secret",
    "secret_key",
    "secret_uuid",
    "access_key",
    "private_key",
    "api_key",
    "api-key",
    "apikey",
    "auth_key",
    "auth-key",
    "encrypted_key",
    "encryption_key",
    "fernetkey",
    "fernet_key",
    "sslkey",
    "ssl_key",
    "temp_url_key",
    "temp-url-key",
    "temp_url_sig",
    "signature",
    "token",
    "token_id",
    "auth_token",
    "x-auth-token",
    "x-subject-token",
    "authorization",
    "credential",
    "credentials",
    "credential_blob",
    "configdrive",
    "cookie",
];

fn is_openstack_secret_key_name(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    if lower.ends_with("_expires_at")
        || lower.ends_with("_at")
        || lower.ends_with("_type")
        || lower.ends_with("_id_type")
        || lower.ends_with("_count")
    {
        return false;
    }
    OPENSTACK_SECRET_KEYS.iter().any(|&w| {
        lower == w
            || lower.ends_with(&format!("_{w}"))
            || lower.ends_with(&format!("-{w}"))
            || lower.ends_with(&format!(".{w}"))
    })
}

fn is_non_secret_literal(val: &str) -> bool {
    let trimmed = val.trim().to_ascii_lowercase();
    trimmed.is_empty()
        || matches!(trimmed.as_str(), "none" | "null" | "true" | "false")
        || trimmed.bytes().all(|b| b == b'*')
}

/// Strips ANSI CSI escape sequences (`\x1b[...m`) linearly.
pub fn strip_ansi_codes(input: &str) -> String {
    if !input.contains('\x1b') {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'[') {
            i += 2;
            while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            continue;
        }
        let start = i;
        i += 1;
        while i < bytes.len() && !input.is_char_boundary(i) {
            i += 1;
        }
        out.push_str(&input[start..i]);
    }
    out
}

/// Linear-time mandatory secret redaction for OpenStack service logs (matching
/// `OpenStackLogScrub.ts`): strips PEM private keys, Fernet/JWS/PKI tokens,
/// URL credentials (`scheme://user:pass@host`), and secret key-value fields.
pub fn scrub_openstack_secrets(input: &str) -> String {
    scrub_openstack_secrets_cut(input, false)
}

/// [`scrub_openstack_secrets`] of a text that ends where something else cut it (`wasCut`), which
/// may be in the middle of a secret: a URL's password the cut fell inside goes, though no `@`
/// is left to say where it ended.
pub fn scrub_openstack_secrets_cut(input: &str, was_cut: bool) -> String {
    let cleaned = strip_ansi_codes(input);
    let mut text = if cleaned.len() > MAX_OPENSTACK_LOG_BODY_LENGTH {
        let mut end = MAX_OPENSTACK_LOG_BODY_LENGTH;
        while end > 0 && !cleaned.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}… (truncated by OneUptime)", &cleaned[..end])
    } else {
        cleaned
    };

    // 1. Redact PEM private key blocks.
    while let Some(begin) = text.find("-----BEGIN ") {
        if let Some(rel_end) = text[begin..].find("-----END ") {
            let end_hdr = begin + rel_end;
            let end_pos = text[end_hdr + 9..]
                .find("-----")
                .map(|p| end_hdr + 9 + p + 5)
                .unwrap_or(text.len());
            if text[begin..end_hdr].contains("PRIVATE KEY") {
                text.replace_range(begin..end_pos, OPENSTACK_SCRUBBED_VALUE);
                continue;
            }
        }
        break;
    }

    // 2. Redact URL passwords: `scheme://user:password@host`
    text = redact_url_passwords(&text, was_cut);

    // 3. Redact Fernet tokens (`gAAAAA...`, len >= 32) and JWS/JWT tokens (`eyJ...eyJ...sig`).
    text = redact_standalone_tokens(&text);

    // 4. Redact secret key=value / key: value / "key": "value" / 'key': 'value' / --key value
    redact_secret_kv_pairs(&text)
}

fn redact_url_passwords(text: &str, was_cut: bool) -> String {
    if !text.contains("://") {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some(rel) = text[cursor..].find("://") {
        let auth_start = cursor + rel + 3;
        // Scan until whitespace, quote, or path delimiter to find `@`.
        let mut scan = auth_start;
        let mut colon_pos = None;
        let mut at_pos = None;
        while scan < bytes.len() {
            let b = bytes[scan];
            if b.is_ascii_whitespace()
                || matches!(b, b'/' | b'"' | b'\'' | b',' | b')' | b']' | b'}')
            {
                break;
            }
            if b == b':' && colon_pos.is_none() {
                colon_pos = Some(scan);
            } else if b == b'@' {
                at_pos = Some(scan);
                break;
            }
            scan += 1;
        }
        if let (Some(c_pos), Some(a_pos)) = (colon_pos, at_pos) {
            if c_pos + 1 < a_pos {
                out.push_str(&text[cursor..=c_pos]);
                out.push_str(OPENSTACK_SCRUBBED_VALUE);
                cursor = a_pos;
                continue;
            }
        }
        // The text was cut inside a URL's password: no `@` is left, and what follows its user's
        // colon to the end is no port.
        if let (true, Some(c_pos), None) = (was_cut && scan >= bytes.len(), colon_pos, at_pos) {
            let rest = &text[c_pos + 1..];
            let is_port = !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
            if !rest.is_empty() && !is_port {
                out.push_str(&text[cursor..=c_pos]);
                out.push_str(OPENSTACK_SCRUBBED_VALUE);
                cursor = text.len();
                break;
            }
        }
        out.push_str(&text[cursor..auth_start]);
        cursor = auth_start;
    }
    out.push_str(&text[cursor..]);
    out
}

fn is_b64url_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'+' | b'/' | b'=')
}

fn redact_standalone_tokens(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < bytes.len() {
        // Fernet token: starts with `gAAAAA` and >= 32 base64url chars
        if text[i..].starts_with("gAAAAA") {
            let mut end = i + 6;
            while end < bytes.len() && is_b64url_byte(bytes[end]) {
                end += 1;
            }
            if end - i >= 32 {
                out.push_str(OPENSTACK_SCRUBBED_VALUE);
                i = end;
                continue;
            }
        }
        // JWT / JWS: `eyJ... . ... . ...`
        if text[i..].starts_with("eyJ") {
            let mut end = i + 3;
            let mut dots = 0usize;
            while end < bytes.len() && (is_b64url_byte(bytes[end]) || bytes[end] == b'.') {
                if bytes[end] == b'.' {
                    dots += 1;
                }
                end += 1;
            }
            if dots == 2 && end - i >= 32 {
                out.push_str(OPENSTACK_SCRUBBED_VALUE);
                i = end;
                continue;
            }
        }
        let start = i;
        i += 1;
        while i < bytes.len() && !text.is_char_boundary(i) {
            i += 1;
        }
        out.push_str(&text[start..i]);
    }
    out
}

fn is_key_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

fn redact_secret_kv_pairs(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if is_key_char(bytes[i]) {
            let key_start = i;
            let mut key_end = i;
            while key_end < bytes.len() && is_key_char(bytes[key_end]) {
                key_end += 1;
            }
            let key_raw = &text[key_start..key_end];
            let key_clean = key_raw.trim_start_matches('-');
            if is_openstack_secret_key_name(key_clean) {
                let mut pos = key_end;
                // Optional closing quote on JSON/Python dict key (`"password":`, `'token':`)
                let mut escaped_quote = false;
                if bytes.get(pos) == Some(&b'\\')
                    && matches!(bytes.get(pos + 1), Some(b'"' | b'\''))
                {
                    escaped_quote = true;
                    pos += 2;
                } else if matches!(bytes.get(pos), Some(b'"' | b'\'')) {
                    pos += 1;
                }
                while pos < bytes.len() && bytes[pos] == b' ' {
                    pos += 1;
                }
                let sep = bytes.get(pos).copied();
                let is_cli_flag =
                    key_raw.starts_with("--") && sep.is_none_or(|b| b != b'=' && b != b':');
                if matches!(sep, Some(b'=' | b':')) || is_cli_flag {
                    if matches!(sep, Some(b'=' | b':')) {
                        pos += 1;
                    }
                    while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t') {
                        pos += 1;
                    }
                    let val_start = pos;
                    let (val_inner_start, val_inner_end, after_val) = if escaped_quote
                        && bytes.get(pos) == Some(&b'\\')
                        && matches!(bytes.get(pos + 1), Some(b'"' | b'\''))
                    {
                        let q = bytes[pos + 1];
                        let inner_start = pos + 2;
                        let mut p = inner_start;
                        while p < bytes.len() {
                            if bytes[p] == b'\\' && bytes.get(p + 1) == Some(&q) {
                                break;
                            }
                            p += 1;
                        }
                        let after = if p + 1 < bytes.len() { p + 2 } else { p };
                        (inner_start, p, after)
                    } else if matches!(bytes.get(pos), Some(b'"' | b'\'')) {
                        let q = bytes[pos];
                        let inner_start = pos + 1;
                        let mut p = inner_start;
                        while p < bytes.len() {
                            if bytes[p] == b'\\' && p + 1 < bytes.len() {
                                p += 2;
                                continue;
                            }
                            if bytes[p] == q {
                                break;
                            }
                            p += 1;
                        }
                        let after = if p < bytes.len() { p + 1 } else { p };
                        (inner_start, p, after)
                    } else {
                        let mut p = pos;
                        // Handle `Authorization: Bearer <token>`
                        if key_clean.eq_ignore_ascii_case("authorization") {
                            let mut w_end = p;
                            while w_end < bytes.len() && !bytes[w_end].is_ascii_whitespace() {
                                w_end += 1;
                            }
                            let scheme = &text[p..w_end];
                            if matches!(
                                scheme.to_ascii_lowercase().as_str(),
                                "bearer" | "basic" | "token" | "digest" | "negotiate"
                            ) {
                                p = w_end;
                                while p < bytes.len() && bytes[p] == b' ' {
                                    p += 1;
                                }
                            }
                        }
                        let inner_start = p;
                        if text[p..].starts_with(OPENSTACK_SCRUBBED_VALUE) {
                            let end = p + OPENSTACK_SCRUBBED_VALUE.len();
                            out.push_str(&text[key_start..end]);
                            i = end;
                            continue;
                        }
                        while p < bytes.len()
                            && !bytes[p].is_ascii_whitespace()
                            && !matches!(bytes[p], b',' | b';' | b')' | b']' | b'}' | b'"' | b'\'')
                        {
                            p += 1;
                        }
                        (inner_start, p, p)
                    };

                    if val_inner_end > val_inner_start {
                        let candidate = &text[val_inner_start..val_inner_end];
                        if !is_non_secret_literal(candidate) {
                            out.push_str(&text[key_start..val_inner_start]);
                            out.push_str(OPENSTACK_SCRUBBED_VALUE);
                            out.push_str(&text[val_inner_end..after_val]);
                            i = after_val;
                            continue;
                        }
                    }
                    let _ = val_start;
                }
            }
            out.push_str(key_raw);
            i = key_end;
            continue;
        }
        let start = i;
        i += 1;
        while i < bytes.len() && !text.is_char_boundary(i) {
            i += 1;
        }
        out.push_str(&text[start..i]);
    }
    out
}

/// Reads and stamps an OpenStack service's record as Node's ingest did with
/// `stampOpenStackLogRecord` ([`crate::openstack_logs::stamp_openstack_log_record`]): the
/// attributes it says are written over the record's, a traceback the agent handed over beside
/// it goes into its body, its severity is the one its line or its notification says, its time
/// the one they say when the record came with none (`has_record_time`), and its body has its
/// secrets gone. Returns the event the record holds when it is a notification.
pub fn stamp_openstack_log(row: &mut LogItemV3, has_record_time: bool) -> Option<OpenStackEvent> {
    let stamp = stamp_openstack_log_record(
        &row.attributes,
        row.body.as_deref().unwrap_or_default(),
        row.severity_number,
    );
    row.attributes.extend(stamp.attributes);
    for removed in &stamp.removed_attributes {
        row.attributes.remove(removed);
    }
    row.body = Some(stamp.body);
    if let Some(number) = stamp.severity_number {
        let (canonical, final_num) = crate::otlp_codec::normalize_severity_text("", number);
        row.severity_number = final_num;
        row.severity_text = canonical;
    }
    if let Some(time) = stamp.time.filter(|_| !has_record_time) {
        if let Some(ns) = time
            .timestamp_nanos_opt()
            .and_then(|n| u64::try_from(n).ok())
        {
            row.time_unix_nano = ns;
            row.time = crate::otlp_codec::format_ch_datetime64(ns, time);
        }
    }
    stamp.event
}

/// `findJsonObjectEnd`: where the JSON object that opens at `start` closes, by its braces
/// and strings. What follows it can hold braces of its own.
pub fn find_json_object_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth: i64 = 0;
    let mut in_string = false;
    let mut index = start;
    while index < bytes.len() {
        let code = bytes[index];
        if in_string {
            if code == b'\\' {
                index += 1;
            } else if code == b'"' {
                in_string = false;
            }
        } else if code == b'"' {
            in_string = true;
        } else if code == b'{' {
            depth += 1;
        } else if code == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(index);
            }
        }
        index += 1;
    }
    None
}

/// A notification read from the JSON in a line's message (`readNotificationMessage`): its
/// fields with what must never be stored taken out, the JSON written from what is left,
/// and what followed it with its secrets gone.
pub(crate) struct NotificationMessage {
    pub(crate) parsed: Value,
    pub(crate) text: String,
    pub(crate) rest: String,
}

pub(crate) fn read_notification_message(message: &str) -> Option<NotificationMessage> {
    let start = message.find('{')?;
    let end = find_json_object_end(message, start)?;
    let parsed: Value = serde_json::from_str(message.get(start..=end)?).ok()?;
    if !parsed.is_object() {
        return None;
    }
    let cleaned = remove_openstack_secret_fields(&parsed, 0);
    Some(NotificationMessage {
        text: cleaned.to_string(),
        rest: scrub_openstack_secrets(message.get(end + 1..).unwrap_or("")),
        parsed: cleaned,
    })
}

/// The keys a notification's fields are dropped under, whatever they hold
/// (`REMOVED_KEYS` of `OpenStackLogScrub.ts`).
const REMOVED_OPENSTACK_FIELD_KEYS: &[&str] = &[
    "attachments",
    "credential",
    "credentials",
    "auth_token",
    "token",
    "password",
    "adminpass",
    "admin_pass",
    "admin_password",
    "secret",
    "blob",
    "user_data",
    "requestpayload",
    "responsepayload",
    "reqpayload",
    "respayload",
    "request_payload",
    "response_payload",
    "request_body",
    "response_body",
];

/// The words a field's value is secret under (`KEY_WORD_GROUPS` of `OpenStackLogScrub.ts`).
const OPENSTACK_SECRET_FIELD_WORDS: &[&str] = &[
    "password",
    "password_hash",
    "passwd",
    "passphrase",
    "adminpass",
    "admin_pass",
    "new_pass",
    "pwd",
    "pswd",
    "secret",
    "secret_key",
    "secret_uuid",
    "access_key",
    "private_key",
    "api_key",
    "api-key",
    "apikey",
    "auth_key",
    "auth-key",
    "encrypted_key",
    "encryption_key",
    "fernetkey",
    "fernet_key",
    "sslkey",
    "ssl_key",
    "temp_url_key",
    "temp-url-key",
    "temp_url_sig",
    "signature",
    "token",
    "token_id",
    "authorization",
    "credential",
    "credentials",
    "credential_blob",
    "blob",
    "configdrive",
    "cookie",
];

const MAX_CLEANED_DEPTH: usize = 32;
const MAX_FIELD_NAME_LENGTH: usize = 128;

/// `isSecretFieldName`: a field's name ends with one of the words, digits aside, as
/// `admin_password` does and `password_expires_at` does not.
fn is_secret_field_name(lower_name: &str) -> bool {
    if lower_name.encode_utf16().count() > MAX_FIELD_NAME_LENGTH {
        return false;
    }
    OPENSTACK_SECRET_FIELD_WORDS.iter().any(|word| {
        let Some(at) = lower_name.rfind(word) else {
            return false;
        };
        let rest = &lower_name[at + word.len()..];
        rest.bytes().all(|byte| byte.is_ascii_digit())
    })
}

/// `removeOpenStackSecretFields`: a notification's or an audit event's fields with what
/// must never be stored taken out, by key, and every text left scrubbed on its own. Depth
/// is bounded because a value anyone can write decides it.
pub fn remove_openstack_secret_fields(value: &Value, depth: usize) -> Value {
    match value {
        Value::Array(items) => {
            if depth >= MAX_CLEANED_DEPTH {
                return Value::Array(Vec::new());
            }
            Value::Array(
                items
                    .iter()
                    .map(|item| remove_openstack_secret_fields(item, depth + 1))
                    .collect(),
            )
        }
        Value::Object(fields) => {
            if depth >= MAX_CLEANED_DEPTH {
                return Value::Object(Map::new());
            }
            let mut cleaned = Map::new();
            for (key, field) in fields {
                let lower = key.to_lowercase();
                if REMOVED_OPENSTACK_FIELD_KEYS.contains(&lower.as_str())
                    || lower.starts_with("_context_")
                    || lower == "__proto__"
                {
                    continue;
                }
                if let Value::String(text) = field {
                    let is_only_stars = text.bytes().all(|byte| byte == b'*');
                    if is_secret_field_name(&lower)
                        && !is_only_stars
                        && !matches!(
                            crate::pipelines::trim_js(text).to_lowercase().as_str(),
                            "none" | "null" | "true" | "false" | ""
                        )
                    {
                        cleaned.insert(
                            key.clone(),
                            Value::String(OPENSTACK_SCRUBBED_VALUE.to_string()),
                        );
                        continue;
                    }
                }
                cleaned.insert(
                    key.clone(),
                    remove_openstack_secret_fields(field, depth + 1),
                );
            }
            Value::Object(cleaned)
        }
        Value::String(text) => Value::String(scrub_openstack_secrets(text)),
        other => other.clone(),
    }
}

/// Puts a MetricKit diagnostic's name on the record's `event.name` attribute when the record
/// sets none: opentelemetry-swift 2.3.0 named it only in its `name` attribute, and 2.4.1 and
/// later in the event name field too, so every version's diagnostics are found by one key
/// (Node's `stampMetricKitDiagnosticEventName`). Only a name in the `metrickit.diagnostic.`
/// namespace is read as an event's, since a `name` attribute can mean anything elsewhere.
/// Returns whether it did.
pub fn stamp_metrickit_diagnostic_event_name(attributes: &mut BTreeMap<String, String>) -> bool {
    if attributes
        .get(LOG_EVENT_NAME_ATTRIBUTE)
        .is_some_and(|v| !js_trim(v).is_empty())
    {
        return false;
    }
    let Some(name) = read_metrickit_diagnostic_name(attributes).map(str::to_string) else {
        return false;
    };
    attributes.insert(LOG_EVENT_NAME_ATTRIBUTE.to_string(), name);
    true
}

/// Runs all special log parsers (MetricKit, Kubernetes object trim, Kubernetes Event,
/// OpenShift status, Proxmox notifications, OpenStack log parsing + secret scrub)
/// on `row` BEFORE drop filters and pipelines, syncing `row.attribute_keys` if changed.
/// Returns what an OpenStack notification in the record says happened.
pub fn apply_special_log_parsers(
    row: &mut LogItemV3,
    has_record_time: bool,
) -> Option<OpenStackEvent> {
    let mut dirty = stamp_metrickit_diagnostic_event_name(&mut row.attributes);

    if is_kubernetes_object_log_record(&row.attributes) {
        if let Some(body) = row.body.as_deref() {
            if let Some(trimmed) = trim_kubernetes_object_body_json(body) {
                row.body = Some(trimmed);
            }
        }
    }

    if is_kubernetes_event_log_record(&row.attributes)
        && stamp_kubernetes_event(row, has_record_time)
    {
        dirty = true;
    }

    if is_openshift_status_log_record(&row.attributes) && stamp_openshift_status(row) {
        dirty = true;
    }

    if is_proxmox_notification_log_record(&row.attributes) {
        let _ = stamp_proxmox_notification(row);
        dirty = true;
    }

    let mut openstack_event = None;
    if is_openstack_log_record(&row.attributes) {
        openstack_event = stamp_openstack_log(row, has_record_time);
        dirty = true;
    }

    if dirty {
        row.attribute_keys = row.attributes.keys().cloned().collect();
    }
    openstack_event
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp_codec::{
        log_record_to_row, OtlpLogRecord, OtlpResource, RowMaterializeContext,
    };

    fn sample_ctx() -> RowMaterializeContext {
        RowMaterializeContext {
            project_id: "proj-1".to_string(),
            primary_entity_id: "svc-1".to_string(),
            primary_entity_type: "OpenTelemetry".to_string(),
            entity_keys: Vec::new(),
            scalar_entity_keys: Default::default(),
            resource_stamps: BTreeMap::new(),
            retention_days: 15,
            now: Utc::now(),
        }
    }

    #[test]
    fn kubernetes_event_kvlist_body_is_kept_in_otlp_form_and_stamped() {
        let mut rec = OtlpLogRecord::default();
        rec.attributes.push(KeyValue {
            key: "k8s.resource.name".to_string(),
            value: AnyValue::String("events".to_string()),
        });
        rec.body = Some(AnyValue::KvList(vec![
            KeyValue {
                key: "type".to_string(),
                value: AnyValue::String("MODIFIED".to_string()),
            },
            KeyValue {
                key: "object".to_string(),
                value: AnyValue::KvList(vec![
                    KeyValue {
                        key: "type".to_string(),
                        value: AnyValue::String("Warning".to_string()),
                    },
                    KeyValue {
                        key: "reason".to_string(),
                        value: AnyValue::String("OOMKilling".to_string()),
                    },
                    KeyValue {
                        key: "note".to_string(),
                        value: AnyValue::String("Memory cgroup out of memory".to_string()),
                    },
                    KeyValue {
                        key: "deprecatedCount".to_string(),
                        value: AnyValue::Int(3),
                    },
                    KeyValue {
                        key: "regarding".to_string(),
                        value: AnyValue::KvList(vec![
                            KeyValue {
                                key: "kind".to_string(),
                                value: AnyValue::String("Pod".to_string()),
                            },
                            KeyValue {
                                key: "name".to_string(),
                                value: AnyValue::String("api-7b9".to_string()),
                            },
                            KeyValue {
                                key: "namespace".to_string(),
                                value: AnyValue::String("prod".to_string()),
                            },
                        ]),
                    },
                ]),
            },
        ]));
        let mut row = log_record_to_row(&rec, None, None, &sample_ctx());
        assert!(row
            .body
            .as_deref()
            .is_some_and(|b| b.contains("kvlistValue")));
        apply_special_log_parsers(&mut row, false);
        assert_eq!(row.severity_text, "Warning");
        assert_eq!(row.severity_number, 13);
        assert_eq!(
            row.attributes.get("k8s.event.type").map(String::as_str),
            Some("Warning")
        );
        assert_eq!(
            row.attributes.get("k8s.event.reason").map(String::as_str),
            Some("OOMKilling")
        );
        assert_eq!(
            row.attributes.get("k8s.event.count").map(String::as_str),
            Some("3")
        );
        assert_eq!(
            row.attributes.get("k8s.object.kind").map(String::as_str),
            Some("Pod")
        );
        assert_eq!(
            row.attributes.get("k8s.object.name").map(String::as_str),
            Some("api-7b9")
        );
        assert_eq!(
            row.attributes.get("k8s.namespace.name").map(String::as_str),
            Some("prod")
        );
    }

    #[test]
    fn openstack_log_parser_extracts_fields_and_scrubs_secrets() {
        let mut rec = OtlpLogRecord::default();
        // The cloud's collector names the cloud on its resource.
        let resource = OtlpResource {
            attributes: vec![KeyValue {
                key: "openstack.cloud.name".to_string(),
                value: AnyValue::String("edge-cloud".to_string()),
            }],
            ..OtlpResource::default()
        };
        rec.body = Some(AnyValue::String(
            "2026-10-30 10:00:00.123 1234 ERROR nova.compute.manager [req-glob-1 req-loc-2 user1 proj1 - -] [instance: 1cd8b1e6-41ab-4e40-a4c6-b8b1a7d1f9f0] rabbit://guest:s3cr3tpass@mq.local/ password=mytopsecret token=gAAAAABn1234567890abcdefghijklmnopqrstuvwxyz No valid host was found".to_string(),
        ));
        let mut row = log_record_to_row(&rec, Some(&resource), None, &sample_ctx());
        apply_special_log_parsers(&mut row, false);
        assert_eq!(row.severity_text, "Error");
        assert_eq!(row.severity_number, 17);
        assert_eq!(
            row.attributes.get("openstack.service").map(String::as_str),
            Some("nova")
        );
        assert_eq!(
            row.attributes
                .get("openstack.request_root_id")
                .map(String::as_str),
            Some("req-glob-1")
        );
        assert_eq!(
            row.attributes
                .get("openstack.instance_id")
                .map(String::as_str),
            Some("1cd8b1e6-41ab-4e40-a4c6-b8b1a7d1f9f0")
        );
        assert_eq!(
            row.attributes
                .get("openstack.log.signal")
                .map(String::as_str),
            Some("no-valid-host")
        );
        let body = row.body.as_deref().unwrap_or_default();
        assert!(!body.contains("s3cr3tpass"), "URL password leaked: {body}");
        assert!(!body.contains("mytopsecret"), "password= leaked: {body}");
        assert!(
            !body.contains("gAAAAABn123456"),
            "Fernet token leaked: {body}"
        );
        assert!(body.contains("[REDACTED]"));
    }

    #[test]
    fn proxmox_backup_and_openshift_and_k8s_snapshot_dedup_work() {
        let mut pve = OtlpLogRecord::default();
        pve.attributes.push(KeyValue {
            key: "pve.notification.type".to_string(),
            value: AnyValue::String("vzdump".to_string()),
        });
        pve.attributes.push(KeyValue {
            key: "pve.notification.severity".to_string(),
            value: AnyValue::String("error".to_string()),
        });
        pve.body = Some(AnyValue::String(
            "Details\n=======\nVMID Name Status Time Size Filename\n100 web-01 ok 3m 32s 18.4 GiB vzdump-100.vma.zst\n102 db-01 err 41s 0 B\n".to_string(),
        ));
        let mut pve_row = log_record_to_row(&pve, None, None, &sample_ctx());
        apply_special_log_parsers(&mut pve_row, true);
        assert_eq!(pve_row.severity_text, "Error");
        assert_eq!(
            pve_row
                .attributes
                .get("pve.backup.ok_count")
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(
            pve_row
                .attributes
                .get("pve.backup.failed_count")
                .map(String::as_str),
            Some("1")
        );

        let cache = K8sSnapshotDedupCache::new();
        let mut attrs = BTreeMap::new();
        attrs.insert("k8s.resource.name".to_string(), "pods".to_string());
        let pod_body = r#"{"metadata":{"name":"web-1","namespace":"prod","managedFields":[{"manager":"kubelet"}],"annotations":{"kubectl.kubernetes.io/last-applied-configuration":"{}"}}}"#;
        let trimmed = trim_kubernetes_object_body_json(pod_body).unwrap_or_default();
        assert!(!trimmed.contains("managedFields"));
        assert!(!trimmed.contains("last-applied-configuration"));
        assert!(!cache.should_skip_unchanged("p1", &attrs, &trimmed));
        assert!(cache.should_skip_unchanged("p1", &attrs, &trimmed));

        // An object that would take too much memory once it is read is kept as it was sent.
        let ports = vec!["{\"port\":80}"; 120_000].join(",");
        let large = format!("{{\"metadata\":{{\"managedFields\":[]}},\"ports\":[{ports}]}}");
        assert_eq!(trim_kubernetes_object_body_json(&large), None);
    }

    #[test]
    fn special_logs_covers_openshift_proxmox_k8s_trim_metrickit_and_openstack_scrub() {
        // 1. OpenShift ClusterOperator (Degraded, Unavailable, Progressing, Available, Unknown) & ClusterVersion.
        for (res_name, body, expected_state) in [
            (
                "clusteroperators",
                r#"{"metadata":{"name":"dns"},"status":{"conditions":[{"type":"Degraded","status":"True"},{"type":"Available","status":"True"},{"type":"Progressing","status":"False"},{"type":"Upgradeable","status":"True"}],"versions":[{"name":"operator","version":"4.16.1"}]}}"#,
                "Degraded",
            ),
            (
                "clusteroperators",
                r#"{"metadata":{"name":"auth"},"status":{"conditions":[{"type":"Available","status":"False"}]}}"#,
                "Unavailable",
            ),
            (
                "clusteroperators",
                r#"{"metadata":{"name":"ingress"},"status":{"conditions":[{"type":"Progressing","status":"True"}]}}"#,
                "Progressing",
            ),
            (
                "clusteroperators",
                r#"{"metadata":{"name":"etcd"},"status":{"conditions":[{"type":"Available","status":"True"}]}}"#,
                "Available",
            ),
            (
                "clusteroperators",
                r#"{"metadata":{"name":"misc"},"status":{"conditions":[]}}"#,
                "Unknown",
            ),
            (
                "clusterversions",
                r#"{"metadata":{"name":"version"},"status":{"desired":{"version":"4.16.2"},"history":[{"state":"Completed","version":"4.16.1"}],"conditions":[{"type":"Failing","status":"True"},{"type":"Available","status":"True"},{"type":"Progressing","status":"False"},{"type":"Upgradeable","status":"True"}]}}"#,
                "Failing",
            ),
            (
                "clusterversions",
                r#"{"metadata":{"name":"version"},"status":{"conditions":[{"type":"Progressing","status":"True"}]}}"#,
                "Updating",
            ),
            (
                "clusterversions",
                r#"{"metadata":{"name":"version"},"status":{"conditions":[{"type":"Available","status":"True"}]}}"#,
                "Available",
            ),
            (
                "clusterversions",
                r#"{"metadata":{"name":"version"},"status":{"conditions":[]}}"#,
                "Unknown",
            ),
        ] {
            let mut rec = OtlpLogRecord::default();
            rec.attributes.push(KeyValue {
                key: "k8s.resource.name".to_string(),
                value: AnyValue::String(res_name.to_string()),
            });
            rec.body = Some(AnyValue::String(body.to_string()));
            let mut row = log_record_to_row(&rec, None, None, &sample_ctx());
            apply_special_log_parsers(&mut row, false);
            assert_eq!(
                row.attributes.get("openshift.state").map(String::as_str),
                Some(expected_state),
                "{res_name} {body}"
            );
        }

        // 2. Proxmox backup table with all duration & size units, unnamed VM, and Total break.
        let guests = parse_proxmox_backup_guests(
            "VMID Name Status Time Size Filename\n\
             100 web ok 1y 1M 1w 1d 2h 3m <5s 1.5 TiB a.vma\n\
             101 ok 10s 512 KiB b.vma\n\
             102 app failed 2s 100 MiB c.vma\n\
             103 db todo 1s 2 GB d.vma\n\
             bad line\n\
             104 skip_no_status\n\
             Total running time: 1m\n\
             105 ignored ok 1s 1 B\n",
        );
        assert_eq!(guests.len(), 4);
        assert_eq!(guests[1].name, "VM 101");
        assert_eq!(guests[2].status, "failed");

        // 3. K8s AnyValue trimming (direct & watch wrapper) + normal event timestamps.
        let mut any_obj = AnyValue::KvList(vec![
            KeyValue {
                key: "type".to_string(),
                value: AnyValue::String("ADDED".to_string()),
            },
            KeyValue {
                key: "object".to_string(),
                value: AnyValue::KvList(vec![KeyValue {
                    key: "metadata".to_string(),
                    value: AnyValue::KvList(vec![
                        KeyValue {
                            key: "name".to_string(),
                            value: AnyValue::String("pod-1".to_string()),
                        },
                        KeyValue {
                            key: "managedFields".to_string(),
                            value: AnyValue::Array(vec![]),
                        },
                        KeyValue {
                            key: "annotations".to_string(),
                            value: AnyValue::KvList(vec![
                                KeyValue {
                                    key: "kubectl.kubernetes.io/last-applied-configuration"
                                        .to_string(),
                                    value: AnyValue::String("{}".to_string()),
                                },
                                KeyValue {
                                    key: "keep".to_string(),
                                    value: AnyValue::String("yes".to_string()),
                                },
                            ]),
                        },
                    ]),
                }]),
            },
        ]);
        trim_kubernetes_object_any_value(&mut any_obj);
        if let AnyValue::KvList(ref top) = any_obj {
            assert!(top.iter().any(|kv| kv.key == "object"));
        }

        // Normal k8s event with firstTimestamp & lastTimestamp updates row time & sets Info severity.
        let mut norm_ev = OtlpLogRecord::default();
        norm_ev.attributes.push(KeyValue {
            key: "k8s.resource.name".to_string(),
            value: AnyValue::String("events".to_string()),
        });
        norm_ev.body = Some(AnyValue::String(
            r#"{"type":"Normal","reason":"Scheduled","message":"ok","firstTimestamp":"2026-06-01T10:00:00Z","lastTimestamp":"2026-06-01T10:05:00Z","involvedObject":{"kind":"Pod","name":"p1","namespace":"default"}}"#.to_string(),
        ));
        let mut ev_row = log_record_to_row(&norm_ev, None, None, &sample_ctx());
        apply_special_log_parsers(&mut ev_row, false);
        assert_eq!(ev_row.severity_text, "Information");
        assert!(ev_row.attributes.contains_key("k8s.event.first_seen"));
        assert!(ev_row.attributes.contains_key("k8s.event.last_seen"));

        // 4. OpenStack secret scrubbing edge cases: ANSI strip, truncation, PEM key vs cert,
        //    cut URL password vs port, JWT, escaped quotes, single quotes, CLI flag, Authorization Bearer,
        //    non-secret literal, already redacted, JSON notification field removal + max depth.
        assert_eq!(strip_ansi_codes("\x1b[31mred\x1b[0m text"), "red text");
        let pem = "-----BEGIN RSA PRIVATE KEY-----\nABC\n-----END RSA PRIVATE KEY-----";
        assert_eq!(scrub_openstack_secrets(pem), OPENSTACK_SCRUBBED_VALUE);
        let cert = "-----BEGIN CERTIFICATE-----\nABC\n-----END CERTIFICATE-----";
        assert!(scrub_openstack_secrets(cert).contains("CERTIFICATE"));

        let cut_pw = scrub_openstack_secrets_cut("https://admin:topsecret", true);
        assert_eq!(cut_pw, "https://admin:[REDACTED]");
        let cut_port = scrub_openstack_secrets_cut("https://host:8443", true);
        assert_eq!(cut_port, "https://host:8443");

        let jwt = "hdr eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c end";
        assert!(!scrub_openstack_secrets(jwt).contains("eyJhbG"));

        let kvs = r#"\"password\":\"escSec\" 'api_key': 'sqSec' --token cliSec Authorization: Bearer myBearTok password=none secret=[REDACTED]"#;
        let scrubbed_kvs = scrub_openstack_secrets(kvs);
        assert!(!scrubbed_kvs.contains("escSec"));
        assert!(!scrubbed_kvs.contains("sqSec"));
        assert!(!scrubbed_kvs.contains("cliSec"));
        assert!(!scrubbed_kvs.contains("myBearTok"));
        assert!(scrubbed_kvs.contains("password=none"));

        let long_msg = "x".repeat(MAX_OPENSTACK_LOG_BODY_LENGTH + 50);
        assert!(scrub_openstack_secrets(&long_msg).contains("truncated by OneUptime"));

        let msg_with_json = r#"prefix {"_context_auth_token":"drop","__proto__":"drop","attachments":[],"admin_password":"pw1","user_secret1":"secval1","keep":"****","null_secret":"null","nested":[{"token_id":"tokval1"}]} password=after_secret"#;
        let notif = read_notification_message(msg_with_json);
        assert!(notif.is_some());
        if let Some(n) = notif {
            assert!(!n.text.contains("pw1"));
            assert!(!n.text.contains("secval1"));
            assert!(!n.text.contains("tokval1"));
            assert!(!n.rest.contains("after_secret"));
        }
        assert!(find_json_object_end("{unclosed", 0).is_none());

        // Depth limit on remove_openstack_secret_fields.
        let mut deep = serde_json::json!("leaf");
        for _ in 0..40 {
            deep = serde_json::json!({ "k": [deep] });
        }
        let cleaned_deep = remove_openstack_secret_fields(&deep, 0);
        assert!(cleaned_deep.is_object());

        // 5. MetricKit diagnostic event name stamping.
        let mut mk_attrs = BTreeMap::new();
        mk_attrs.insert("name".to_string(), "metrickit.diagnostic.crash".to_string());
        assert!(stamp_metrickit_diagnostic_event_name(&mut mk_attrs));
        assert_eq!(
            mk_attrs.get(LOG_EVENT_NAME_ATTRIBUTE).map(String::as_str),
            Some("metrickit.diagnostic.crash")
        );
        // Second call sees event.name already set.
        assert!(!stamp_metrickit_diagnostic_event_name(&mut mk_attrs));
    }
}
