//! Native Kubernetes Log Tailer replacing `agents/KubernetesLogTailer`.
//!
//! - Config from env (`ONEUPTIME_URL`, `ONEUPTIME_INGESTION_KEY`/`ONEUPTIME_API_KEY`,
//!   `CLUSTER_NAME`, `ONEUPTIME_LABELS`, `NAMESPACE_INCLUDE`, `NAMESPACE_EXCLUDE`,
//!   `NODE_OS_INCLUDE`, `AGENT_NAMESPACE`, `AGENT_LABEL_SELECTOR`, `BATCH_MAX_RECORDS`,
//!   `BATCH_MAX_MS`, `LOG_RECOMBINE_*`, `MIN_SEVERITY`, `SINCE_SECONDS_ON_START`)
//! - Namespace glob filter (`*` -> `.*`), self-exclusion, `oneuptime.com/pod-logs: "false"`,
//!   node OS filter, and `service.name` derivation stripping ReplicaSet `-[a-f0-9]{6,10}$`
//! - Polls each container's log and resumes (`sinceTime`) after the newest line handed off:
//!   exported, dropped on purpose, or kept in the retry WAL, so every line ships once. Lines
//!   that could not be handed off are read again next poll, but never from more than 5
//!   minutes back; a failed log read is retried next poll, a failed node lookup once 30 s
//!   have passed
//! - RFC3339Nano timestamp splitting, 256 KiB line cap, multiline recombination (`^[^\s})\]]`),
//!   all 19 ordered severity regex readers + OTel 1..24 + `MIN_SEVERITY` filter
//! - OTLP-HTTP JSON payload builder under scope `"oneuptime.kubernetes-log-tailer"`
//! - Talks to the Kubernetes API with the ServiceAccount token (`KUBERNETES_TOKEN_PATH`) and
//!   checks its certificate against the cluster CA (`KUBERNETES_CA_PATH`), as the TypeScript
//!   tailer's in-cluster `KubeConfig` does

use crate::config::{parse_csv_list, parse_key_value_labels, resolve_ingestion_key, ConfigError};
use crate::framework::{AgentError, AgentResult, Collector, CollectorContext};
use crate::otlp::ExportFailure;
use crate::severity::{
    derive_severity, parse_min_severity, should_drop_by_min_severity, DerivedSeverity,
    LogStreamKind, MultilineRecombiner, DEFAULT_RECOMBINE_MAX_BYTES, SEVERITY_INFERRED_ATTR,
};
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_config::EnvSource;
use regex_automata::meta::Regex;
use reqwest::{Client, RequestBuilder, Response};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tracing::warn;

/// Pod annotation opting a pod out of log collection (`"false"` exact match).
pub const POD_LOGS_OPT_OUT_ANNOTATION: &str = "oneuptime.com/pod-logs";

/// How long a node whose OS could not be read waits before it is asked again
/// (`NODE_OS_RETRY_MS` in the TypeScript tailer).
const NODE_OS_RETRY: Duration = Duration::from_secs(30);

const NODE_OS_READ_FAILED: &str = "failed to read node OS; will retry";

/// How far back (seconds) a container's next read may start: lines that could be neither
/// exported nor kept in the retry WAL for longer than this are given up.
const MAX_REREAD_AGE_SECS: i64 = 300;

/// Minimum hard cap on a single unterminated log line (256 KiB).
pub const MIN_MAX_LINE_BYTES: usize = 256 * 1024;

/// OTLP instrumentation scope name matching `agents/KubernetesLogTailer/OTLPBatcher.ts`.
pub const K8S_LOG_TAILER_SCOPE: &str = "oneuptime.kubernetes-log-tailer";

static REPLICASET_SUFFIX_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"-[a-f0-9]{6,10}$").ok());

/// Configuration for the Kubernetes Log Tailer loaded from environment variables.
#[derive(Debug, Clone)]
pub struct K8sLogsConfig {
    /// Root OneUptime URL (without trailing slash).
    pub oneuptime_url: String,
    /// Telemetry ingestion key (`ONEUPTIME_INGESTION_KEY` or legacy `ONEUPTIME_API_KEY`).
    pub ingestion_key: String,
    /// Kubernetes cluster name (`CLUSTER_NAME`).
    pub cluster_name: String,
    /// Project labels promoted to `oneuptime.label.<k>`.
    pub oneuptime_labels: BTreeMap<String, String>,
    /// Namespace glob include list (empty = all).
    pub namespace_include: Vec<String>,
    /// Namespace glob exclude list (default: `["kube-system"]`).
    pub namespace_exclude: Vec<String>,
    /// Lowercased `kubernetes.io/os` allowlist (empty = all).
    pub node_os_include: Vec<String>,
    /// Optional agent namespace for self-exclusion.
    pub agent_namespace: String,
    /// Agent pod label selector for self-exclusion (default `"app.kubernetes.io/part-of=oneuptime"`).
    pub agent_label_selector: String,
    /// Max records per OTLP batch (default 500).
    pub batch_max_records: usize,
    /// Max batch flush interval in ms (default 5000).
    pub batch_max_ms: u64,
    /// Whether multiline recombination is enabled (default `true`).
    pub recombine_enabled: bool,
    /// Multiline silence flush period in ms (default 5000).
    pub recombine_flush_ms: u64,
    /// Maximum combined multiline record size in bytes (default 1 MiB).
    pub recombine_max_bytes: usize,
    /// Canonical minimum severity number (`0` = keep all).
    pub min_severity: u8,
    /// `sinceSeconds` sent on initial container stream open (default 10).
    pub since_seconds_on_start: u64,
    /// Maximum retries for OTLP log export (`EXPORT_MAX_RETRIES`, default 5).
    pub export_max_retries: u32,
    /// Seconds of sustained export failure before `/healthz` returns 503 (`HEALTH_EXPORT_FAIL_SECONDS`, default 300).
    pub health_export_fail_seconds: u64,
    /// Optional Kubernetes API base URL override (defaults to in-cluster `KUBERNETES_SERVICE_HOST:PORT`).
    pub kubernetes_api_url: Option<String>,
    /// Path to ServiceAccount bearer token.
    pub kubernetes_token_path: String,
    /// Path to the cluster CA bundle the API server's certificate is checked against
    /// (`KUBERNETES_CA_PATH`, default the ServiceAccount's `ca.crt`).
    pub kubernetes_ca_path: String,
}

impl K8sLogsConfig {
    /// Parses `K8sLogsConfig` from `EnvSource`.
    pub fn from_env(env: &EnvSource) -> Result<Self, ConfigError> {
        let oneuptime_url = env
            .get_non_empty("ONEUPTIME_URL")
            .ok_or_else(|| ConfigError::MissingRequired("ONEUPTIME_URL".to_string()))?
            .trim_end_matches('/')
            .to_string();
        let ingestion_key = resolve_ingestion_key(env).ok_or_else(|| {
            ConfigError::MissingRequired(
                "ONEUPTIME_INGESTION_KEY (or legacy ONEUPTIME_API_KEY)".to_string(),
            )
        })?;
        let cluster_name = env
            .get_non_empty("CLUSTER_NAME")
            .ok_or_else(|| ConfigError::MissingRequired("CLUSTER_NAME".to_string()))?;
        let oneuptime_labels = env
            .get_non_empty("ONEUPTIME_LABELS")
            .map(|s| parse_key_value_labels(&s))
            .unwrap_or_default();
        let namespace_include = env
            .get_non_empty("NAMESPACE_INCLUDE")
            .map(|s| parse_csv_list(&s))
            .unwrap_or_default();
        // Blank or unset NAMESPACE_EXCLUDE falls back to ["kube-system"] (matching Node).
        let namespace_exclude = match env.get_non_empty("NAMESPACE_EXCLUDE") {
            Some(raw) => {
                let list = parse_csv_list(&raw);
                if list.is_empty() {
                    vec!["kube-system".to_string()]
                } else {
                    list
                }
            }
            None => vec!["kube-system".to_string()],
        };
        let node_os_include = env
            .get_non_empty("NODE_OS_INCLUDE")
            .map(|s| {
                parse_csv_list(&s)
                    .into_iter()
                    .map(|x| x.to_ascii_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        let agent_namespace = env.get_non_empty("AGENT_NAMESPACE").unwrap_or_default();
        let agent_label_selector = env
            .get_non_empty("AGENT_LABEL_SELECTOR")
            .unwrap_or_else(|| "app.kubernetes.io/part-of=oneuptime".to_string());
        let batch_max_records = parse_usize_env(env, "BATCH_MAX_RECORDS", 500);
        let batch_max_ms = parse_u64_env(env, "BATCH_MAX_MS", 5000);
        let recombine_enabled = env
            .get_non_empty("LOG_RECOMBINE_ENABLED")
            .is_none_or(|v| !v.eq_ignore_ascii_case("false"));
        let recombine_flush_ms = parse_u64_env(env, "LOG_RECOMBINE_FLUSH_MS", 5000);
        let recombine_max_bytes =
            parse_usize_env(env, "LOG_RECOMBINE_MAX_BYTES", DEFAULT_RECOMBINE_MAX_BYTES);
        let min_severity = env
            .get_non_empty("MIN_SEVERITY")
            .map_or(0, |v| parse_min_severity(&v));
        let since_seconds_on_start = parse_u64_env(env, "SINCE_SECONDS_ON_START", 10);
        let export_max_retries = env
            .get_non_empty("EXPORT_MAX_RETRIES")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(5);
        let health_export_fail_seconds = parse_u64_env(env, "HEALTH_EXPORT_FAIL_SECONDS", 300);
        let kubernetes_api_url = env
            .get_non_empty("KUBERNETES_API_URL")
            .map(|u| u.trim_end_matches('/').to_string());
        let kubernetes_token_path = env
            .get_non_empty("KUBERNETES_TOKEN_PATH")
            .unwrap_or_else(|| "/var/run/secrets/kubernetes.io/serviceaccount/token".to_string());
        let kubernetes_ca_path = env
            .get_non_empty("KUBERNETES_CA_PATH")
            .unwrap_or_else(|| "/var/run/secrets/kubernetes.io/serviceaccount/ca.crt".to_string());

        Ok(Self {
            oneuptime_url,
            ingestion_key,
            cluster_name,
            oneuptime_labels,
            namespace_include,
            namespace_exclude,
            node_os_include,
            agent_namespace,
            agent_label_selector,
            batch_max_records,
            batch_max_ms,
            recombine_enabled,
            recombine_flush_ms,
            recombine_max_bytes,
            min_severity,
            since_seconds_on_start,
            export_max_retries,
            health_export_fail_seconds,
            kubernetes_api_url,
            kubernetes_token_path,
            kubernetes_ca_path,
        })
    }

    /// Hard single-line byte cap (`max(recombine_max_bytes, 256 KiB)`).
    pub fn max_line_bytes(&self) -> usize {
        self.recombine_max_bytes.max(MIN_MAX_LINE_BYTES)
    }
}

fn parse_usize_env(env: &EnvSource, key: &str, default: usize) -> usize {
    env.get_non_empty(key)
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(default)
}

fn parse_u64_env(env: &EnvSource, key: &str, default: u64) -> u64 {
    env.get_non_empty(key)
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(default)
}

// ============================================================================
// Filters & Pod Metadata Helpers
// ============================================================================

fn escape_regex_literal(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for ch in segment.chars() {
        if matches!(
            ch,
            '\\' | '^' | '$' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Compiles a namespace glob pattern (`*` -> `.*`, anchored `^(?:...)$`).
pub fn compile_namespace_glob(pattern: &str) -> Option<Regex> {
    let source = pattern
        .split('*')
        .map(escape_regex_literal)
        .collect::<Vec<_>>()
        .join(".*");
    Regex::new(&format!("^(?:{source})$")).ok()
}

/// Namespace include/exclude glob filter matching `NamespaceFilter.ts`.
pub struct NamespaceFilter {
    include: Vec<Regex>,
    exclude: Vec<Regex>,
}

impl std::fmt::Debug for NamespaceFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NamespaceFilter")
            .field("include_count", &self.include.len())
            .field("exclude_count", &self.exclude.len())
            .finish()
    }
}

impl NamespaceFilter {
    /// Creates a new filter from include and exclude glob lists.
    pub fn new(include_patterns: &[String], exclude_patterns: &[String]) -> Self {
        Self {
            include: include_patterns
                .iter()
                .filter_map(|p| compile_namespace_glob(p))
                .collect(),
            exclude: exclude_patterns
                .iter()
                .filter_map(|p| compile_namespace_glob(p))
                .collect(),
        }
    }

    /// Returns `true` when `namespace` passes include (if non-empty) and does not match exclude.
    pub fn is_allowed(&self, namespace: &str) -> bool {
        if !self.include.is_empty() && !self.include.iter().any(|re| re.is_match(namespace)) {
            return false;
        }
        !self.exclude.iter().any(|re| re.is_match(namespace))
    }
}

/// Minimal Kubernetes Pod metadata model used for filtering & OTLP attribution.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct K8sOwnerReference {
    /// Owner kind (`ReplicaSet`, `StatefulSet`, `DaemonSet`, `Job`, `CronJob`).
    #[serde(default)]
    pub kind: String,
    /// Owner name.
    #[serde(default)]
    pub name: String,
}

/// Container lifecycle metadata parsed from `status.*ContainerStatuses`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct K8sContainerState {
    /// Container name.
    pub name: String,
    /// Cumulative Kubernetes restart count.
    #[serde(default)]
    pub restart_count: u32,
    /// Whether `lastState.terminated` is populated (indicates a prior container crash/exit).
    #[serde(default)]
    pub has_last_terminated: bool,
    /// Whether `state.waiting.reason` is `CrashLoopBackOff` or `Error`.
    #[serde(default)]
    pub is_waiting_crash: bool,
    /// Whether `state.terminated` is currently populated.
    #[serde(default)]
    pub is_terminated: bool,
}

/// Minimal Kubernetes Pod representation parsed from `/api/v1/pods`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct K8sPodSummary {
    /// Namespace name.
    pub namespace: String,
    /// Pod name.
    pub pod_name: String,
    /// Pod UID.
    pub pod_uid: String,
    /// Scheduled node name (empty if unscheduled).
    #[serde(default)]
    pub node_name: String,
    /// Pod labels.
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    /// Pod annotations.
    #[serde(default)]
    pub annotations: BTreeMap<String, String>,
    /// Owner references.
    #[serde(default)]
    pub owner_references: Vec<K8sOwnerReference>,
    /// Started/running/terminated/crashed container names ready to tail.
    #[serde(default)]
    pub active_containers: Vec<String>,
    /// Per-container crash/restart status used for `previous=true` crash durability.
    #[serde(default)]
    pub container_states: Vec<K8sContainerState>,
}

/// Returns `true` when the pod carries `oneuptime.com/pod-logs: "false"`.
pub fn is_pod_logs_opted_out(pod: &K8sPodSummary) -> bool {
    pod.annotations
        .get(POD_LOGS_OPT_OUT_ANNOTATION)
        .is_some_and(|v| v == "false")
}

/// Returns `true` when the pod matches the agent's own namespace & label selector
/// (excluded so the tailer never ingests its own logs in a feedback loop).
pub fn matches_agent_selector(pod: &K8sPodSummary, agent_namespace: &str, selector: &str) -> bool {
    if !agent_namespace.is_empty() && pod.namespace != agent_namespace {
        return false;
    }
    let pairs: Vec<&str> = selector
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if pairs.is_empty() {
        return false;
    }
    for pair in pairs {
        if let Some((k, v)) = pair.split_once('=') {
            if k.is_empty() || pod.labels.get(k).map(String::as_str) != Some(v) {
                return false;
            }
        } else if !pod.labels.contains_key(pair) {
            return false;
        }
    }
    true
}

/// Derives `service.name` from pod `ownerReferences` (stripping ReplicaSet
/// `-[a-f0-9]{6,10}$` suffix), falling back to `app.kubernetes.io/name`, `app`,
/// and finally `pod.pod_name`.
pub fn derive_service_name(pod: &K8sPodSummary) -> String {
    for owner in &pod.owner_references {
        if owner.kind == "ReplicaSet" && !owner.name.is_empty() {
            // Strip the pod-template-hash suffix (`web-7c5ddbdf54` -> `web`).
            let base_len = REPLICASET_SUFFIX_RE
                .as_ref()
                .and_then(|re| re.find(owner.name.as_bytes()))
                .map_or(owner.name.len(), |m| m.start());
            return owner.name[..base_len].to_string();
        }
        if matches!(
            owner.kind.as_str(),
            "StatefulSet" | "DaemonSet" | "Job" | "CronJob"
        ) {
            return if owner.name.is_empty() {
                pod.pod_name.clone()
            } else {
                owner.name.clone()
            };
        }
    }
    // An empty label falls through to the next source, as in the TypeScript tailer.
    ["app.kubernetes.io/name", "app"]
        .into_iter()
        .filter_map(|key| pod.labels.get(key))
        .find(|value| !value.is_empty())
        .cloned()
        .unwrap_or_else(|| pod.pod_name.clone())
}

/// Node OS filter verdict (`allowed`, `denied`, `unknown`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeOsVerdict {
    /// Node OS is allowed (or filter inactive).
    Allowed,
    /// Node OS is excluded.
    Denied,
    /// Node OS not yet cached.
    Unknown,
}

/// Caches `nodeName -> kubernetes.io/os` lookups and enforces `NODE_OS_INCLUDE`.
#[derive(Debug, Default)]
pub struct NodeOsFilter {
    allowed: HashSet<String>,
    cache: HashMap<String, String>,
}

impl NodeOsFilter {
    /// Creates a `NodeOsFilter` from lowercased OS names (empty = allow all).
    pub fn new(include: &[String]) -> Self {
        Self {
            allowed: include.iter().map(|s| s.to_ascii_lowercase()).collect(),
            cache: HashMap::new(),
        }
    }

    /// Returns `true` when at least one OS restriction is configured.
    pub fn is_active(&self) -> bool {
        !self.allowed.is_empty()
    }

    /// Records the `kubernetes.io/os` label for `node_name`.
    pub fn record_node_os(&mut self, node_name: impl Into<String>, os: &str) {
        self.cache
            .insert(node_name.into(), os.trim().to_ascii_lowercase());
    }

    /// Evaluates whether pods on `node_name` should be tailed.
    pub fn lookup(&self, node_name: &str) -> NodeOsVerdict {
        if !self.is_active() {
            return NodeOsVerdict::Allowed;
        }
        match self.cache.get(node_name) {
            None => NodeOsVerdict::Unknown,
            Some(os) if self.allowed.contains(os) => NodeOsVerdict::Allowed,
            Some(_) => NodeOsVerdict::Denied,
        }
    }
}

// ============================================================================
// Line Splitting (256 KiB cap), RFC3339Nano Timestamp Parsing & OTLP Builder
// ============================================================================

/// Splits an incoming Kubernetes pod log line (`<RFC3339Nano> <body>`) into
/// `(timestamp_unix_nanos, body)`, preserving sub-millisecond nanoseconds.
pub fn split_k8s_timestamp_line(line: &str, fallback_now_nanos: u128) -> (String, String) {
    match parse_timestamped_line(line) {
        Some((nanos, body)) => (nanos.to_string(), body.to_string()),
        None => (fallback_now_nanos.to_string(), line.to_string()),
    }
}

/// Parses the `<RFC3339Nano> ` prefix the kubelet adds with `timestamps=true` into Unix
/// nanoseconds (clamped at the epoch); `None` when there is no representable timestamp.
fn parse_timestamped_line(line: &str) -> Option<(i64, &str)> {
    let (ts_token, body) = line.split_once(' ')?;
    let nanos = DateTime::parse_from_rfc3339(ts_token)
        .ok()?
        .timestamp_nanos_opt()?;
    Some((nanos.max(0), body))
}

/// Bounded streaming chunk-to-line splitter enforcing `max_line_bytes` (min 256 KiB).
///
/// Unterminated lines longer than `max_line_bytes` emit their bounded UTF-8 prefix
/// and discard the remainder until the next `\n`.
#[derive(Debug)]
pub struct BoundedLineSplitter {
    max_line_bytes: usize,
    carry: String,
    dropping_until_newline: bool,
}

impl BoundedLineSplitter {
    /// Creates a new line splitter with cap `max(max_line_bytes, 256 KiB)`.
    pub fn new(max_line_bytes: usize) -> Self {
        Self {
            max_line_bytes: max_line_bytes.max(MIN_MAX_LINE_BYTES),
            carry: String::new(),
            dropping_until_newline: false,
        }
    }

    /// Creates a splitter with an explicit exact cap (useful for deterministic tests).
    pub fn with_exact_cap(max_line_bytes: usize) -> Self {
        Self {
            max_line_bytes: max_line_bytes.max(1),
            carry: String::new(),
            dropping_until_newline: false,
        }
    }

    /// Feeds a UTF-8 chunk and returns all complete (or cap-truncated) lines.
    pub fn push_chunk(&mut self, chunk: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut remainder = chunk;
        if self.dropping_until_newline {
            let Some(idx) = remainder.find('\n') else {
                return out;
            };
            self.dropping_until_newline = false;
            remainder = &remainder[idx + 1..];
        }
        let mut combined = String::with_capacity(self.carry.len() + remainder.len());
        combined.push_str(&self.carry);
        combined.push_str(remainder);
        self.carry.clear();

        let mut parts: Vec<&str> = combined.split('\n').collect();
        let tail = parts.pop().unwrap_or("");
        for line in parts {
            let trimmed = line.strip_suffix('\r').unwrap_or(line);
            if trimmed.is_empty() {
                continue;
            }
            out.push(truncate_str_bytes(trimmed, self.max_line_bytes).to_string());
        }
        if tail.len() > self.max_line_bytes {
            out.push(truncate_str_bytes(tail, self.max_line_bytes).to_string());
            self.dropping_until_newline = true;
        } else {
            self.carry.push_str(tail);
        }
        out
    }

    /// Flushes any remaining trailing partial line on EOF.
    pub fn finish(&mut self) -> Option<String> {
        self.dropping_until_newline = false;
        if self.carry.is_empty() {
            return None;
        }
        let line = std::mem::take(&mut self.carry);
        let trimmed = line.strip_suffix('\r').unwrap_or(&line);
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }
}

fn truncate_str_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// One Kubernetes pod log record ready for `MIN_SEVERITY` filtering and OTLP batching.
#[derive(Debug, Clone)]
pub struct K8sLogEntry {
    /// Timestamp in Unix nanoseconds string.
    pub timestamp_nanos: String,
    /// Log body text (possibly multiline-recombined).
    pub body: String,
    /// Stream (`stdout` / `stderr`).
    pub stream: LogStreamKind,
    /// Pod namespace.
    pub namespace: String,
    /// Pod name.
    pub pod_name: String,
    /// Pod UID.
    pub pod_uid: String,
    /// Container name.
    pub container_name: String,
    /// Node name (omitted if empty).
    pub node_name: String,
    /// Derived `service.name`.
    pub service_name: String,
    /// Pod labels (`k8s.pod.label.*`).
    pub labels: BTreeMap<String, String>,
    /// Cached derived severity.
    pub severity: Option<DerivedSeverity>,
}

/// Filters entries against `min_severity` (dropping ONLY `parsed == true && number < min_severity`)
/// and groups remaining entries into the exact OTLP-HTTP JSON `resourceLogs` payload under
/// scope `"oneuptime.kubernetes-log-tailer"`.
pub fn build_k8s_otlp_logs_payload(
    cluster_name: &str,
    oneuptime_labels: &BTreeMap<String, String>,
    min_severity: u8,
    entries: Vec<K8sLogEntry>,
) -> (Value, usize) {
    let mut groups: BTreeMap<String, (Vec<Value>, Vec<Value>)> = BTreeMap::new();
    let mut kept = 0usize;

    for entry in entries {
        let severity = entry
            .severity
            .unwrap_or_else(|| derive_severity(&entry.body, entry.stream));
        if should_drop_by_min_severity(&severity, min_severity) {
            continue;
        }
        kept += 1;
        let key = format!(
            "{}|{}|{}",
            entry.namespace, entry.pod_name, entry.container_name
        );
        let (_, records) = groups.entry(key).or_insert_with(|| {
            let mut attrs = vec![
                kv("k8s.cluster.name", cluster_name),
                kv("k8s.namespace.name", &entry.namespace),
                kv("k8s.pod.name", &entry.pod_name),
                kv("k8s.pod.uid", &entry.pod_uid),
                kv("k8s.container.name", &entry.container_name),
                kv("service.name", &entry.service_name),
            ];
            if !entry.node_name.is_empty() {
                attrs.push(kv("k8s.node.name", &entry.node_name));
            }
            for (lk, lv) in &entry.labels {
                attrs.push(kv(&format!("k8s.pod.label.{lk}"), lv));
            }
            for (lk, lv) in oneuptime_labels {
                attrs.push(kv(&format!("oneuptime.label.{lk}"), lv));
            }
            (attrs, Vec::new())
        });
        let mut record_attrs = vec![kv("log.iostream", entry.stream.as_str())];
        if !severity.parsed {
            record_attrs.push(json!({
                "key": SEVERITY_INFERRED_ATTR,
                "value": { "boolValue": true },
            }));
        }
        records.push(json!({
            "timeUnixNano": entry.timestamp_nanos,
            "observedTimeUnixNano": entry.timestamp_nanos,
            "severityNumber": severity.number,
            "severityText": severity.text,
            "body": { "stringValue": entry.body },
            "attributes": record_attrs,
        }));
    }

    let resource_logs: Vec<Value> = groups
        .into_values()
        .map(|(attrs, records)| {
            json!({
                "resource": { "attributes": attrs },
                "scopeLogs": [{
                    "scope": { "name": K8S_LOG_TAILER_SCOPE },
                    "logRecords": records,
                }]
            })
        })
        .collect();

    (json!({ "resourceLogs": resource_logs }), kept)
}

fn kv(key: &str, value: &str) -> Value {
    json!({ "key": key, "value": { "stringValue": value } })
}

/// Parses a Kubernetes `/api/v1/pods` JSON list into [`K8sPodSummary`] records.
pub fn parse_k8s_pod_list(raw: &Value) -> Vec<K8sPodSummary> {
    let Some(items) = raw.get("items").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut pods = Vec::with_capacity(items.len());
    for item in items {
        let ns = str_ptr(item, "/metadata/namespace");
        let name = str_ptr(item, "/metadata/name");
        let uid = str_ptr(item, "/metadata/uid");
        if ns.is_empty() || name.is_empty() || uid.is_empty() {
            continue;
        }
        let labels = map_ptr(item, "/metadata/labels");
        let annotations = map_ptr(item, "/metadata/annotations");
        let owners: Vec<K8sOwnerReference> = item
            .pointer("/metadata/ownerReferences")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|o| K8sOwnerReference {
                        kind: str_ptr(o, "/kind").to_string(),
                        name: str_ptr(o, "/name").to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut active = Vec::new();
        let mut container_states = Vec::new();
        for status_path in [
            "/status/containerStatuses",
            "/status/initContainerStatuses",
            "/status/ephemeralContainerStatuses",
        ] {
            if let Some(statuses) = item.pointer(status_path).and_then(Value::as_array) {
                for st in statuses {
                    let cname = str_ptr(st, "/name");
                    if cname.is_empty() {
                        continue;
                    }
                    let started = st.get("started").and_then(Value::as_bool) == Some(true);
                    let running = st.pointer("/state/running").is_some_and(|v| !v.is_null());
                    let terminated = st
                        .pointer("/state/terminated")
                        .is_some_and(|v| !v.is_null());
                    let restart_count = st
                        .get("restartCount")
                        .and_then(Value::as_u64)
                        .and_then(|v| u32::try_from(v).ok())
                        .unwrap_or(0);
                    let has_last_terminated = st
                        .pointer("/lastState/terminated")
                        .is_some_and(|v| !v.is_null());
                    let waiting_reason = str_ptr(st, "/state/waiting/reason");
                    let is_waiting_crash = matches!(waiting_reason, "CrashLoopBackOff" | "Error");
                    if started
                        || running
                        || terminated
                        || has_last_terminated
                        || restart_count > 0
                        || is_waiting_crash
                    {
                        active.push(cname.to_string());
                        container_states.push(K8sContainerState {
                            name: cname.to_string(),
                            restart_count,
                            has_last_terminated,
                            is_waiting_crash,
                            is_terminated: terminated,
                        });
                    }
                }
            }
        }
        pods.push(K8sPodSummary {
            namespace: ns.to_string(),
            pod_name: name.to_string(),
            pod_uid: uid.to_string(),
            node_name: str_ptr(item, "/spec/nodeName").to_string(),
            labels,
            annotations,
            owner_references: owners,
            active_containers: active,
            container_states,
        });
    }
    pods
}

fn str_ptr<'a>(v: &'a Value, ptr: &str) -> &'a str {
    v.pointer(ptr).and_then(Value::as_str).unwrap_or("")
}

fn map_ptr(v: &Value, ptr: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(obj) = v.pointer(ptr).and_then(Value::as_object) {
        for (k, val) in obj {
            if let Some(s) = val.as_str() {
                out.insert(k.clone(), s.to_string());
            }
        }
    }
    out
}

/// Buffered multiline recombiner state held across polls until `LOG_RECOMBINE_FLUSH_MS` elapses.
#[derive(Debug)]
struct PendingRecombiner {
    recombiner: MultilineRecombiner<String>,
    newest_nanos: Option<i64>,
    last_line_nanos: i64,
}

/// What the tailer carries from one poll to the next.
#[derive(Debug)]
struct TailState {
    /// Node OS cache enforcing `NODE_OS_INCLUDE`.
    os_filter: NodeOsFilter,
    /// When each node whose OS could not be read was last asked.
    node_os_failed_at: HashMap<String, Instant>,
    /// How long such a node waits before it is asked again.
    node_os_retry: Duration,
    /// Timestamp (Unix nanos) of the newest line handed off, per `pod_uid/container`.
    cursors: HashMap<String, i64>,
    /// Last observed `restartCount` per `pod_uid/container` (detects container restarts).
    restart_counts: HashMap<String, u32>,
    /// Restart count for which `previous=true` crash logs have already been fetched.
    previous_fetched_for_restart: HashMap<String, u32>,
    /// In-flight multiline stack trace buffers held across polls up to `LOG_RECOMBINE_FLUSH_MS`.
    pending_recombiners: HashMap<String, PendingRecombiner>,
    /// Timestamp when sustained OTLP export failures started (drives `/healthz` 503).
    export_failing_since: Option<Instant>,
}

impl TailState {
    fn new(node_os_include: &[String]) -> Self {
        Self {
            os_filter: NodeOsFilter::new(node_os_include),
            node_os_failed_at: HashMap::new(),
            node_os_retry: NODE_OS_RETRY,
            cursors: HashMap::new(),
            restart_counts: HashMap::new(),
            previous_fetched_for_restart: HashMap::new(),
            pending_recombiners: HashMap::new(),
            export_failing_since: None,
        }
    }

    /// Whether to ask the API for `node_name`'s OS now: its OS is not known, and no
    /// lookup for it failed within `node_os_retry`.
    fn node_os_due(&self, node_name: &str) -> bool {
        self.os_filter.lookup(node_name) == NodeOsVerdict::Unknown
            && self
                .node_os_failed_at
                .get(node_name)
                .is_none_or(|at| at.elapsed() >= self.node_os_retry)
    }
}

/// Evaluates whether the log tailer is healthy (`200`) or degraded (`503`) based on sustained
/// OTLP export failures (`agents/KubernetesLogTailer/Health.ts:14-31`).
pub fn assess_logs_health(
    export_failing_since: Option<Instant>,
    max_fail_duration: Duration,
    last_error: Option<&str>,
) -> (bool, Vec<String>) {
    match export_failing_since {
        Some(since) if since.elapsed() >= max_fail_duration => (
            false,
            vec![format!(
                "log export has been failing for {}s{}",
                since.elapsed().as_secs(),
                last_error.map(|e| format!(": {e}")).unwrap_or_default()
            )],
        ),
        _ => (true, Vec::new()),
    }
}

/// Adds the ServiceAccount bearer token, when there is one.
/// The Kubernetes API client: it trusts the PEM certificates in the file at `cluster_ca_path`
/// (none when it is missing or holds none) on top of the bundled public roots, checks the
/// API server's certificate against them, and explicitly bypasses egress proxies for in-cluster calls.
fn kubernetes_api_client(cluster_ca_path: &str) -> AgentResult<Client> {
    let cluster_ca = fs::read(cluster_ca_path).unwrap_or_default();
    let client = reqwest::Certificate::from_pem_bundle(&cluster_ca).and_then(|certificates| {
        let builder = crate::framework::agent_http_builder()
            .timeout(Duration::from_secs(15))
            .no_proxy();
        certificates
            .into_iter()
            .fold(builder, reqwest::ClientBuilder::add_root_certificate)
            .build()
    });
    client.map_err(|e| {
        let cause = std::error::Error::source(&e)
            .map(ToString::to_string)
            .unwrap_or_default();
        AgentError::Http(format!(
            "cannot use the cluster CA {cluster_ca_path}: {e}: {cause}"
        ))
    })
}

fn authorized(req: RequestBuilder, bearer: Option<&str>) -> RequestBuilder {
    match bearer {
        Some(token) => req.bearer_auth(token),
        None => req,
    }
}

/// Reads the ServiceAccount token, or `None` when the file is missing or blank.
fn read_bearer_token(path: &str) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Reads a node's `kubernetes.io/os` label (`""` when it has none). A failed lookup is an
/// error, so that it is retried later instead of cached as a verdict.
async fn read_node_os(
    k8s_http: &Client,
    api_base: &str,
    bearer: Option<&str>,
    node_name: &str,
) -> reqwest::Result<String> {
    let url = format!("{api_base}/api/v1/nodes/{node_name}");
    let resp = authorized(k8s_http.get(url), bearer)
        .send()
        .await
        .and_then(Response::error_for_status)?;
    let node: Value = resp.json().await?;
    let os = node
        .pointer("/metadata/labels/kubernetes.io~1os")
        .and_then(Value::as_str);
    Ok(os.unwrap_or_default().to_string())
}

/// GETs a container log, returning an operator-diagnostic error string when the read fails.
async fn fetch_log_text(req: RequestBuilder) -> Result<String, String> {
    let resp = req
        .send()
        .await
        .map_err(|e| format!("request error: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        let snippet: String = body.chars().take(160).collect();
        return Err(format!("HTTP {}: {snippet}", status.as_u16()));
    }
    resp.text()
        .await
        .map_err(|e| format!("body read error: {e}"))
}

/// Native Kubernetes Log Tailer collector (`--collector=k8s-logs`).
#[derive(Debug)]
pub struct K8sLogsCollector {
    poll_interval_override: Option<Duration>,
}

impl Default for K8sLogsCollector {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy)]
struct K8sApiTarget<'a> {
    http: &'a Client,
    api_base: &'a str,
    bearer: Option<&'a str>,
}

#[derive(Clone, Copy)]
struct LogReadInput<'a> {
    text: &'a str,
    pod: &'a K8sPodSummary,
    container: &'a str,
    since: Option<i64>,
    now_nanos: i64,
    force_flush: bool,
}

impl K8sLogsCollector {
    /// Creates a `K8sLogsCollector` using `BATCH_MAX_MS` (default 5s) as its cadence.
    pub fn new() -> Self {
        Self {
            poll_interval_override: None,
        }
    }

    /// Overrides the polling interval (for tests).
    pub fn with_interval(mut self, interval: Duration) -> Self {
        self.poll_interval_override = Some(interval);
        self
    }

    async fn poll_once(
        &self,
        api: K8sApiTarget<'_>,
        cfg: &K8sLogsConfig,
        ns_filter: &NamespaceFilter,
        state: &mut TailState,
        ctx: &CollectorContext,
    ) -> AgentResult<usize> {
        let K8sApiTarget {
            http: k8s_http,
            api_base,
            bearer,
        } = api;
        // A refused listing (expired token, missing RBAC) is an error, not an empty cluster.
        let pods_val: Value = authorized(k8s_http.get(format!("{api_base}/api/v1/pods")), bearer)
            .send()
            .await
            .and_then(Response::error_for_status)
            .map_err(|e| AgentError::Http(format!("k8s list pods failed: {e}")))?
            .json()
            .await
            .map_err(|e| AgentError::Http(format!("k8s pods json failed: {e}")))?;

        let pods = parse_k8s_pod_list(&pods_val);
        let mut streams = Vec::new();
        for pod in &pods {
            if !ns_filter.is_allowed(&pod.namespace)
                || matches_agent_selector(pod, &cfg.agent_namespace, &cfg.agent_label_selector)
                || is_pod_logs_opted_out(pod)
            {
                continue;
            }
            if state.os_filter.is_active() {
                if pod.node_name.is_empty() {
                    continue;
                }
                if state.node_os_due(&pod.node_name) {
                    // A failed read is no verdict, but it holds off further reads for that
                    // node, rather than one per pod on it every poll.
                    match read_node_os(k8s_http, api_base, bearer, &pod.node_name).await {
                        Ok(os) => {
                            state.node_os_failed_at.remove(&pod.node_name);
                            state.os_filter.record_node_os(pod.node_name.clone(), &os);
                        }
                        Err(err) => {
                            let (message, node) = (NODE_OS_READ_FAILED, pod.node_name.as_str());
                            warn!(message, node, error = %err);
                            let failed_at = Instant::now();
                            state
                                .node_os_failed_at
                                .insert(pod.node_name.clone(), failed_at);
                        }
                    }
                }
                if state.os_filter.lookup(&pod.node_name) != NodeOsVerdict::Allowed {
                    continue;
                }
            }
            streams.extend(pod.active_containers.iter().map(|c| (pod, c.as_str())));
        }
        ctx.health.set_active_streams(streams.len());
        // Streams that are gone drop out.
        let live: HashSet<String> = streams
            .iter()
            .map(|(pod, container)| stream_key(pod, container))
            .collect();
        state.cursors.retain(|key, _| live.contains(key));
        state.restart_counts.retain(|key, _| live.contains(key));
        state
            .previous_fetched_for_restart
            .retain(|key, _| live.contains(key));
        state
            .pending_recombiners
            .retain(|key, _| live.contains(key));

        let now_nanos = Utc::now().timestamp_nanos_opt().unwrap_or(0).max(0);
        let mut batch = Vec::new();
        let mut shipped = 0usize;
        for (pod, container) in streams {
            let key = stream_key(pod, container);
            let cstate = pod.container_states.iter().find(|s| s.name == container);
            let restart_count = cstate.map_or(0, |s| s.restart_count);
            let prev_restarts = state.restart_counts.get(&key).copied().unwrap_or(0);
            let already_fetched_prev = state
                .previous_fetched_for_restart
                .get(&key)
                .copied()
                .unwrap_or(0);
            let needs_previous = cstate.is_some_and(|s| {
                (s.restart_count > prev_restarts && s.restart_count > already_fetched_prev)
                    || ((s.is_waiting_crash || s.has_last_terminated)
                        && s.restart_count > already_fetched_prev)
            });

            // Capture the last lines of a crashed container via `previous=true` before reading the new instance.
            if needs_previous {
                let prev_since = state.cursors.get(&key).copied();
                let prev_url = format!(
                    "{api_base}/api/v1/namespaces/{}/pods/{}/log?container={container}&timestamps=true&previous=true",
                    pod.namespace, pod.pod_name
                );
                match fetch_log_text(authorized(k8s_http.get(&prev_url), bearer)).await {
                    Ok(prev_text) => {
                        state
                            .previous_fetched_for_restart
                            .insert(key.clone(), restart_count.max(1));
                        // Terminated previous instance: force flush any pending multiline stack trace.
                        for record in read_records_with_state(
                            LogReadInput {
                                text: &prev_text,
                                pod,
                                container,
                                since: prev_since,
                                now_nanos,
                                force_flush: true,
                            },
                            cfg,
                            state,
                        ) {
                            batch.push(record);
                            if batch.len() >= cfg.batch_max_records.max(1) {
                                shipped +=
                                    hand_off(std::mem::take(&mut batch), cfg, state, ctx).await?;
                            }
                        }
                    }
                    Err(err) => {
                        warn!(
                            namespace = %pod.namespace,
                            pod = %pod.pod_name,
                            container = %container,
                            error = %err,
                            "failed to fetch previous crash logs for restarted container"
                        );
                    }
                }
            }
            if restart_count > 0 {
                state.restart_counts.insert(key.clone(), restart_count);
            }

            // Skip querying current log if the container is purely CrashLoopBackOff waiting
            // (no current running instance yet — previous=true already captured the crash).
            let waiting_only = cstate.is_some_and(|s| s.is_waiting_crash && !s.is_terminated);
            if waiting_only {
                continue;
            }

            let since = state.cursors.get(&key).copied();
            let window = read_window(since, cfg.since_seconds_on_start, now_nanos);
            let log_url = format!(
                "{api_base}/api/v1/namespaces/{}/pods/{}/log?container={container}&timestamps=true&{window}",
                pod.namespace, pod.pod_name
            );
            let text = match fetch_log_text(authorized(k8s_http.get(&log_url), bearer)).await {
                Ok(t) => t,
                Err(err) => {
                    warn!(
                        namespace = %pod.namespace,
                        pod = %pod.pod_name,
                        container = %container,
                        error = %err,
                        "failed to read container log; will retry on next poll"
                    );
                    continue;
                }
            };
            let is_terminated = cstate.is_some_and(|s| s.is_terminated);
            for record in read_records_with_state(
                LogReadInput {
                    text: &text,
                    pod,
                    container,
                    since,
                    now_nanos,
                    force_flush: is_terminated,
                },
                cfg,
                state,
            ) {
                batch.push(record);
                // Shipped as they fill, so a poll holds one container's read and one batch.
                if batch.len() >= cfg.batch_max_records.max(1) {
                    shipped += hand_off(std::mem::take(&mut batch), cfg, state, ctx).await?;
                }
            }
        }
        shipped += hand_off(batch, cfg, state, ctx).await?;
        Ok(shipped)
    }
}

/// `pod_uid/container`, the key of a container's read position.
fn stream_key(pod: &K8sPodSummary, container: &str) -> String {
    format!("{}/{}", pod.pod_uid, container)
}

/// The `sinceSeconds`/`sinceTime` window of a container's next read: after the newest line
/// already read, but never more than [`MAX_REREAD_AGE_SECS`] back, so lines that could not
/// be delivered for longer than that are given up rather than read again on every poll.
fn read_window(since: Option<i64>, since_seconds_on_start: u64, now_nanos: i64) -> String {
    let Some(since) = since else {
        return format!("sinceSeconds={since_seconds_on_start}");
    };
    let oldest = now_nanos.saturating_sub(MAX_REREAD_AGE_SECS * 1_000_000_000);
    let at = DateTime::from_timestamp_nanos(since.max(oldest));
    format!(
        "sinceTime={}",
        at.to_rfc3339_opts(SecondsFormat::Secs, true)
    )
}

/// A record read from a container's log, with the read position (`stream_key`, Unix nanos)
/// the container reaches once the record is handed off.
#[derive(Debug)]
struct ReadRecord {
    entry: K8sLogEntry,
    position: Option<(String, i64)>,
}

/// Splits a container's log, read from `since`, into records while preserving an in-flight
/// [`MultilineRecombiner`] across polls up to `LOG_RECOMBINE_FLUSH_MS` so stack traces caught
/// mid-print are never torn into two records.
fn read_records_with_state(
    input: LogReadInput<'_>,
    cfg: &K8sLogsConfig,
    state: &mut TailState,
) -> Vec<ReadRecord> {
    let LogReadInput {
        text,
        pod,
        container,
        since,
        now_nanos,
        force_flush,
    } = input;
    let key = stream_key(pod, container);
    let mut splitter = BoundedLineSplitter::new(cfg.max_line_bytes());
    let mut lines = splitter.push_chunk(text);
    lines.extend(splitter.finish());

    let mut pending = state
        .pending_recombiners
        .remove(&key)
        .unwrap_or_else(|| PendingRecombiner {
            recombiner: MultilineRecombiner::new(cfg.recombine_enabled, cfg.recombine_max_bytes),
            newest_nanos: since,
            last_line_nanos: 0,
        });
    let effective_since = since.max(pending.newest_nanos);
    let mut done = Vec::new();
    let mut newest = effective_since;

    for raw_line in &lines {
        let (nanos, ts, body) = match parse_timestamped_line(raw_line) {
            Some((nanos, _)) if effective_since.is_some_and(|last| nanos <= last) => continue,
            Some((nanos, body)) => (Some(nanos), nanos, body),
            None => (None, now_nanos, raw_line.as_str()),
        };
        let before = newest;
        newest = newest.max(nanos);
        pending.last_line_nanos = nanos.unwrap_or(0);
        if let Some(record) = pending.recombiner.push(body.to_string(), ts.to_string()) {
            done.push((
                record,
                if pending.recombiner.has_pending() {
                    before
                } else {
                    newest
                },
            ));
        }
    }

    let flush_threshold_nanos = (cfg.recombine_flush_ms as i64).saturating_mul(1_000_000);
    let age_nanos = now_nanos.saturating_sub(pending.last_line_nanos);
    let should_flush = force_flush
        || !cfg.recombine_enabled
        || !pending.recombiner.has_pending()
        || age_nanos >= flush_threshold_nanos;
    if should_flush {
        done.extend(pending.recombiner.flush().map(|record| (record, newest)));
    } else {
        pending.newest_nanos = newest;
        state.pending_recombiners.insert(key.clone(), pending);
    }

    let service_name = derive_service_name(pod);
    done.into_iter()
        .map(|((body, timestamp_nanos), position)| ReadRecord {
            entry: K8sLogEntry {
                timestamp_nanos,
                body,
                stream: LogStreamKind::Stdout,
                namespace: pod.namespace.clone(),
                pod_name: pod.pod_name.clone(),
                pod_uid: pod.pod_uid.clone(),
                container_name: container.to_string(),
                node_name: pod.node_name.clone(),
                service_name: service_name.clone(),
                labels: pod.labels.clone(),
                severity: None,
            },
            position: position.map(|nanos| (key.clone(), nanos)),
        })
        .collect()
}

/// Ships `batch`, then moves each container's read position past its records in it, once
/// they are exported, dropped on purpose (below `MIN_SEVERITY`, or refused for good), or
/// kept in the retry WAL: nothing handed off is read or shipped again. A batch that is none
/// of these leaves the positions alone, so its lines are read again next poll.
async fn hand_off(
    batch: Vec<ReadRecord>,
    cfg: &K8sLogsConfig,
    state: &mut TailState,
    ctx: &CollectorContext,
) -> AgentResult<usize> {
    let mut positions = Vec::with_capacity(batch.len());
    let entries = batch
        .into_iter()
        .map(|record| {
            positions.extend(record.position);
            record.entry
        })
        .collect();
    let (payload, kept) = build_k8s_otlp_logs_payload(
        &cfg.cluster_name,
        &cfg.oneuptime_labels,
        cfg.min_severity,
        entries,
    );
    let outcome = match kept {
        0 => Ok(()),
        _ => ctx.otlp.export_logs_or_spill(&payload, kept as u64).await,
    };
    let spilled = match outcome {
        Ok(()) => None,
        Err(ExportFailure {
            error,
            spilled: true,
        }) => Some(error),
        Err(ExportFailure { error, .. }) => return Err(error),
    };
    state.cursors.extend(positions);
    spilled.map_or(Ok(kept), Err)
}

#[async_trait]
impl Collector for K8sLogsCollector {
    fn name(&self) -> &'static str {
        "k8s-logs"
    }

    async fn run(
        &self,
        ctx: CollectorContext,
        mut shutdown: watch::Receiver<bool>,
    ) -> AgentResult<()> {
        let cfg = K8sLogsConfig::from_env(&ctx.env)?;
        let api_base = cfg.kubernetes_api_url.clone().or_else(|| {
            let host = ctx.env.get_non_empty("KUBERNETES_SERVICE_HOST")?;
            let port = ctx.env.get_non_empty("KUBERNETES_SERVICE_PORT")?;
            let formatted_host = if host.contains(':') && !host.starts_with('[') {
                format!("[{host}]")
            } else {
                host
            };
            Some(format!("https://{formatted_host}:{port}"))
        });
        let Some(api_base) = api_base else {
            return Err(AgentError::Config(ConfigError::MissingRequired(
                "KUBERNETES_API_URL or KUBERNETES_SERVICE_HOST/PORT".to_string(),
            )));
        };
        // Every request carries the ServiceAccount token, so only an API server whose
        // certificate chains to the cluster CA (or a public root) is ever sent one.
        let k8s_http = kubernetes_api_client(&cfg.kubernetes_ca_path)?;

        let ns_filter = NamespaceFilter::new(&cfg.namespace_include, &cfg.namespace_exclude);
        let mut state = TailState::new(&cfg.node_os_include);
        let cadence = self
            .poll_interval_override
            .unwrap_or_else(|| Duration::from_millis(cfg.batch_max_ms));
        let max_export_fail = Duration::from_secs(cfg.health_export_fail_seconds);
        let mut tick = tokio::time::interval(cadence);
        loop {
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break;
                    }
                }
                _ = tick.tick() => {
                    // Read on every poll: the kubelet rotates projected ServiceAccount
                    // tokens on disk, and one read at start stops working once it expires.
                    let bearer = read_bearer_token(&cfg.kubernetes_token_path);
                    match self.poll_once(
                        K8sApiTarget {
                            http: &k8s_http,
                            api_base: &api_base,
                            bearer: bearer.as_deref(),
                        },
                        &cfg,
                        &ns_filter,
                        &mut state,
                        &ctx,
                    ).await {
                        Ok(_) => {
                            state.export_failing_since = None;
                            ctx.health.set_last_export_error(None);
                            ctx.health.set_health(true, Vec::new());
                        }
                        Err(err) => {
                            let err_str = err.to_string();
                            state.export_failing_since.get_or_insert_with(Instant::now);
                            ctx.health.set_last_export_error(Some(err_str.clone()));
                            let (healthy, reasons) = assess_logs_health(
                                state.export_failing_since,
                                max_export_fail,
                                Some(&err_str),
                            );
                            ctx.health.set_health(healthy, reasons);
                            warn!(error = %err_str, "k8s-logs poll iteration failed");
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AgentRuntimeConfig, CollectorKind};
    use crate::framework::build_http_client;
    use crate::health::HealthState;
    use crate::otlp::{OtlpExporter, OtlpExporterConfig};
    use crate::test_support::{joined, scripted_otlp, LogCapture};
    use axum::routing::{get, post};
    use axum::Router;
    use flate2::read::GzDecoder;
    use parking_lot::Mutex;
    use std::future::IntoFuture;
    use std::io::Read;
    use std::net::SocketAddr;
    use std::sync::Arc;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Serves `app` on an ephemeral loopback port for the rest of the test.
    async fn serve(app: Router) -> Result<SocketAddr, Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(axum::serve(listener, app).into_future());
        Ok(addr)
    }

    fn collector_ctx(
        env: EnvSource,
        otlp: OtlpExporterConfig,
    ) -> Result<CollectorContext, Box<dyn std::error::Error>> {
        let env = Arc::new(env);
        Ok(CollectorContext {
            config: Arc::new(AgentRuntimeConfig::from_env(
                vec![CollectorKind::K8sLogs],
                &env,
            )?),
            env,
            otlp: Arc::new(OtlpExporter::new(otlp)?),
            health: Arc::new(HealthState::new("test")),
            http: build_http_client(None, Duration::from_secs(5), true)?,
        })
    }

    /// Runs one poll against the fake API at `api_base`, shipping through `otlp`.
    async fn poll(
        api_base: &str,
        otlp: OtlpExporterConfig,
        state: &mut TailState,
        extra_env: &[(&str, &str)],
    ) -> Result<AgentResult<usize>, Box<dyn std::error::Error>> {
        let mut pairs = vec![
            ("ONEUPTIME_URL", "http://127.0.0.1:1"),
            ("ONEUPTIME_INGESTION_KEY", "k"),
            ("CLUSTER_NAME", "c"),
        ];
        pairs.extend_from_slice(extra_env);
        let env = EnvSource::from_pairs(pairs);
        let cfg = K8sLogsConfig::from_env(&env)?;
        let ctx = collector_ctx(env, otlp)?;
        let ns_filter = NamespaceFilter::new(&cfg.namespace_include, &cfg.namespace_exclude);
        Ok(K8sLogsCollector::new()
            .poll_once(
                K8sApiTarget {
                    http: &ctx.http,
                    api_base,
                    bearer: None,
                },
                &cfg,
                &ns_filter,
                state,
                &ctx,
            )
            .await)
    }

    /// A pod in `app` scheduled on `node` with one started container `c`.
    fn pod_json(name: &str, node: &str) -> Value {
        json!({
            "metadata": {"namespace": "app", "name": name, "uid": format!("uid-{name}")},
            "spec": {"nodeName": node},
            "status": {"containerStatuses": [{"name": "c", "started": true}]}
        })
    }

    fn log_entry(body: &str, node_name: &str) -> K8sLogEntry {
        K8sLogEntry {
            timestamp_nanos: "1".to_string(),
            body: body.to_string(),
            stream: LogStreamKind::Stdout,
            namespace: "app".to_string(),
            pod_name: "p".to_string(),
            pod_uid: "u".to_string(),
            container_name: "c".to_string(),
            node_name: node_name.to_string(),
            service_name: "svc".to_string(),
            labels: BTreeMap::new(),
            severity: None,
        }
    }

    /// `secs` (Unix) as the kubelet's whole-second RFC 3339 form.
    fn rfc3339(secs: i64) -> String {
        DateTime::from_timestamp_nanos(secs * 1_000_000_000)
            .to_rfc3339_opts(SecondsFormat::Secs, true)
    }

    /// A log line as the kubelet prints it with `timestamps=true`, at `secs` + `nanos`.
    fn at(secs: i64, nanos: i64, body: &str) -> String {
        let ts = DateTime::from_timestamp_nanos(secs * 1_000_000_000 + nanos);
        format!("{} {body}", ts.to_rfc3339_opts(SecondsFormat::Nanos, true))
    }

    /// The log record bodies of every OTLP logs payload in `payloads`, in order.
    fn bodies_of(payloads: &[Value]) -> Vec<String> {
        payloads
            .iter()
            .flat_map(|payload| {
                payload["resourceLogs"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
            })
            .flat_map(|resource| {
                resource["scopeLogs"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
            })
            .flat_map(|scope| scope["logRecords"].as_array().cloned().unwrap_or_default())
            .filter_map(|record| record["body"]["stringValue"].as_str().map(str::to_string))
            .collect()
    }

    /// Decodes a gzipped OTLP logs body into its log record bodies.
    fn record_bodies(gzipped: &[u8]) -> Vec<String> {
        let mut text = String::new();
        let _ = GzDecoder::new(gzipped).read_to_string(&mut text);
        let payload: Value = serde_json::from_str(&text).unwrap_or_default();
        payload
            .pointer("/resourceLogs/0/scopeLogs/0/logRecords")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|r| r.pointer("/body/stringValue").and_then(Value::as_str))
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn service_names_skip_owners_without_identity_and_empty_labels() {
        let owner = |kind: &str, name: &str| K8sOwnerReference {
            kind: kind.to_string(),
            name: name.to_string(),
        };
        let mut pod = K8sPodSummary {
            pod_name: "pod-x".to_string(),
            labels: BTreeMap::from([
                ("app.kubernetes.io/name".to_string(), String::new()),
                ("app".to_string(), "checkout".to_string()),
            ]),
            owner_references: vec![owner("ReplicaSet", "batch-runner")],
            ..K8sPodSummary::default()
        };
        // Only a pod-template-hash suffix is stripped from a ReplicaSet name.
        assert_eq!(derive_service_name(&pod), "batch-runner");
        // A nameless ReplicaSet and a Node owner say nothing; a nameless Job means the pod.
        pod.owner_references = vec![
            owner("ReplicaSet", ""),
            owner("Node", "n1"),
            owner("Job", ""),
        ];
        assert_eq!(derive_service_name(&pod), "pod-x");
        // An empty app.kubernetes.io/name label falls through to `app`, as in the TS tailer.
        pod.owner_references = vec![owner("Node", "n1")];
        assert_eq!(derive_service_name(&pod), "checkout");
    }

    #[test]
    fn timestamps_out_of_range_or_unparseable_keep_the_whole_line() {
        let fallback = |line: &str| ("7".to_string(), line.to_string());
        // Past 2262 a nanosecond count no longer fits an i64.
        let late = "2300-01-01T00:00:00Z late";
        assert_eq!(split_k8s_timestamp_line(late, 7), fallback(late));
        let prose = "not-a-time but spaced";
        assert_eq!(split_k8s_timestamp_line(prose, 7), fallback(prose));
        // Pre-epoch stamps clamp to zero instead of going negative.
        assert_eq!(
            split_k8s_timestamp_line("1960-01-01T00:00:00Z old", 7),
            ("0".to_string(), "old".to_string())
        );
    }

    #[test]
    fn line_splitter_skips_blank_lines_and_cuts_on_char_boundaries() {
        let mut splitter = BoundedLineSplitter::with_exact_cap(2);
        // "a\u{e9}" is three bytes; a two-byte cut would split the "\u{e9}", so it backs off.
        assert_eq!(splitter.push_chunk("ab\n\n\r\na\u{e9}\n"), vec!["ab", "a"]);
        assert_eq!(splitter.push_chunk("x\n\r"), vec!["x"]);
        // A lone carriage return left at EOF is not a line.
        assert_eq!(splitter.finish(), None);
        assert_eq!(splitter.finish(), None);
    }

    #[test]
    fn pod_lists_skip_incomplete_pods_inactive_containers_and_non_string_labels() {
        let pods = parse_k8s_pod_list(&json!({"items": [
            {"metadata": {"namespace": "app", "name": "no-uid"}},
            {
                "metadata": {
                    "namespace": "app", "name": "p", "uid": "u",
                    "labels": {"team": "core", "replicas": 3}
                },
                "status": {"containerStatuses": [
                    {"name": "", "started": true},
                    {"name": "done", "state": {"terminated": {"exitCode": 0}}},
                    {"name": "waiting", "state": {"waiting": {"reason": "ImagePullBackOff"}}},
                    {"name": "nulled", "state": {"running": null, "terminated": null}}
                ]}
            }
        ]}));
        assert_eq!(pods.len(), 1);
        assert_eq!(pods[0].active_containers, vec!["done"]);
        assert_eq!(
            pods[0].labels,
            BTreeMap::from([("team".to_string(), "core".to_string())])
        );
        assert_eq!(pods[0].node_name, "");
    }

    #[test]
    fn payloads_leave_out_the_node_of_an_unscheduled_entry() -> TestResult {
        let (payload, kept) =
            build_k8s_otlp_logs_payload("c", &BTreeMap::new(), 0, vec![log_entry("hello", "")]);
        assert_eq!(kept, 1);
        let keys: Vec<&str> = payload
            .pointer("/resourceLogs/0/resource/attributes")
            .and_then(Value::as_array)
            .ok_or("resource attributes")?
            .iter()
            .filter_map(|a| a.get("key").and_then(Value::as_str))
            .collect();
        assert_eq!(
            keys,
            [
                "k8s.cluster.name",
                "k8s.namespace.name",
                "k8s.pod.name",
                "k8s.pod.uid",
                "k8s.container.name",
                "service.name"
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn pod_listings_that_fail_are_errors_not_an_empty_cluster() -> TestResult {
        let app = Router::new()
            .route(
                "/denied/api/v1/pods",
                get(|| async {
                    let status = json!({"kind": "Status", "code": 403, "reason": "Forbidden"});
                    (axum::http::StatusCode::FORBIDDEN, axum::Json(status))
                }),
            )
            .route("/garbage/api/v1/pods", get(|| async { "not json" }));
        let base = format!("http://{}", serve(app).await?);
        let mut state = TailState::new(&[]);
        for (api_base, expected) in [
            (format!("{base}/denied"), "403 Forbidden"),
            (format!("{base}/garbage"), "k8s pods json failed"),
            ("http://127.0.0.1:1".to_string(), "k8s list pods failed"),
        ] {
            let otlp = OtlpExporterConfig::new("http://127.0.0.1:1", "k");
            let err = poll(&api_base, otlp, &mut state, &[])
                .await?
                .err()
                .ok_or("expected the poll to fail")?;
            assert!(err.to_string().contains(expected), "{api_base}: {err}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn node_os_lookups_that_fail_are_retried_instead_of_cached() -> TestResult {
        let flaky_calls = Arc::new(Mutex::new(0u32));
        let counter = flaky_calls.clone();
        let pods = json!({"items": [
            pod_json("a", "flaky"),
            pod_json("b", "garbage"),
            pod_json("d", "bare")
        ]});
        let app = Router::new()
            .route("/api/v1/pods", get(move || async move { axum::Json(pods) }))
            .route(
                "/api/v1/nodes/flaky",
                get(move || {
                    let counter = counter.clone();
                    async move {
                        let mut calls = counter.lock();
                        *calls += 1;
                        let (status, os) = if *calls == 1 {
                            (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "")
                        } else {
                            (axum::http::StatusCode::OK, "linux")
                        };
                        let node = json!({"metadata": {"labels": {"kubernetes.io/os": os}}});
                        (status, axum::Json(node))
                    }
                }),
            )
            .route("/api/v1/nodes/garbage", get(|| async { "not json" }))
            .route(
                "/api/v1/nodes/bare",
                get(|| async { axum::Json(json!({"metadata": {}})) }),
            )
            .route(
                "/api/v1/namespaces/app/pods/a/log",
                get(|| async { "2026-01-01T00:00:00Z ERROR on flaky\n" }),
            )
            .route(
                "/otlp/v1/logs",
                post(|| async { axum::http::StatusCode::OK }),
            );
        let base = format!("http://{}", serve(app).await?);
        let mut state = TailState::new(&["linux".to_string()]);
        // Ask again as soon as a lookup fails.
        state.node_os_retry = Duration::ZERO;
        let otlp = || OtlpExporterConfig::new(&base, "k");
        assert_eq!(poll(&base, otlp(), &mut state, &[]).await??, 0);
        // A 500 or an unreadable body leaves the node unknown, so it is asked again;
        // only a node that really lacks the label is cached (as denied).
        assert_eq!(state.os_filter.lookup("flaky"), NodeOsVerdict::Unknown);
        assert_eq!(state.os_filter.lookup("garbage"), NodeOsVerdict::Unknown);
        assert_eq!(state.os_filter.lookup("bare"), NodeOsVerdict::Denied);
        assert_eq!(poll(&base, otlp(), &mut state, &[]).await??, 1);
        assert_eq!(state.os_filter.lookup("flaky"), NodeOsVerdict::Allowed);
        assert_eq!(*flaky_calls.lock(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn a_node_whose_os_lookup_failed_is_asked_again_only_after_30_seconds() -> TestResult {
        let logs = LogCapture::start()?;
        let lookups = Arc::new(Mutex::new(0u32));
        let counter = lookups.clone();
        let pods = json!({"items": [pod_json("a", "locked"), pod_json("b", "locked")]});
        let app = Router::new()
            .route("/api/v1/pods", get(move || async move { axum::Json(pods) }))
            .route(
                "/api/v1/nodes/locked",
                get(move || {
                    let counter = counter.clone();
                    async move {
                        *counter.lock() += 1;
                        axum::http::StatusCode::FORBIDDEN
                    }
                }),
            );
        let base = format!("http://{}", serve(app).await?);
        let mut state = TailState::new(&["windows".to_string()]);
        let otlp = || OtlpExporterConfig::new("http://127.0.0.1:1", "k");
        // Both pods wait on the node, but it is asked once, and not again on the next poll.
        assert_eq!(poll(&base, otlp(), &mut state, &[]).await??, 0);
        assert_eq!(*lookups.lock(), 1);
        assert_eq!(poll(&base, otlp(), &mut state, &[]).await??, 0);
        assert_eq!(*lookups.lock(), 1);
        assert_eq!(state.os_filter.lookup("locked"), NodeOsVerdict::Unknown);
        let text = logs.text()?;
        assert!(
            text.contains("failed to read node OS; will retry node=\"locked\"")
                && text.contains("403 Forbidden"),
            "{text}"
        );
        // Once 30 seconds have passed since the failure, the node is asked again, once.
        let failed_at = state
            .node_os_failed_at
            .get_mut("locked")
            .ok_or("no failed lookup recorded")?;
        *failed_at = failed_at
            .checked_sub(Duration::from_secs(31))
            .ok_or("the clock started under 31 seconds ago")?;
        assert_eq!(poll(&base, otlp(), &mut state, &[]).await??, 0);
        assert_eq!(*lookups.lock(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn log_polls_resume_after_the_newest_line_instead_of_reshipping_a_window() -> TestResult {
        // A minute ago, so that resuming is never held to the newest five minutes.
        let t0 = Utc::now().timestamp() - 60;
        let first = format!(
            "{}\n{}\n",
            at(t0 + 1, 1, "INFO one"),
            at(t0 + 2, 2, "INFO two")
        );
        let second = format!(
            "{}\n{}\nno timestamp\n",
            at(t0 + 2, 2, "INFO two"),
            at(t0 + 3, 3, "INFO three")
        );
        let queries = Arc::new(Mutex::new(Vec::<String>::new()));
        let shipped = Arc::new(Mutex::new(Vec::<String>::new()));
        let listings = Arc::new(Mutex::new(0u32));
        let (query_sink, body_sink, listing_counter) =
            (queries.clone(), shipped.clone(), listings.clone());
        let app = Router::new()
            .route(
                "/api/v1/pods",
                get(move || {
                    let listing_counter = listing_counter.clone();
                    async move {
                        let mut n = listing_counter.lock();
                        *n += 1;
                        // The pod is gone from the fifth listing on.
                        let items: Vec<Value> = (*n < 5)
                            .then(|| pod_json("web-1", "n1"))
                            .into_iter()
                            .collect();
                        axum::Json(json!({"items": items}))
                    }
                }),
            )
            .route(
                "/api/v1/namespaces/app/pods/web-1/log",
                get(move |uri: axum::http::Uri| {
                    let query_sink = query_sink.clone();
                    let (first, second) = (first.clone(), second.clone());
                    async move {
                        let mut seen = query_sink.lock();
                        seen.push(uri.query().unwrap_or_default().to_string());
                        match seen.len() {
                            1 | 2 => first,
                            3 => second,
                            _ => String::new(),
                        }
                    }
                }),
            )
            .route(
                "/otlp/v1/logs",
                post(move |body: axum::body::Bytes| {
                    let body_sink = body_sink.clone();
                    async move {
                        body_sink.lock().extend(record_bodies(&body));
                        axum::http::StatusCode::OK
                    }
                }),
            );
        let base = format!("http://{}", serve(app).await?);
        let mut state = TailState::new(&[]);

        // The first export fails, so nothing counts as read and the lines come again.
        let unreachable = OtlpExporterConfig {
            max_retries: 0,
            ..OtlpExporterConfig::new("http://127.0.0.1:1", "k")
        };
        assert!(poll(&base, unreachable, &mut state, &[]).await?.is_err());
        assert!(state.cursors.is_empty());
        let otlp = || OtlpExporterConfig::new(&base, "k");
        assert_eq!(poll(&base, otlp(), &mut state, &[]).await??, 2);
        // "two" comes back with the whole second the cursor sits in and is skipped; a
        // line without a timestamp ships but cannot move the cursor.
        assert_eq!(poll(&base, otlp(), &mut state, &[]).await??, 2);
        // Nothing new: the cursor holds.
        assert_eq!(poll(&base, otlp(), &mut state, &[]).await??, 0);
        assert_eq!(
            state.cursors.get("uid-web-1/c"),
            Some(&((t0 + 3) * 1_000_000_000 + 3))
        );
        // Once the pod is gone, so is its cursor.
        assert_eq!(poll(&base, otlp(), &mut state, &[]).await??, 0);
        assert!(state.cursors.is_empty());

        assert_eq!(
            *shipped.lock(),
            ["INFO one", "INFO two", "INFO three", "no timestamp"]
        );
        let queries = queries.lock();
        let windows: Vec<&str> = queries
            .iter()
            .filter_map(|q| q.rsplit('&').next())
            .collect();
        assert_eq!(
            windows,
            [
                "sinceSeconds=10".to_string(),
                "sinceSeconds=10".to_string(),
                format!("sinceTime={}", rfc3339(t0 + 2)),
                format!("sinceTime={}", rfc3339(t0 + 3))
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_batch_reships_nothing_handed_off_before_it_and_stops_reading() -> TestResult {
        for recombine in ["true", "false"] {
            let t0 = Utc::now().timestamp() - 60;
            let web1 = format!(
                "{}\n{}\n",
                at(t0 + 1, 0, "INFO a1"),
                at(t0 + 2, 0, "INFO a2")
            );
            let web2 = format!("{}\n", at(t0 + 3, 0, "INFO b1"));
            let reads = Arc::new(Mutex::new(Vec::<&str>::new()));
            let (reads1, reads2) = (reads.clone(), reads.clone());
            let pods = json!({"items": [pod_json("web-1", "n1"), pod_json("web-2", "n1")]});
            let app = Router::new()
                .route("/api/v1/pods", get(move || async move { axum::Json(pods) }))
                .route(
                    "/api/v1/namespaces/app/pods/web-1/log",
                    get(move || {
                        reads1.lock().push("web-1");
                        let text = web1.clone();
                        async move { text }
                    }),
                )
                .route(
                    "/api/v1/namespaces/app/pods/web-2/log",
                    get(move || {
                        reads2.lock().push("web-2");
                        let text = web2.clone();
                        async move { text }
                    }),
                );
            let base = format!("http://{}", serve(app).await?);
            // Ingest refuses the second batch once, and there is no WAL to keep it.
            let (otlp_base, accepted) = scripted_otlp(&[200, 503]).await?;
            let otlp = || OtlpExporterConfig {
                max_retries: 0,
                ..OtlpExporterConfig::new(&otlp_base, "k")
            };
            let env = [
                ("BATCH_MAX_RECORDS", "1"),
                ("LOG_RECOMBINE_ENABLED", recombine),
            ];
            let mut state = TailState::new(&[]);

            assert!(poll(&base, otlp(), &mut state, &env).await?.is_err());
            // a1 went out, so web-1 resumes after it; web-2 waits for the next poll.
            assert_eq!(
                state.cursors.get("uid-web-1/c"),
                Some(&((t0 + 1) * 1_000_000_000)),
                "recombine={recombine}"
            );
            assert_eq!(*reads.lock(), ["web-1"], "recombine={recombine}");

            assert_eq!(poll(&base, otlp(), &mut state, &env).await??, 2);
            assert_eq!(
                bodies_of(&accepted.lock()),
                ["INFO a1", "INFO a2", "INFO b1"],
                "recombine={recombine}"
            );
            assert_eq!(*reads.lock(), ["web-1", "web-1", "web-2"]);
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_batch_kept_in_the_retry_wal_is_neither_read_nor_kept_again() -> TestResult {
        let t0 = Utc::now().timestamp() - 60;
        let lines = [
            at(t0 + 1, 0, "INFO r1"),
            at(t0 + 2, 0, "INFO r2"),
            at(t0 + 3, 0, "INFO r3"),
        ];
        let reads = Arc::new(Mutex::new(0usize));
        let counter = reads.clone();
        let app = Router::new()
            .route(
                "/api/v1/pods",
                get(|| async { axum::Json(json!({"items": [pod_json("web-1", "n1")]})) }),
            )
            .route(
                "/api/v1/namespaces/app/pods/web-1/log",
                get(move || {
                    // Each read holds one line more than the one before.
                    let mut n = counter.lock();
                    *n += 1;
                    let text: String = lines[..(*n).min(3)]
                        .iter()
                        .map(|line| format!("{line}\n"))
                        .collect();
                    async move { text }
                }),
            );
        let base = format!("http://{}", serve(app).await?);
        // Ingest refuses the first two batches; the WAL keeps them.
        let (otlp_base, accepted) = scripted_otlp(&[503, 503]).await?;
        let wal_dir = tempfile::tempdir()?;
        let otlp = || OtlpExporterConfig {
            max_retries: 0,
            wal_dir: Some(wal_dir.path().to_path_buf()),
            ..OtlpExporterConfig::new(&otlp_base, "k")
        };
        let mut state = TailState::new(&[]);

        // r1 is kept in the WAL, so the next read starts after it.
        assert!(poll(&base, otlp(), &mut state, &[]).await?.is_err());
        assert_eq!(
            state.cursors.get("uid-web-1/c"),
            Some(&((t0 + 1) * 1_000_000_000))
        );
        assert!(poll(&base, otlp(), &mut state, &[]).await?.is_err());
        // r3 gets through, and the kept batches follow it, each sent once.
        assert_eq!(poll(&base, otlp(), &mut state, &[]).await??, 1);
        assert_eq!(
            bodies_of(&accepted.lock()),
            ["INFO r3", "INFO r1", "INFO r2"]
        );
        let wal = ou_db_ch::LocalDiskWal::open(ou_db_ch::WalConfig::new(wal_dir.path()))?;
        assert_eq!(wal.total_bytes(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_reread_never_starts_more_than_5_minutes_back() -> TestResult {
        let queries = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = queries.clone();
        let app = Router::new()
            .route(
                "/api/v1/pods",
                get(|| async { axum::Json(json!({"items": [pod_json("web-1", "n1")]})) }),
            )
            .route(
                "/api/v1/namespaces/app/pods/web-1/log",
                get(move |uri: axum::http::Uri| {
                    sink.lock()
                        .push(uri.query().unwrap_or_default().to_string());
                    async { "" }
                }),
            );
        let base = format!("http://{}", serve(app).await?);
        let mut state = TailState::new(&[]);
        // The lines read last are an hour old: nothing since could be delivered.
        let before = Utc::now().timestamp();
        state
            .cursors
            .insert("uid-web-1/c".to_string(), (before - 3600) * 1_000_000_000);
        let otlp = OtlpExporterConfig::new("http://127.0.0.1:1", "k");
        assert_eq!(poll(&base, otlp, &mut state, &[]).await??, 0);
        let after = Utc::now().timestamp();

        let query = queries
            .lock()
            .first()
            .cloned()
            .ok_or("the log was not read")?;
        let (_, since) = query.rsplit_once("sinceTime=").ok_or("no sinceTime")?;
        let since = DateTime::parse_from_rfc3339(since)?.timestamp();
        assert!(
            (before - 301..=after - 299).contains(&since),
            "{query} is not five minutes back"
        );
        Ok(())
    }

    #[tokio::test]
    async fn lines_below_min_severity_are_read_but_never_exported() -> TestResult {
        let app = Router::new()
            .route(
                "/api/v1/pods",
                get(|| async { axum::Json(json!({"items": [pod_json("web-1", "n1")]})) }),
            )
            .route(
                "/api/v1/namespaces/app/pods/web-1/log",
                get(|| async {
                    "2026-01-01T00:00:00Z INFO fine\n2026-01-01T00:00:01Z DEBUG chatter\n"
                }),
            );
        let base = format!("http://{}", serve(app).await?);
        let mut state = TailState::new(&[]);
        // Any export would fail against this endpoint, so Ok(0) means none was attempted.
        let unreachable = OtlpExporterConfig {
            max_retries: 0,
            ..OtlpExporterConfig::new("http://127.0.0.1:1", "k")
        };
        let shipped = poll(&base, unreachable, &mut state, &[("MIN_SEVERITY", "ERROR")]).await??;
        assert_eq!(shipped, 0);
        // Dropped on purpose, so not read again.
        assert_eq!(state.cursors.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn collector_rereads_a_rotated_service_account_token() -> TestResult {
        let dir = tempfile::tempdir()?;
        let token_path = dir.path().join("token");
        fs::write(&token_path, "tok-1\n")?;
        let (auth_tx, mut auth_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let rotate_path = token_path.clone();
        let app = Router::new().route(
            "/api/v1/pods",
            get(move |headers: axum::http::HeaderMap| {
                let (auth_tx, token_path) = (auth_tx.clone(), rotate_path.clone());
                async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_string();
                    // Swap the token the way the kubelet does: write aside, then rename.
                    let staged = token_path.with_extension("new");
                    let _ = fs::write(&staged, "tok-2\n")
                        .and_then(|()| fs::rename(&staged, &token_path));
                    let _ = auth_tx.send(auth);
                    axum::Json(json!({"items": []}))
                }
            }),
        );
        let base = format!("http://{}", serve(app).await?);
        let token_env = token_path.to_string_lossy().to_string();
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", base.as_str()),
            ("ONEUPTIME_INGESTION_KEY", "k"),
            ("CLUSTER_NAME", "c"),
            ("KUBERNETES_API_URL", base.as_str()),
            ("KUBERNETES_TOKEN_PATH", token_env.as_str()),
        ]);
        let ctx = collector_ctx(env, OtlpExporterConfig::new(&base, "k"))?;
        let (tx, rx) = watch::channel(false);
        let collector = K8sLogsCollector::new().with_interval(Duration::from_millis(10));
        let handle = tokio::spawn(async move { collector.run(ctx, rx).await });
        let wait = Duration::from_secs(5);
        let first = tokio::time::timeout(wait, auth_rx.recv()).await?;
        let second = tokio::time::timeout(wait, auth_rx.recv()).await?;
        tx.send(true)?;
        joined(handle).await??;
        assert_eq!(first.as_deref(), Some("Bearer tok-1"));
        assert_eq!(second.as_deref(), Some("Bearer tok-2"));
        Ok(())
    }

    /// Runs `openssl` in `dir`, failing the test with its stderr if it fails.
    fn openssl(dir: &std::path::Path, args: &[&str]) -> TestResult {
        let out = std::process::Command::new("openssl")
            .current_dir(dir)
            .args(args)
            .output()?;
        assert!(
            out.status.success(),
            "openssl {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(())
    }

    /// Writes a CA certificate and key (`<name>.crt`, `<name>.key`) into `dir`.
    fn make_ca(dir: &std::path::Path, name: &str) -> TestResult {
        let subject = format!("/CN={name}");
        let (key, crt) = (format!("{name}.key"), format!("{name}.crt"));
        openssl(
            dir,
            &[
                "req",
                "-x509",
                "-newkey",
                "ec",
                "-pkeyopt",
                "ec_paramgen_curve:prime256v1",
                "-nodes",
                "-days",
                "1",
                "-subj",
                &subject,
                "-keyout",
                &key,
                "-out",
                &crt,
            ],
        )
    }

    /// A Kubernetes API on 127.0.0.1 over TLS, whose certificate the CA `signer` (made by
    /// `make_ca` in `dir`) issued. It takes one connection and answers its request with no
    /// pods; the task returns that request's `Authorization` header, or `None` when the client
    /// refused the handshake.
    async fn tls_kubernetes_api(
        dir: &std::path::Path,
        signer: &str,
    ) -> Result<
        (
            String,
            tokio::task::JoinHandle<std::io::Result<Option<String>>>,
        ),
        Box<dyn std::error::Error>,
    > {
        use rustls_pki_types::pem::PemObject;
        use rustls_pki_types::{CertificateDer, PrivateKeyDer};
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

        fs::write(
            dir.join("api.ext"),
            "subjectAltName=IP:127.0.0.1\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n",
        )?;
        openssl(
            dir,
            &[
                "req",
                "-newkey",
                "ec",
                "-pkeyopt",
                "ec_paramgen_curve:prime256v1",
                "-nodes",
                "-subj",
                "/CN=kubernetes",
                "-keyout",
                "api.key",
                "-out",
                "api.csr",
            ],
        )?;
        let (ca_crt, ca_key) = (format!("{signer}.crt"), format!("{signer}.key"));
        openssl(
            dir,
            &[
                "x509",
                "-req",
                "-in",
                "api.csr",
                "-CA",
                &ca_crt,
                "-CAkey",
                &ca_key,
                "-CAcreateserial",
                "-days",
                "1",
                "-extfile",
                "api.ext",
                "-out",
                "api.crt",
            ],
        )?;
        let certificate = CertificateDer::from_pem_file(dir.join("api.crt"))?;
        let key = PrivateKeyDer::from_pem_file(dir.join("api.key"))?;
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let tls = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![certificate], key)?;
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("https://{}", listener.local_addr()?);
        let api = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await?;
            let Ok(tls) = acceptor.accept(tcp).await else {
                return Ok(None);
            };
            let mut conn = tokio::io::BufReader::new(tls);
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") && conn.read_line(&mut head).await? > 0 {}
            let no_pods = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                content-length: 12\r\nconnection: close\r\n\r\n{\"items\":[]}";
            conn.get_mut().write_all(no_pods.as_bytes()).await?;
            conn.get_mut().shutdown().await?;
            Ok(head.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("authorization")
                    .then(|| value.trim().to_string())
            }))
        });
        Ok((base, api))
    }

    /// Runs the collector against the Kubernetes API at `api_base` with the cluster CA at
    /// `ca_path` until `api` has seen its one connection, then stops it. Returns what `api`
    /// saw and the collector's last poll error.
    async fn poll_kubernetes_api_once(
        api_base: &str,
        api: tokio::task::JoinHandle<std::io::Result<Option<String>>>,
        ca_path: &std::path::Path,
        token_path: &std::path::Path,
    ) -> Result<(Option<String>, Option<String>), Box<dyn std::error::Error>> {
        let (ca, token) = (ca_path.to_string_lossy(), token_path.to_string_lossy());
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:1"),
            ("ONEUPTIME_INGESTION_KEY", "k"),
            ("CLUSTER_NAME", "c"),
            ("KUBERNETES_API_URL", api_base),
            ("KUBERNETES_CA_PATH", ca.as_ref()),
            ("KUBERNETES_TOKEN_PATH", token.as_ref()),
        ]);
        let ctx = collector_ctx(env, OtlpExporterConfig::new("http://127.0.0.1:1", "k"))?;
        let health = ctx.health.clone();
        let (tx, rx) = watch::channel(false);
        let collector = K8sLogsCollector::new().with_interval(Duration::from_secs(60));
        let handle = tokio::spawn(async move { collector.run(ctx, rx).await });
        let seen = tokio::time::timeout(Duration::from_secs(10), api).await???;
        // The poll finishes before the collector looks at the shutdown signal again.
        tx.send(true)?;
        joined(handle).await??;
        Ok((seen, health.snapshot().last_export_error))
    }

    #[tokio::test]
    async fn collector_trusts_an_api_server_the_cluster_ca_signed() -> TestResult {
        let dir = tempfile::tempdir()?;
        make_ca(dir.path(), "cluster-ca")?;
        let (base, api) = tls_kubernetes_api(dir.path(), "cluster-ca").await?;
        let token = dir.path().join("token");
        fs::write(&token, "sa-token\n")?;

        let (authorization, error) =
            poll_kubernetes_api_once(&base, api, &dir.path().join("cluster-ca.crt"), &token)
                .await?;

        assert_eq!(authorization.as_deref(), Some("Bearer sa-token"));
        assert_eq!(error, None);
        Ok(())
    }

    #[tokio::test]
    async fn collector_never_sends_its_token_to_an_api_server_the_cluster_ca_did_not_sign(
    ) -> TestResult {
        let dir = tempfile::tempdir()?;
        make_ca(dir.path(), "cluster-ca")?;
        make_ca(dir.path(), "impostor-ca")?;
        let (base, api) = tls_kubernetes_api(dir.path(), "impostor-ca").await?;
        let token = dir.path().join("token");
        fs::write(&token, "sa-token\n")?;

        let (authorization, error) =
            poll_kubernetes_api_once(&base, api, &dir.path().join("cluster-ca.crt"), &token)
                .await?;

        assert_eq!(authorization, None, "the token went to the impostor");
        let error = error.ok_or("the refused API server was not reported")?;
        assert!(error.contains(&format!("{base}/api/v1/pods")), "{error}");
        Ok(())
    }

    #[tokio::test]
    async fn a_cluster_ca_holding_a_broken_certificate_stops_the_collector() -> TestResult {
        // No certificate, in the words of the TLS that is compiled in: rustls in the agent, and
        // OpenSSL as well where the server is built with it. And one that was cut off.
        let of_no_certificate = [
            "invalid peer certificate",
            "holds no certificate that can be read",
        ];
        let cut_off = ["invalid certificate encoding"];
        for (body, said) in [("AAAA", &of_no_certificate[..]), ("MIIB*", &cut_off[..])] {
            let dir = tempfile::tempdir()?;
            let ca = dir.path().join("ca.crt");
            let pem = format!("-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n");
            fs::write(&ca, pem)?;
            let ca_env = ca.to_string_lossy();
            let env = EnvSource::from_pairs([
                ("ONEUPTIME_URL", "http://127.0.0.1:1"),
                ("ONEUPTIME_INGESTION_KEY", "k"),
                ("CLUSTER_NAME", "c"),
                ("KUBERNETES_API_URL", "https://127.0.0.1:1"),
                ("KUBERNETES_CA_PATH", ca_env.as_ref()),
            ]);
            let ctx = collector_ctx(env, OtlpExporterConfig::new("http://127.0.0.1:1", "k"))?;
            let (_tx, rx) = watch::channel(false);

            let collector = K8sLogsCollector::new();
            let ended = tokio::time::timeout(Duration::from_secs(20), collector.run(ctx, rx));
            let error = ended
                .await?
                .err()
                .ok_or("the collector started with a broken cluster CA")?;

            // Names the file and says what is wrong with it.
            let error = error.to_string();
            let prefix = format!("HTTP error: cannot use the cluster CA {}: ", ca.display());
            assert!(error.starts_with(&prefix), "{error}");
            assert!(said.iter().any(|words| error.contains(words)), "{error}");
        }
        Ok(())
    }

    #[test]
    fn the_cluster_ca_defaults_to_the_service_account_one() -> TestResult {
        let required = [
            ("ONEUPTIME_URL", "http://a"),
            ("ONEUPTIME_INGESTION_KEY", "k"),
            ("CLUSTER_NAME", "c"),
        ];
        let default = K8sLogsConfig::from_env(&EnvSource::from_pairs(required))?;
        assert_eq!(
            default.kubernetes_ca_path,
            "/var/run/secrets/kubernetes.io/serviceaccount/ca.crt"
        );
        let custom = K8sLogsConfig::from_env(&EnvSource::from_pairs(
            required
                .into_iter()
                .chain([("KUBERNETES_CA_PATH", "/etc/kubernetes/ca.pem")]),
        ))?;
        assert_eq!(custom.kubernetes_ca_path, "/etc/kubernetes/ca.pem");
        Ok(())
    }

    #[tokio::test]
    async fn collector_speaks_tls_to_an_ipv4_service_host() -> TestResult {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port().to_string();
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:1"),
            ("ONEUPTIME_INGESTION_KEY", "k"),
            ("CLUSTER_NAME", "c"),
            ("KUBERNETES_SERVICE_HOST", "127.0.0.1"),
            ("KUBERNETES_SERVICE_PORT", port.as_str()),
        ]);
        let ctx = collector_ctx(env, OtlpExporterConfig::new("http://127.0.0.1:1", "k"))?;
        let health = ctx.health.clone();
        let (tx, rx) = watch::channel(false);
        let collector = K8sLogsCollector::new().with_interval(Duration::from_secs(60));
        let handle = tokio::spawn(async move { collector.run(ctx, rx).await });
        let (mut conn, _) =
            tokio::time::timeout(Duration::from_secs(5), listener.accept()).await??;
        let mut first_byte = [0u8; 1];
        tokio::time::timeout(Duration::from_secs(5), conn.read_exact(&mut first_byte)).await??;
        drop(conn);
        tx.send(true)?;
        joined(handle).await??;
        // 0x16 opens a TLS handshake record: the in-cluster URL is https://127.0.0.1:<port>.
        assert_eq!(first_byte[0], 0x16);
        let error = health.snapshot().last_export_error.ok_or("poll error")?;
        assert!(
            error.contains(&format!("https://127.0.0.1:{port}/api/v1/pods")),
            "{error}"
        );
        Ok(())
    }

    #[test]
    fn namespace_glob_opt_out_self_exclusion_and_service_name_work() {
        let nf = NamespaceFilter::new(
            &["prod-*".to_string(), "payments".to_string()],
            &["prod-canary".to_string(), "kube-system".to_string()],
        );
        assert!(nf.is_allowed("prod-api"));
        assert!(nf.is_allowed("payments"));
        assert!(!nf.is_allowed("prod-canary"));
        assert!(!nf.is_allowed("staging"));
        assert!(!nf.is_allowed("kube-system"));
        assert!(format!("{nf:?}").contains("NamespaceFilter"));

        let mut pod = K8sPodSummary {
            namespace: "oneuptime".to_string(),
            pod_name: "checkout-7f9b8c7d6e-abc12".to_string(),
            pod_uid: "uid-1".to_string(),
            node_name: "node-win-1".to_string(),
            labels: BTreeMap::from([
                (
                    "app.kubernetes.io/part-of".to_string(),
                    "oneuptime".to_string(),
                ),
                ("app".to_string(), "checkout-lbl".to_string()),
            ]),
            annotations: BTreeMap::from([(
                POD_LOGS_OPT_OUT_ANNOTATION.to_string(),
                "false".to_string(),
            )]),
            owner_references: vec![K8sOwnerReference {
                kind: "ReplicaSet".to_string(),
                name: "checkout-7f9b8c7d6e".to_string(),
            }],
            active_containers: vec!["web".to_string()],
            container_states: Vec::new(),
        };
        assert!(is_pod_logs_opted_out(&pod));
        assert!(matches_agent_selector(
            &pod,
            "oneuptime",
            "app.kubernetes.io/part-of=oneuptime"
        ));
        assert!(!matches_agent_selector(
            &pod,
            "other-ns",
            "app.kubernetes.io/part-of=oneuptime"
        ));
        assert_eq!(derive_service_name(&pod), "checkout");

        pod.owner_references = vec![K8sOwnerReference {
            kind: "StatefulSet".to_string(),
            name: "postgres".to_string(),
        }];
        assert_eq!(derive_service_name(&pod), "postgres");

        pod.owner_references.clear();
        assert_eq!(derive_service_name(&pod), "checkout-lbl");

        let mut os_filter = NodeOsFilter::new(&["windows".to_string()]);
        assert!(os_filter.is_active());
        assert_eq!(os_filter.lookup("node-win-1"), NodeOsVerdict::Unknown);
        os_filter.record_node_os("node-win-1", "Windows");
        os_filter.record_node_os("node-lin-1", "linux");
        assert_eq!(os_filter.lookup("node-win-1"), NodeOsVerdict::Allowed);
        assert_eq!(os_filter.lookup("node-lin-1"), NodeOsVerdict::Denied);
    }

    #[test]
    fn timestamp_splitting_line_cap_and_otlp_payload_filtering_work() {
        let (ts, body) = split_k8s_timestamp_line("2026-04-22T10:12:33.123456789Z Hello world", 99);
        assert_eq!(body, "Hello world");
        assert!(ts.ends_with("123456789"));

        let (ts_fb, body_fb) = split_k8s_timestamp_line("no-timestamp-line", 42);
        assert_eq!(ts_fb, "42");
        assert_eq!(body_fb, "no-timestamp-line");

        let mut splitter = BoundedLineSplitter::with_exact_cap(8);
        assert_eq!(splitter.push_chunk("123456789012345"), vec!["12345678"]);
        assert!(splitter.push_chunk("still-dropped").is_empty());
        assert_eq!(splitter.push_chunk("discard\nnext\npar"), vec!["next"]);
        assert_eq!(splitter.finish().as_deref(), Some("par"));

        let labels = BTreeMap::from([("env".to_string(), "prod".to_string())]);
        let entries = vec![
            K8sLogEntry {
                timestamp_nanos: "100".to_string(),
                body: "[INFO] drop me under WARN".to_string(),
                stream: LogStreamKind::Stdout,
                namespace: "default".to_string(),
                pod_name: "api-1".to_string(),
                pod_uid: "u1".to_string(),
                container_name: "api".to_string(),
                node_name: "n1".to_string(),
                service_name: "api".to_string(),
                labels: BTreeMap::from([("tier".to_string(), "backend".to_string())]),
                severity: None,
            },
            K8sLogEntry {
                timestamp_nanos: "200".to_string(),
                body: "unparsed prose stays under WARN".to_string(),
                stream: LogStreamKind::Stdout,
                namespace: "default".to_string(),
                pod_name: "api-1".to_string(),
                pod_uid: "u1".to_string(),
                container_name: "api".to_string(),
                node_name: "n1".to_string(),
                service_name: "api".to_string(),
                labels: BTreeMap::from([("tier".to_string(), "backend".to_string())]),
                severity: None,
            },
            K8sLogEntry {
                timestamp_nanos: "300".to_string(),
                body: "[ERROR] keep me".to_string(),
                stream: LogStreamKind::Stdout,
                namespace: "default".to_string(),
                pod_name: "api-1".to_string(),
                pod_uid: "u1".to_string(),
                container_name: "api".to_string(),
                node_name: "n1".to_string(),
                service_name: "api".to_string(),
                labels: BTreeMap::from([("tier".to_string(), "backend".to_string())]),
                severity: None,
            },
        ];
        let (payload, kept) = build_k8s_otlp_logs_payload("prod-eks", &labels, 13, entries);
        assert_eq!(kept, 2);
        let text = payload.to_string();
        assert!(text.contains(K8S_LOG_TAILER_SCOPE));
        assert!(text.contains("k8s.cluster.name"));
        assert!(text.contains("k8s.pod.label.tier"));
        assert!(text.contains("oneuptime.label.env"));
        assert!(!text.contains("drop me under WARN"));
        assert!(text.contains("unparsed prose stays under WARN"));
        assert!(text.contains("keep me"));
    }

    #[tokio::test]
    async fn k8s_logs_collector_polls_mock_k8s_api_and_exports_otlp(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let exported = Arc::new(Mutex::new(Vec::<Value>::new()));
        let exp_clone = exported.clone();

        let app = Router::new()
            .route(
                "/api/v1/pods",
                get(|| async {
                    axum::Json(json!({
                        "items": [
                            {
                                "metadata": {
                                    "namespace": "app",
                                    "name": "web-5f6a7b8c9d-xyz",
                                    "uid": "pod-uid-1",
                                    "labels": {"team": "core"},
                                    "ownerReferences": [{"kind": "ReplicaSet", "name": "web-5f6a7b8c9d"}]
                                },
                                "spec": {"nodeName": "node-1"},
                                "status": {"containerStatuses": [{"name": "nginx", "started": true}]}
                            },
                            {
                                "metadata": {"namespace": "kube-system", "name": "coredns", "uid": "pod-uid-2"},
                                "spec": {"nodeName": "node-1"},
                                "status": {"containerStatuses": [{"name": "coredns", "started": true}]}
                            }
                        ]
                    }))
                }),
            )
            .route(
                "/api/v1/nodes/node-1",
                get(|| async {
                    axum::Json(json!({"metadata": {"labels": {"kubernetes.io/os": "linux"}}}))
                }),
            )
            .route(
                "/api/v1/namespaces/app/pods/web-5f6a7b8c9d-xyz/log",
                get(|| async {
                    "2026-04-22T10:12:33.123456789Z TypeError: bad input\n2026-04-22T10:12:33.124000000Z     at handler.js:12\n"
                }),
            )
            .route(
                "/otlp/v1/logs",
                post(move |body: axum::body::Bytes| {
                    let sink = exp_clone.clone();
                    async move {
                        let mut dec = GzDecoder::new(&body[..]);
                        let mut text = String::new();
                        let _ = dec.read_to_string(&mut text);
                        sink.lock().extend(serde_json::from_str::<Value>(&text).ok());
                        axum::http::StatusCode::OK
                    }
                }),
            );

        let base_url = format!("http://{}", serve(app).await?);

        let mut env = EnvSource::new();
        env.set("ONEUPTIME_URL", &base_url);
        env.set("ONEUPTIME_INGESTION_KEY", "k8s-ingest-key");
        env.set("CLUSTER_NAME", "prod-cluster");
        env.set("ONEUPTIME_LABELS", "env=prod");
        env.set("NODE_OS_INCLUDE", "linux");
        env.set("KUBERNETES_API_URL", &base_url);
        let env = Arc::new(env);
        let rt_cfg = Arc::new(AgentRuntimeConfig::from_env(
            vec![CollectorKind::K8sLogs],
            &env,
        )?);
        let ctx = CollectorContext {
            config: rt_cfg,
            env,
            otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(
                &base_url,
                "k8s-ingest-key",
            ))?),
            health: Arc::new(HealthState::new("test")),
            http: build_http_client(None, Duration::from_secs(5), true)?,
        };

        let col = K8sLogsCollector::new().with_interval(Duration::from_millis(40));
        let (tx, rx) = watch::channel(false);
        let handle = tokio::spawn(async move { col.run(ctx, rx).await });
        for _ in 0..40 {
            if !exported.lock().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let _ = tx.send(true);
        joined(handle).await??;

        let sent = exported.lock();
        assert!(!sent.is_empty());
        let first = &sent[0];
        let body = first
            .pointer("/resourceLogs/0/scopeLogs/0/logRecords/0/body/stringValue")
            .and_then(Value::as_str);
        assert_eq!(body, Some("TypeError: bad input\n    at handler.js:12"));
        assert_eq!(
            first.pointer("/resourceLogs/0/scopeLogs/0/logRecords/0/severityNumber"),
            Some(&json!(17))
        );
        Ok(())
    }

    #[tokio::test]
    async fn k8s_logs_config_edge_cases_node_os_filtering_and_error_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Config error & full override branches
        assert!(K8sLogsConfig::from_env(&EnvSource::new()).is_err());
        assert!(
            K8sLogsConfig::from_env(&EnvSource::from_pairs([("ONEUPTIME_URL", "http://a")]))
                .is_err()
        );
        assert!(K8sLogsConfig::from_env(&EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://a"),
            ("ONEUPTIME_INGESTION_KEY", "k"),
        ]))
        .is_err());

        let full = K8sLogsConfig::from_env(&EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://a/"),
            ("ONEUPTIME_INGESTION_KEY", "k"),
            ("CLUSTER_NAME", "c"),
            ("ONEUPTIME_LABELS", "env=prod,tier=web"),
            ("NAMESPACE_INCLUDE", "app-*"),
            ("NAMESPACE_EXCLUDE", "kube-system,temp-*"),
            ("NODE_OS_INCLUDE", "linux"),
            ("BATCH_MAX_RECORDS", "250"),
            ("BATCH_MAX_MS", "2000"),
            ("LOG_RECOMBINE_ENABLED", "false"),
            ("LOG_RECOMBINE_FLUSH_MS", "3000"),
            ("LOG_RECOMBINE_MAX_BYTES", "524288"),
            ("MIN_SEVERITY", "WARN"),
            ("SINCE_SECONDS_ON_START", "30"),
        ]))?;
        assert_eq!(full.batch_max_records, 250);
        assert_eq!(full.batch_max_ms, 2000);
        assert!(!full.recombine_enabled);
        assert_eq!(full.recombine_flush_ms, 3000);
        assert_eq!(full.min_severity, 13);
        assert_eq!(full.since_seconds_on_start, 30);
        assert_eq!(full.max_line_bytes(), 524_288);
        assert_eq!(K8sLogsCollector::default().name(), "k8s-logs");

        // Regex literal escaping with metacharacters
        let re = compile_namespace_glob("prod.ns+(a)*").ok_or("glob compiles")?;
        assert!(re.is_match("prod.ns+(a)123"));
        assert!(!re.is_match("prodXns+(a)123"));

        // Missing KUBERNETES_API_URL and KUBERNETES_SERVICE_HOST returns Config error
        let base_env = Arc::new(EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:1"),
            ("ONEUPTIME_INGESTION_KEY", "k"),
            ("CLUSTER_NAME", "c"),
        ]));
        let rt_cfg = Arc::new(AgentRuntimeConfig::from_env(
            vec![CollectorKind::K8sLogs],
            &base_env,
        )?);
        let ctx_missing = CollectorContext {
            config: rt_cfg,
            env: base_env,
            otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(
                "http://127.0.0.1:1",
                "k",
            ))?),
            health: Arc::new(HealthState::new("test")),
            http: build_http_client(None, Duration::from_secs(2), true)?,
        };
        let (_tx, rx) = watch::channel(true);
        assert!(K8sLogsCollector::new().run(ctx_missing, rx).await.is_err());

        // IPv6 KUBERNETES_SERVICE_HOST + bearer token file + immediate shutdown
        let tok_dir = tempfile::tempdir()?;
        let tok_file = tok_dir.path().join("token");
        fs::write(&tok_file, "sa-bearer-token\n")?;
        let ipv6_env = Arc::new(EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:1"),
            ("ONEUPTIME_INGESTION_KEY", "k"),
            ("CLUSTER_NAME", "c"),
            ("KUBERNETES_SERVICE_HOST", "fd00::1"),
            ("KUBERNETES_SERVICE_PORT", "443"),
            ("KUBERNETES_TOKEN_PATH", tok_file.to_string_lossy().as_ref()),
        ]));
        let rt_ipv6 = Arc::new(AgentRuntimeConfig::from_env(
            vec![CollectorKind::K8sLogs],
            &ipv6_env,
        )?);
        let ctx_ipv6 = CollectorContext {
            config: rt_ipv6,
            env: ipv6_env,
            otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(
                "http://127.0.0.1:1",
                "k",
            ))?),
            health: Arc::new(HealthState::new("test")),
            http: build_http_client(None, Duration::from_secs(2), true)?,
        };
        let (tx_i, rx_i) = watch::channel(false);
        let _ = tx_i.send(true);
        K8sLogsCollector::new()
            .with_interval(Duration::from_secs(60))
            .run(ctx_ipv6, rx_i)
            .await?;

        // poll_once with bearer token, windows node skipped, unscheduled pod skipped, 404 container log skipped, and empty entries
        let app = Router::new()
            .route(
                "/api/v1/pods",
                get(|| async {
                    axum::Json(json!({
                        "items": [
                            {
                                "metadata": {"name": "win-pod", "namespace": "app", "uid": "u1"},
                                "spec": {"nodeName": "win-node", "containers": [{"name": "c"}]},
                                "status": {"containerStatuses": [{"name": "c", "state": {"running": {}}}]}
                            },
                            {
                                "metadata": {"name": "pending-pod", "namespace": "app", "uid": "u2"},
                                "spec": {"nodeName": "", "containers": [{"name": "c"}]},
                                "status": {"containerStatuses": [{"name": "c", "state": {"running": {}}}]}
                            },
                            {
                                "metadata": {"name": "gone-pod", "namespace": "app", "uid": "u3"},
                                "spec": {"nodeName": "lin-node", "containers": [{"name": "c"}]},
                                "status": {"containerStatuses": [{"name": "c", "state": {"running": {}}}]}
                            }
                        ]
                    }))
                }),
            )
            .route(
                "/api/v1/nodes/win-node",
                get(|| async { axum::Json(json!({"metadata": {"labels": {"kubernetes.io/os": "windows"}}})) }),
            )
            .route(
                "/api/v1/nodes/lin-node",
                get(|| async { axum::Json(json!({"metadata": {"labels": {"kubernetes.io/os": "linux"}}})) }),
            )
            .route(
                "/api/v1/namespaces/app/pods/gone-pod/log",
                get(|| async { axum::http::StatusCode::NOT_FOUND }),
            );
        let addr = serve(app).await?;
        let http = build_http_client(None, Duration::from_secs(5), true)?;
        let ns_filter = NamespaceFilter::new(&[], &["kube-system".to_string()]);
        let mut os_state = TailState::new(&["linux".to_string()]);
        let env_p = Arc::new(EnvSource::from_pairs([
            ("ONEUPTIME_URL", format!("http://{addr}").as_str()),
            ("ONEUPTIME_INGESTION_KEY", "k"),
            ("CLUSTER_NAME", "c"),
            ("NODE_OS_INCLUDE", "linux"),
            ("KUBERNETES_API_URL", format!("http://{addr}").as_str()),
        ]));
        let cfg_p = K8sLogsConfig::from_env(&env_p)?;
        let ctx_p = CollectorContext {
            config: Arc::new(AgentRuntimeConfig::from_env(
                vec![CollectorKind::K8sLogs],
                &env_p,
            )?),
            env: env_p,
            otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(
                format!("http://{addr}"),
                "k",
            ))?),
            health: Arc::new(HealthState::new("test")),
            http: http.clone(),
        };
        let shipped = K8sLogsCollector::new()
            .poll_once(
                K8sApiTarget {
                    http: &http,
                    api_base: &format!("http://{addr}"),
                    bearer: Some("tok"),
                },
                &cfg_p,
                &ns_filter,
                &mut os_state,
                &ctx_p,
            )
            .await?;
        assert_eq!(shipped, 0);

        // Additional pure helpers: matches_agent_selector bare key, derive_service_name StatefulSet & fallback,
        // NodeOsFilter inactive, parse_k8s_pod_list with initContainerStatuses & non-array, and poll_once with multi-record log without trailing newline
        let mut bare_pod = K8sPodSummary {
            namespace: "ns".into(),
            pod_name: "solo-pod".into(),
            pod_uid: "u".into(),
            node_name: "n".into(),
            labels: BTreeMap::from([("agent-flag".into(), "1".into())]),
            annotations: BTreeMap::new(),
            owner_references: Vec::new(),
            active_containers: vec!["c".into()],
            container_states: Vec::new(),
        };
        assert!(!matches_agent_selector(&bare_pod, "ns", ""));
        assert!(matches_agent_selector(&bare_pod, "ns", "agent-flag"));
        assert!(!matches_agent_selector(&bare_pod, "ns", "missing-flag"));
        assert_eq!(derive_service_name(&bare_pod), "solo-pod");
        bare_pod.owner_references.push(K8sOwnerReference {
            kind: "StatefulSet".into(),
            name: "redis".into(),
        });
        assert_eq!(derive_service_name(&bare_pod), "redis");
        assert_eq!(NodeOsFilter::new(&[]).lookup("any"), NodeOsVerdict::Allowed);
        assert!(parse_k8s_pod_list(&json!({})).is_empty());
        let with_init = parse_k8s_pod_list(&json!({
            "items": [{
                "metadata": {"name": "p1", "namespace": "app", "uid": "u1"},
                "spec": {"nodeName": "n1"},
                "status": {"initContainerStatuses": [{"name": "init", "state": {"running": {}}}]}
            }]
        }));
        assert_eq!(with_init[0].active_containers, vec!["init"]);

        // Two distinct log lines without trailing newline hit both rec.push emit AND splitter.finish()
        let app2 = Router::new()
            .route(
                "/api/v1/pods",
                get(|| async {
                    axum::Json(json!({
                        "items": [{
                            "metadata": {"name": "web-1", "namespace": "app", "uid": "u9"},
                            "spec": {"nodeName": "n1"},
                            "status": {"containerStatuses": [{"name": "app", "state": {"running": {}}}]}
                        }]
                    }))
                }),
            )
            .route(
                "/api/v1/namespaces/app/pods/web-1/log",
                get(|| async { "2026-01-01T00:00:00Z INFO first line\n2026-01-01T00:00:01Z ERROR second no newline" }),
            )
            .route("/otlp/v1/logs", post(|| async { axum::http::StatusCode::OK }));
        let a2 = serve(app2).await?;
        let env2 = Arc::new(EnvSource::from_pairs([
            ("ONEUPTIME_URL", format!("http://{a2}").as_str()),
            ("ONEUPTIME_INGESTION_KEY", "k"),
            ("CLUSTER_NAME", "c"),
            ("KUBERNETES_API_URL", format!("http://{a2}").as_str()),
        ]));
        let cfg2 = K8sLogsConfig::from_env(&env2)?;
        let ctx2 = CollectorContext {
            config: Arc::new(AgentRuntimeConfig::from_env(
                vec![CollectorKind::K8sLogs],
                &env2,
            )?),
            env: env2,
            otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(
                format!("http://{a2}"),
                "k",
            ))?),
            health: Arc::new(HealthState::new("test")),
            http: http.clone(),
        };
        let mut no_os = TailState::new(&[]);
        let shipped2 = K8sLogsCollector::new()
            .poll_once(
                K8sApiTarget {
                    http: &http,
                    api_base: &format!("http://{a2}"),
                    bearer: None,
                },
                &cfg2,
                &ns_filter,
                &mut no_os,
                &ctx2,
            )
            .await?;
        assert_eq!(shipped2, 2);
        Ok(())
    }

    #[tokio::test]
    async fn issue_14471_captures_crashloop_previous_logs_multiline_across_polls_and_503_health(
    ) -> TestResult {
        // 1. Blank NAMESPACE_EXCLUDE="" falls back to ["kube-system"], EXPORT_MAX_RETRIES parsed.
        let cfg = K8sLogsConfig::from_env(&EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:1"),
            ("ONEUPTIME_INGESTION_KEY", "k"),
            ("CLUSTER_NAME", "c"),
            ("NAMESPACE_EXCLUDE", "   "),
            ("EXPORT_MAX_RETRIES", "2"),
            ("BATCH_MAX_MS", "2500"),
        ]))?;
        assert_eq!(cfg.namespace_exclude, vec!["kube-system"]);
        assert_eq!(cfg.export_max_retries, 2);
        assert_eq!(cfg.batch_max_ms, 2500);

        // 2. CrashLoopBackOff container is collected via previous=true so stack traces survive crashes.
        let t0 = Utc::now().timestamp() - 30;
        let crash_log = format!(
            "{}\n{}\n",
            at(t0 + 1, 0, "FATAL panic: out of memory"),
            at(t0 + 2, 0, "    at main.rs:42")
        );
        let queries = Arc::new(Mutex::new(Vec::<String>::new()));
        let q_sink = Arc::clone(&queries);
        let crash_pod = json!({
            "items": [{
                "metadata": {"namespace": "app", "name": "crasher", "uid": "uid-crasher"},
                "spec": {"nodeName": "n1"},
                "status": {
                    "containerStatuses": [{
                        "name": "worker",
                        "started": false,
                        "restartCount": 3,
                        "state": {"waiting": {"reason": "CrashLoopBackOff"}},
                        "lastState": {"terminated": {"exitCode": 137, "reason": "OOMKilled"}}
                    }]
                }
            }]
        });
        let app = Router::new()
            .route(
                "/api/v1/pods",
                get(move || async move { axum::Json(crash_pod.clone()) }),
            )
            .route(
                "/api/v1/namespaces/app/pods/crasher/log",
                get(move |uri: axum::http::Uri| {
                    let q_sink = Arc::clone(&q_sink);
                    let body = crash_log.clone();
                    async move {
                        let q = uri.query().unwrap_or_default().to_string();
                        q_sink.lock().push(q.clone());
                        if q.contains("previous=true") {
                            body
                        } else {
                            String::new()
                        }
                    }
                }),
            );
        let api_base = format!("http://{}", serve(app).await?);
        let (otlp_base, accepted) = scripted_otlp(&[200, 200]).await?;
        let mut state = TailState::new(&[]);
        let shipped = poll(
            &api_base,
            OtlpExporterConfig::new(&otlp_base, "k"),
            &mut state,
            &[],
        )
        .await??;
        assert_eq!(shipped, 1);
        assert!(queries.lock().iter().any(|q| q.contains("previous=true")));
        let bodies = bodies_of(&accepted.lock());
        assert_eq!(bodies.len(), 1);
        assert!(bodies[0].contains("FATAL panic: out of memory"));
        assert!(bodies[0].contains("at main.rs:42"));

        // Second poll at same restartCount=3 does NOT re-fetch previous=true.
        let prev_count = queries.lock().len();
        let shipped_again = poll(
            &api_base,
            OtlpExporterConfig::new(&otlp_base, "k"),
            &mut state,
            &[],
        )
        .await??;
        assert_eq!(shipped_again, 0);
        assert_eq!(queries.lock().len(), prev_count);

        // 3. Multiline stack trace caught mid-print across two polls is combined into ONE record.
        let now_secs = Utc::now().timestamp();
        let part1 = format!("{}\n", at(now_secs, 100, "ERROR NullPointerException"));
        let part2 = format!(
            "{}\n{}\n",
            at(now_secs, 200, "    at com.example.App.run(App.java:10)"),
            at(now_secs, 300, "INFO next unrelated request")
        );
        let step = Arc::new(Mutex::new(0u32));
        let step_c = Arc::clone(&step);
        let app_ml = Router::new()
            .route(
                "/api/v1/pods",
                get(|| async { axum::Json(json!({"items": [pod_json("ml-pod", "n1")]})) }),
            )
            .route(
                "/api/v1/namespaces/app/pods/ml-pod/log",
                get(move || {
                    let mut n = step_c.lock();
                    *n += 1;
                    let text = if *n == 1 {
                        part1.clone()
                    } else {
                        part2.clone()
                    };
                    async move { text }
                }),
            );
        let ml_base = format!("http://{}", serve(app_ml).await?);
        let (ml_otlp, ml_accepted) = scripted_otlp(&[200, 200]).await?;
        let mut ml_state = TailState::new(&[]);
        // Poll 1 holds the fresh line (< 5000ms old) waiting for continuation frames.
        let s1 = poll(
            &ml_base,
            OtlpExporterConfig::new(&ml_otlp, "k"),
            &mut ml_state,
            &[("LOG_RECOMBINE_FLUSH_MS", "5000")],
        )
        .await??;
        assert_eq!(s1, 0);
        // Poll 2 brings the continuation line + next top-level line -> emits ONE combined stack trace!
        let s2 = poll(
            &ml_base,
            OtlpExporterConfig::new(&ml_otlp, "k"),
            &mut ml_state,
            &[("LOG_RECOMBINE_FLUSH_MS", "5000")],
        )
        .await??;
        assert_eq!(s2, 1);
        let ml_bodies = bodies_of(&ml_accepted.lock());
        assert_eq!(ml_bodies.len(), 1);
        assert!(ml_bodies[0].contains("ERROR NullPointerException"));
        assert!(ml_bodies[0].contains("at com.example.App.run(App.java:10)"));

        // 4. Sustained export failure degrades /healthz to 503.
        let old_failure = Instant::now().checked_sub(Duration::from_secs(301));
        let (healthy, reasons) =
            assess_logs_health(old_failure, Duration::from_secs(300), Some("503"));
        assert!(!healthy);
        assert!(reasons.iter().any(|r| r.contains("503")));
        let (ok, _) = assess_logs_health(None, Duration::from_secs(300), None);
        assert!(ok);
        Ok(())
    }
}
