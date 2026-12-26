//! The Kubernetes log tailer: follows the logs of a cluster's pods through the Kubernetes API,
//! where no agent may run on the nodes.
//!
//! - Config from env (`ONEUPTIME_URL`, `ONEUPTIME_INGESTION_KEY`/`ONEUPTIME_API_KEY`,
//!   `CLUSTER_NAME`, `ONEUPTIME_LABELS`, `NAMESPACE_INCLUDE`, `NAMESPACE_EXCLUDE`,
//!   `NODE_OS_INCLUDE`, `SHARD_INDEX`, `SHARD_COUNT`, `AGENT_NAMESPACE`, `AGENT_LABEL_SELECTOR`, `BATCH_MAX_RECORDS`,
//!   `BATCH_MAX_MS`, `LOG_RECOMBINE_*`, `MIN_SEVERITY`, `SINCE_SECONDS_ON_START`)
//! - One watch of all pods ([`cluster`]) says which containers there are; what is in scope
//!   ([`roster`]) gets a reader of its own ([`tail`]), so that a node that does not answer
//!   keeps nobody else waiting
//! - A reader follows its container's log as `kubectl logs -f` does and goes on after the last
//!   line it took: every line is sent once, those of a pod that is deleted and of a container
//!   that crashed included
//! - What was read goes to OneUptime in batches ([`shipper`]). While OneUptime cannot be
//!   reached, the logs are read no further: their nodes keep the lines
//! - Talks to the Kubernetes API with the ServiceAccount token (`KUBERNETES_TOKEN_PATH`) and
//!   checks its certificate against the cluster CA (`KUBERNETES_CA_PATH`)

pub(crate) mod api;
mod cluster;
mod lines;
mod pods;
mod roster;
mod shipper;
mod tail;
#[cfg(test)]
mod tests;

use self::api::{address_in_cluster, KubernetesApi};
use self::cluster::PodWatch;
use self::lines::MIN_MAX_LINE_BYTES;
use self::pods::K8sPodSummary;
use self::roster::Roster;
use self::shipper::{shipper, Standing};
use self::tail::Tools;
use crate::config::{parse_csv_list, parse_key_value_labels, resolve_ingestion_key, ConfigError};
use crate::framework::{AgentError, AgentResult, Collector, CollectorContext};
use crate::severity::{parse_min_severity, DEFAULT_RECOMBINE_MAX_BYTES};
use async_trait::async_trait;
use ou_config::EnvSource;
use rand::Rng;
use regex_automata::meta::Regex;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tracing::warn;

/// Pod annotation opting a pod out of log collection (`"false"` exact match).
pub const POD_LOGS_OPT_OUT_ANNOTATION: &str = "oneuptime.com/pod-logs";

const NODE_OS_READ_FAILED: &str = "failed to read node OS; will retry";

/// News of pods that may wait for the roster.
const NEWS_AHEAD: usize = 64;

static REPLICASET_SUFFIX_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"-[a-f0-9]{6,10}$").ok());

/// How long the tailer waits for things; tests wait less.
#[derive(Debug, Clone, Copy)]
struct Pace {
    /// The pause before something that failed is tried again. It doubles each time, up to the
    /// longest one.
    first_pause: Duration,
    longest_pause: Duration,
    /// The logs of the pods found at the start are opened that far apart.
    open_every: Duration,
    /// How long a log may take to open.
    log_opens_within: Duration,
    /// How long the last lines of a run that has ended, or of a pod that is gone, may take.
    last_lines_within: Duration,
    /// How long a followed log may stay quiet before it is opened anew.
    quiet_for: Duration,
    /// How long one watch of the pods lasts.
    watch_for: Duration,
    /// How long a node whose OS could not be read waits before it is asked again.
    node_os_retry: Duration,
    /// The pause after a batch that did not get through.
    export_pause: Duration,
    /// How long the last records may take once the tailer stops. Kubernetes gives 30 seconds.
    stop_within: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            first_pause: Duration::from_secs(1),
            longest_pause: Duration::from_secs(60),
            open_every: Duration::from_millis(10),
            log_opens_within: Duration::from_secs(60),
            last_lines_within: Duration::from_secs(15),
            quiet_for: Duration::from_secs(30 * 60),
            watch_for: Duration::from_secs(300),
            node_os_retry: Duration::from_secs(30),
            export_pause: Duration::from_secs(5),
            stop_within: Duration::from_secs(20),
        }
    }
}

impl Pace {
    /// The pause after that many failures in a row, a fifth shorter or longer by chance, so
    /// that not everybody comes back in the same moment.
    fn pause_after(&self, failures: u32) -> Duration {
        let doubled = 2u32.saturating_pow(failures.saturating_sub(1));
        let pause = self.first_pause.saturating_mul(doubled);
        pause
            .min(self.longest_pause)
            .mul_f64(rand::thread_rng().gen_range(0.8..=1.2))
    }
}

/// Waits until the tailer is told to stop.
async fn stopping(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|stop| *stop).await;
}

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
    /// Namespace glob exclude list (`["kube-system"]` without the variable, none when it is empty).
    pub namespace_exclude: Vec<String>,
    /// Lowercased `kubernetes.io/os` allowlist (empty = all).
    pub node_os_include: Vec<String>,
    /// The pods that are this tailer's own (`SHARD_INDEX` of `SHARD_COUNT`, default all).
    pub share: PodShare,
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
        // Set but empty is what the chart gives when no rule excludes a namespace.
        let namespace_exclude = match env.get("NAMESPACE_EXCLUDE") {
            Some(list) => parse_csv_list(list),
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
        let share = PodShare::from_env(env)?;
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
            share,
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

/// Which pods a tailer reads, where several share a cluster's pods among them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PodShare {
    /// Which of them it is, counted from zero.
    index: u64,
    count: u64,
}

impl PodShare {
    fn from_env(env: &EnvSource) -> Result<Self, ConfigError> {
        let invalid = |key: &str, reason: String| ConfigError::InvalidValue {
            key: key.to_string(),
            reason,
        };
        let number = |key: &str, default: u64| match env.get_non_empty(key) {
            Some(text) => text
                .parse::<u64>()
                .map_err(|error| invalid(key, error.to_string())),
            None => Ok(default),
        };
        let (index, count) = (number("SHARD_INDEX", 0)?, number("SHARD_COUNT", 1)?);
        // With another number in its place, it would read what another one reads.
        if index >= count {
            let reason = format!("it is {index}, and counts {count} log tailers from 0");
            return Err(invalid("SHARD_INDEX", reason));
        }
        Ok(Self { index, count })
    }

    /// Whether the pod with this UID is one of them. It follows from the UID alone, whatever the
    /// other tailers do: every pod has one reader, also while others start, stop or move.
    fn has(self, pod_uid: &str) -> bool {
        let digest = Sha256::digest(pod_uid);
        let first_bytes = digest.iter().take(8);
        let number = first_bytes.fold(0u64, |number, byte| (number << 8) | u64::from(*byte));
        number % self.count == self.index
    }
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

/// Returns `true` when the pod carries `oneuptime.com/pod-logs: "false"`.
fn is_pod_logs_opted_out(pod: &K8sPodSummary) -> bool {
    pod.annotations
        .get(POD_LOGS_OPT_OUT_ANNOTATION)
        .is_some_and(|v| v == "false")
}

/// Returns `true` when the pod matches the agent's own namespace & label selector
/// (excluded so the tailer never ingests its own logs in a feedback loop).
fn matches_agent_selector(pod: &K8sPodSummary, agent_namespace: &str, selector: &str) -> bool {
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
fn derive_service_name(pod: &K8sPodSummary) -> String {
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

/// Says since when something fails that has failed for at least `fail_after`.
fn assess_logs_health(
    what: &str,
    failing_since: Instant,
    fail_after: Duration,
    last_error: &str,
) -> Option<String> {
    let failing_for = failing_since.elapsed();
    (failing_for >= fail_after)
        .then(|| format!("{what} for {}s: {last_error}", failing_for.as_secs()))
}

/// Native Kubernetes Log Tailer collector (`--collector=k8s-logs`).
#[derive(Debug, Default)]
pub struct K8sLogsCollector {
    pace: Pace,
}

impl K8sLogsCollector {
    /// Creates a `K8sLogsCollector`.
    pub fn new() -> Self {
        Self::default()
    }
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
        let cfg = Arc::new(K8sLogsConfig::from_env(&ctx.env)?);
        let api_base = cfg
            .kubernetes_api_url
            .clone()
            .or_else(|| address_in_cluster(&ctx.env));
        let Some(api_base) = api_base else {
            return Err(AgentError::Config(ConfigError::MissingRequired(
                "KUBERNETES_API_URL or KUBERNETES_SERVICE_HOST/PORT".to_string(),
            )));
        };
        let api = Arc::new(KubernetesApi::new(
            api_base,
            &cfg.kubernetes_ca_path,
            cfg.kubernetes_token_path.clone(),
        )?);
        let pace = self.pace;
        let fail_after = Duration::from_secs(cfg.health_export_fail_seconds);
        let standing = Arc::new(Standing::new(ctx.health.clone(), fail_after));
        let (queue, shipper) = shipper(cfg.clone(), ctx.otlp.clone(), standing.clone(), pace);
        let (news, heard) = mpsc::channel(NEWS_AHEAD);
        let pods = PodWatch {
            api: api.clone(),
            standing: standing.clone(),
            pace,
            news,
        };
        let tools = Arc::new(Tools {
            api,
            cfg,
            queue,
            standing,
            pace,
        });
        let roster = Roster::new(tools, shutdown.clone());
        // Both end with this function, however it ends.
        let (mut watching, mut shipping) = (JoinSet::new(), JoinSet::new());
        watching.spawn(pods.run());
        shipping.spawn(shipper.run());
        let work = async {
            // Once the tailer stops, the last records are in the queue: the shipper sends them
            // and ends.
            roster.run(heard).await;
            shipping.join_next().await
        };
        let too_late = async {
            stopping(&mut shutdown).await;
            tokio::time::sleep(pace.stop_within).await;
        };
        tokio::select! {
            _ = work => {}
            () = too_late => warn!("stopped before all pod logs that were read had been sent"),
        }
        if *shutdown.borrow() {
            Ok(())
        } else {
            let what = "the watch of the cluster's pods ended by itself";
            Err(AgentError::Other(what.to_string()))
        }
    }
}
