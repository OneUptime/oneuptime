//! Production Runner runtime library used by `bins/oneuptime-runner`:
//! configuration, narrow-only capability intersection, ingest HTTP client
//! (pre-spawn heartbeat, 10s lease renewal, 6-attempt result submission backoff),
//! step executors (`Bash`, `JavaScript`, `Kubectl`/`Kubernetes`, `SSH`, `McpProxy`),
//! `/metrics` KEDA endpoint, and concurrent work loops (`ou-runbook::runner_runtime`).

use crate::code_agent::{
    RunnerSandboxConfig, RunnerSandboxDriver, SandboxRuntimeMode, SandboxVerification,
};
use crate::governance::KubectlPosture;
use crate::kubectl_policy::js_trim;
use crate::server_api::RunnerCapabilitySet;
use crate::step_dirs::{default_temp_dir, node_temp_dir};
use ou_config::{EnvSource, EVERY_ADDRESS};
use ou_http_kit::TrustRoots;
use ou_runtime::own_telemetry::{
    describe_signals_exported_without_a_header, describe_unreadable_otlp_headers,
    exports_otlp_signal, read_bounded_ms, read_k8s_service_account_namespace, read_otlp_headers,
    read_prometheus_port, read_standard_otlp_headers, resolve_otlp_signal_headers,
    service_resource_attributes, OtlpResourceAttribute, OtlpSignal, ProfilingConfig, TracesSampler,
    NOT_SERVED_WITH_TELEMETRY_OFF, OTLP_ENDPOINT_SETTING, OTLP_HEADERS_SETTING, OTLP_SIGNALS,
    PROFILING_MISSING_ENDPOINT_WARNING, PROMETHEUS_PORT_SETTING,
};
use parking_lot::RwLock;
use rand::Rng as _;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::os::unix::fs::DirBuilderExt as _;
use std::os::unix::process::ExitStatusExt as _;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use thiserror::Error;
use tokio::io::AsyncReadExt as _;
use tracing::level_filters::LevelFilter;
use tracing::Instrument as _;
use url::Url;
use uuid::Uuid;

mod host_info;
mod ingest_client;
mod job_lifecycle;
mod runtime_loop;
mod step_executor;

pub(crate) use ingest_client::client_for_oneuptime;
pub use ingest_client::{
    compute_next_poll_delay_ms, is_retryable_ingest_status, result_submit_backoff,
    ClaimedRunnerJob, JobHeartbeatOutcome, KubernetesAgentRegistrationError,
    RegisteredKubernetesAgentIdentity, RunnerHeartbeatReply, RunnerIngestClient,
    RunnerOtlpExporter,
};
pub use job_lifecycle::{
    build_metrics_router, poll_code_fix_work_once, run_claimed_job_lifecycle, CodeFixPollOutcome,
    RunnerMetricsState, JOB_LEASE_MS, MAX_CONSECUTIVE_HEARTBEAT_FAILURES,
    NOT_RUN_LEASE_LOST_MESSAGE, NOT_RUN_STOPPED_MESSAGE,
};
pub use runtime_loop::RunnerRuntime;
pub use step_executor::{
    javascript_step_outcome, process_environment, process_trust_roots, truncate_bytes,
    DefaultJsStepEvaluator, JsStepEvaluator, RunnerJsStepEvaluator, RunnerStepExecutor,
    GLOBAL_RUNNER_STEP_PROCESS_UNAVAILABLE_MESSAGE,
};
pub(crate) use step_executor::{
    run_command, shell_quote, CommandRun, Keep, TRUNCATED_OUTPUT_MARKER,
};

use ingest_client::build_runner_http_client;
use job_lifecycle::{handle_prometheus_metrics, run_claimed_job_detailed};
use runtime_loop::wait_for_shutdown;

// ============================================================================
// Constants
// ============================================================================

/// The future the Runner's public async calls return. Boxed, their bodies
/// are compiled once, in this crate, whichever crate awaits them (an
/// `async fn`'s body is compiled into every crate that awaits it).
pub type BoxedFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Default Runner concurrency (`ONEUPTIME_RUNNER_CONCURRENCY`).
pub const DEFAULT_RUNNER_CONCURRENCY: usize = 1;
/// Default poll interval in ms (`ONEUPTIME_RUNNER_POLL_INTERVAL_MS`).
pub const DEFAULT_POLL_INTERVAL_MS: u64 = 5_000;
/// Maximum poll backoff delay after consecutive failures (60s, Node's `MAX_POLL_BACKOFF_MS`).
pub const MAX_POLL_BACKOFF_MS: u64 = 60_000;
/// Maximum poll interval after consecutive empty polls (15s, Node's `MAX_IDLE_POLL_INTERVAL_MS`).
pub const MAX_IDLE_POLL_INTERVAL_MS: u64 = 15_000;
/// Maximum `Retry-After` floor honored by the poll loop (5m, Node's `MAX_RETRY_AFTER_MS`).
pub const MAX_RETRY_AFTER_MS: u64 = 300_000;
/// Number of consecutive empty polls before idle poll backoff starts.
const IDLE_BACKOFF_THRESHOLD: u32 = 3;
/// Default OTLP self-telemetry metrics export cadence (60s, `OTEL_METRIC_EXPORT_INTERVAL`).
const DEFAULT_OTLP_METRICS_INTERVAL_MS: u64 = 60_000;
/// Default OTLP self-telemetry export timeout (30s, `OTEL_METRIC_EXPORT_TIMEOUT`).
const DEFAULT_OTLP_METRICS_TIMEOUT_MS: u64 = 30_000;
/// Flush interval for buffered tracing logs & spans (`OwnTelemetryCollector`).
const OTLP_LOG_SPAN_FLUSH_INTERVAL: Duration = Duration::from_secs(2);
/// Maximum log or span records batched in one OTLP HTTP request.
const OTLP_MAX_BATCH_SIZE: usize = 256;
/// Default code-fix poll interval in ms (Node's `SLEEP_WHEN_NO_TASKS_MS = 60_000`).
pub const DEFAULT_CODE_FIX_POLL_INTERVAL_MS: u64 = 60_000;
/// Default runner heartbeat interval in ms (`ONEUPTIME_RUNNER_HEARTBEAT_INTERVAL_MS`).
pub const DEFAULT_HEARTBEAT_INTERVAL_MS: u64 = 60_000;
/// Default per-job lease renewal heartbeat interval in ms (`ONEUPTIME_RUNNER_JOB_HEARTBEAT_INTERVAL_MS`).
pub const DEFAULT_JOB_HEARTBEAT_INTERVAL_MS: u64 = 10_000;
/// Pre-spawn job heartbeat timeout in ms (5 seconds).
pub const PRE_SPAWN_HEARTBEAT_TIMEOUT_MS: u64 = 5_000;
/// Default metrics HTTP port (`PORT`).
pub const DEFAULT_RUNNER_METRICS_PORT: u16 = 3875;
/// How long the `/metrics` server is given, once the Runner has signed off, to
/// answer what it is still answering before every connection left is cut
/// (Node's `HTTP_SERVER_DRAIN_MS`, HttpServerDrain.ts).
pub const METRICS_SERVER_DRAIN_MS: u64 = 5_000;
/// Maximum output bytes kept from a `Bash`, `JavaScript`, `SSH` or MCP step
/// (Node's `MAX_OUTPUT_BYTES`, Runner/Config.ts).
pub const MAX_BASH_OUTPUT_BYTES: usize = 50_000;
/// Maximum output bytes kept from a `Kubectl` step (Node's
/// `MAX_KUBECTL_OUTPUT_BYTES`): `kubectl describe` and pod logs easily pass
/// 50 KB.
pub const MAX_KUBECTL_OUTPUT_BYTES: usize = 1_000_000;
/// The end of a kubectl step's stderr that is kept, where kubectl says what
/// went wrong (Node's `STDERR_MAX_BYTES`, KubectlExecutor.ts).
const KUBECTL_STDERR_MAX_BYTES: usize = 8_000;
/// Number of result submission attempts with exponential backoff (0.5s–8s).
pub const RESULT_SUBMIT_MAX_ATTEMPTS: usize = 6;
/// Initial result submission backoff delay (500ms).
pub const RESULT_SUBMIT_BASE_DELAY_MS: u64 = 500;
/// Maximum result submission backoff delay (8s).
pub const RESULT_SUBMIT_MAX_DELAY_MS: u64 = 8_000;
/// KEDA queue-size cache TTL (10s).
pub const QUEUE_SIZE_CACHE_TTL_MS: u64 = 10_000;
/// Features advertised by this Rust Runner build.
pub const RUNNER_ADVERTISED_FEATURES: &[&str] = &["kubectl-script", "ssh-host-key", "mcp-proxy"];

/// How long a Runner has to stop once asked to when
/// `GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS` does not say (Node's
/// `DEFAULT_GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS`).
pub const DEFAULT_SHUTDOWN_OVERALL_TIMEOUT_MS: u64 = 45_000;

/// Node's `SHARED_RUNNER_REMOVED_MESSAGE` (Runner/Config.ts): a Runner
/// started with `ONEUPTIME_RUNNER_SHARED=true` does not start.
pub const SHARED_RUNNER_REMOVED_MESSAGE: &str = "ONEUPTIME_RUNNER_SHARED is set, but OneUptime no longer runs a shared Runner: its global Runners take AI code fixes now (the global-runner service of Docker Compose, the globalRunner deployment of the Helm chart). Remove this Runner from your deployment - with Docker Compose, npm run update (or docker compose up -d --remove-orphans) removes the old runner service.";

/// Node's words for a Runner started without its id (Runner/Config.ts).
pub const RUNNER_ID_NOT_SET_MESSAGE: &str = "ONEUPTIME_RUNNER_ID is not set. Create a Runner in your OneUptime dashboard (Runbooks > Runners) and copy its id and key into this container. (The Kubernetes agent's in-cluster Runner instead sets ONEUPTIME_INGESTION_KEY and ONEUPTIME_KUBERNETES_CLUSTER_NAME.)";

/// Node's words for a Runner started without its key (Runner/Config.ts).
pub const RUNNER_KEY_NOT_SET_MESSAGE: &str = "ONEUPTIME_RUNNER_KEY is not set. Create a Runner in your OneUptime dashboard (Runbooks > Runners) and copy its id and key into this container.";

/// Retained message constant describing legacy Kubernetes-agent registration
/// deprecation (charts 14.0.2–14.0.8 are now supported with a deprecation warning
/// while operators upgrade to the Kubernetes AI agent).
pub const KUBERNETES_AGENT_REGISTRATION_NOT_RUN_MESSAGE: &str = "ONEUPTIME_RUNNER_ID is not set, and this Runner does not register as the Kubernetes agent's in-cluster Runner with ONEUPTIME_INGESTION_KEY and ONEUPTIME_KUBERNETES_CLUSTER_NAME. Upgrade the Kubernetes agent chart so the Kubernetes AI agent replaces this Runner, or create a Runner in your OneUptime dashboard (Runbooks > Runners) and copy its id and key into this container.";

/// Deprecation warning emitted when starting in legacy kubernetes-agent chart
/// 14.0.2–14.0.8 registration mode (`ONEUPTIME_INGESTION_KEY` +
/// `ONEUPTIME_KUBERNETES_CLUSTER_NAME` without `ONEUPTIME_RUNNER_ID`).
pub const KUBERNETES_AGENT_REGISTRATION_DEPRECATED_WARNING: &str = "Kubernetes-agent in-cluster Runner registration (ONEUPTIME_INGESTION_KEY + ONEUPTIME_KUBERNETES_CLUSTER_NAME without ONEUPTIME_RUNNER_ID) is deprecated; upgrade the kubernetes-agent Helm chart so the Kubernetes AI agent replaces this Runner.";

// ============================================================================
// Errors
// ============================================================================

/// Errors produced by `RunnerConfig`, `RunnerIngestClient`, or `RunnerRuntime`.
#[derive(Debug, Error)]
pub enum RunnerRuntimeError {
    /// Invalid or missing configuration.
    #[error("runner configuration error: {0}")]
    Config(String),
    /// Network or HTTP error talking to OneUptime server.
    #[error("runner ingest error: {0}")]
    Ingest(String),
    /// OneUptime answered a heartbeat, and refused it.
    #[error("runner ingest error: {explanation}")]
    Refused {
        /// The status it answered.
        status: u16,
        /// `HTTP` and that status.
        reason: String,
        /// That, with what OneUptime said, or what to look at.
        explanation: String,
    },
    /// Failed to bind metrics server.
    #[error("metrics server bind error: {0}")]
    Bind(String),
}

impl RunnerRuntimeError {
    /// What went wrong, without what kind of error it is: for a heartbeat
    /// OneUptime refused, `HTTP` and its status, as Node's Runner says why
    /// it is not ready.
    pub fn reason(&self) -> &str {
        match self {
            Self::Config(reason)
            | Self::Ingest(reason)
            | Self::Refused { reason, .. }
            | Self::Bind(reason) => reason,
        }
    }

    /// What went wrong, for the Runner's log: for a heartbeat OneUptime refused, in its words.
    pub fn explanation(&self) -> &str {
        match self {
            Self::Refused { explanation, .. } => explanation,
            _ => self.reason(),
        }
    }
}

// ============================================================================
// Configuration & Narrow-Only Capability Intersection
// ============================================================================

/// Local host overrides (`ONEUPTIME_RUNNER_ENABLE_*`) that can ONLY narrow
/// authoritative server-granted capabilities, never widen them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerLocalCapabilityOverrides {
    /// `ONEUPTIME_RUNNER_ENABLE_RUNBOOKS`
    pub enable_runbooks: Option<bool>,
    /// `ONEUPTIME_RUNNER_ENABLE_CODE_FIXES`
    pub enable_code_fixes: Option<bool>,
    /// `ONEUPTIME_RUNNER_ENABLE_AI_COMMANDS`
    pub enable_ai_commands: Option<bool>,
}

/// Complete production Runner configuration loaded from environment variables.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerConfig {
    /// Base OneUptime URL (`ONEUPTIME_URL`).
    pub oneuptime_url: String,
    /// Runner UUID (`ONEUPTIME_RUNNER_ID`).
    pub runner_id: Option<String>,
    /// Runner secret key (`ONEUPTIME_RUNNER_KEY`).
    #[serde(skip_serializing)]
    pub runner_key: Option<String>,
    /// Maximum concurrent runbook/AI jobs (`ONEUPTIME_RUNNER_CONCURRENCY=1`).
    pub concurrency: usize,
    /// Poll interval in milliseconds (`ONEUPTIME_RUNNER_POLL_INTERVAL_MS=5000`).
    pub poll_interval_ms: u64,
    /// Heartbeat interval in milliseconds (`ONEUPTIME_RUNNER_HEARTBEAT_INTERVAL_MS=60000`).
    pub heartbeat_interval_ms: u64,
    /// Per-job lease renewal interval in ms (`ONEUPTIME_RUNNER_JOB_HEARTBEAT_INTERVAL_MS=10000`).
    pub job_heartbeat_interval_ms: u64,
    /// Metrics HTTP port (`PORT=3875`).
    pub metrics_port: u16,
    /// Narrow-only local capability overrides.
    pub local_overrides: RunnerLocalCapabilityOverrides,
    /// Allowlist of permitted `stdio` MCP executables (`ONEUPTIME_RUNNER_MCP_STDIO_ALLOWLIST`, fail-closed empty default).
    pub mcp_stdio_allowlist: Vec<String>,
    /// Sandbox mode (`ONEUPTIME_RUNNER_SANDBOX_MODE`).
    pub sandbox_mode: SandboxRuntimeMode,
    /// Full sandbox configuration parsed from all `ONEUPTIME_RUNNER_SANDBOX_*` environment variables.
    #[serde(default)]
    pub sandbox: RunnerSandboxConfig,
    /// What asking for that sandbox showed as the Runner started.
    pub sandbox_verification: Option<SandboxVerification>,
    /// Kubectl security posture (`ONEUPTIME_KUBECTL_ALLOW_WRITES`,
    /// `ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS`,
    /// `ONEUPTIME_KUBECTL_WRITE_NAMESPACES`, `ONEUPTIME_RUNNER_POD_NAMESPACE`).
    pub kubectl_posture: KubectlPosture,
    /// Whether this Runner operates as a shared Global Runner.
    pub is_global_runner: bool,
    /// Whether this Runner operates in in-cluster kubernetes-agent mode (disables code-fix loop).
    pub is_kubernetes_agent_mode: bool,
    /// The cluster the Kubernetes agent's Runner was installed for
    /// (`ONEUPTIME_KUBERNETES_CLUSTER_NAME`, as Node's).
    pub cluster_identifier: Option<String>,
    /// The version the Runner reports on its heartbeat (`APP_VERSION`, else
    /// `1.0.0`, as Node's `RUNNER_VERSION`).
    #[serde(default = "default_runner_version")]
    pub runner_version: String,
    /// `ONEUPTIME_RUNNER_SHARED` says `true`: the shared Runner of earlier
    /// releases, which no longer starts (Node's `isSharedRunnerSwitchOn`).
    #[serde(default)]
    pub shared_runner_switch: bool,
    /// What Node's Runner warns of in its settings as it starts, in its
    /// words: a `LOG_LEVEL`, `LOG_FORMAT` or `PORT` it cannot use, an
    /// `ONEUPTIME_RUNNER_SANDBOX_MODE` it does not know. Each setting has its
    /// default instead.
    #[serde(default)]
    pub warnings: Vec<String>,
    /// The level the Runner logs at (`LOG_LEVEL`, as Node's `readLogLevel`
    /// reads it): `DEBUG`, `INFO`, `WARN`, `ERROR` or `OFF`.
    #[serde(default = "default_log_level")]
    pub log_level: String,
    /// Whether the Runner logs JSON lines (`LOG_FORMAT=json`, as Node's
    /// `readLogFormat` reads it) rather than text.
    #[serde(default)]
    pub json_logs: bool,
    /// How long the Runner has to stop once asked to, before it is forced
    /// out (`GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS`, as Node's
    /// `GracefulShutdown` reads it).
    #[serde(default = "default_shutdown_overall_timeout_ms")]
    pub shutdown_overall_timeout_ms: u64,
    /// The Runner's temporary directory, where each step's secrets are
    /// written, and a code fix's repositories cloned, in a private directory
    /// of its own (Node's `os.tmpdir()`: `TMPDIR`, else `TMP`, else `TEMP`,
    /// else /tmp).
    #[serde(default = "default_temp_dir")]
    pub temp_dir: PathBuf,
    /// The PEM file of certificates the Runner trusts besides OpenSSL's
    /// store (`NODE_EXTRA_CA_CERTS`, as Node's Runner read it).
    #[serde(default)]
    pub extra_ca_certs: Option<PathBuf>,
    /// Project telemetry ingestion key used only in deprecated kubernetes-agent
    /// registration mode (`ONEUPTIME_INGESTION_KEY`).
    #[serde(skip_serializing, default)]
    pub ingestion_key: Option<String>,
    /// Optional Helm chart version reported during legacy kubernetes-agent
    /// registration (`ONEUPTIME_KUBERNETES_AGENT_CHART_VERSION`).
    #[serde(default)]
    pub kubernetes_agent_chart_version: Option<String>,
    /// Optional OTLP HTTP endpoint (`OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` or
    /// `OTEL_EXPORTER_OTLP_ENDPOINT`) for Runner self-telemetry traces, metrics & logs.
    #[serde(default)]
    pub otlp_endpoint: Option<String>,
    /// Optional OTLP HTTP headers from `OPENTELEMETRY_EXPORTER_OTLP_HEADERS`
    /// (supports `;` and standard `,` + percent-encoding, or `none`). May contain
    /// bearer tokens — never serialized or logged.
    #[serde(skip_serializing, default)]
    pub otlp_headers: Vec<(String, String)>,
    /// Resolved per-signal OTLP headers for `/v1/traces` (OneUptime headers over
    /// `OTEL_EXPORTER_OTLP_TRACES_HEADERS` over `OTEL_EXPORTER_OTLP_HEADERS`).
    #[serde(skip_serializing, default)]
    pub otlp_traces_headers: BTreeMap<String, String>,
    /// Resolved per-signal OTLP headers for `/v1/metrics`.
    #[serde(skip_serializing, default)]
    pub otlp_metrics_headers: BTreeMap<String, String>,
    /// Resolved per-signal OTLP headers for `/v1/logs`.
    #[serde(skip_serializing, default)]
    pub otlp_logs_headers: BTreeMap<String, String>,
    /// True when `OPENTELEMETRY_EXPORTER_OTLP_HEADERS=none` allows headerless export.
    #[serde(default)]
    pub otlp_without_headers: bool,
    /// Whether OTLP trace export (`/v1/traces`) is active.
    #[serde(default)]
    pub otlp_export_traces: bool,
    /// Whether OTLP metric export (`/v1/metrics`) is active.
    #[serde(default)]
    pub otlp_export_metrics: bool,
    /// Whether OTLP log export (`/v1/logs`) is active.
    #[serde(default)]
    pub otlp_export_logs: bool,
    /// Periodic OTLP metrics export interval (`OTEL_METRIC_EXPORT_INTERVAL`, ms).
    #[serde(default = "default_otlp_metric_export_interval_ms")]
    pub otlp_metric_export_interval_ms: u64,
    /// Per-request OTLP export timeout (`OTEL_METRIC_EXPORT_TIMEOUT`, ms).
    #[serde(default = "default_otlp_metric_export_timeout_ms")]
    pub otlp_metric_export_timeout_ms: u64,
    /// Whether OTLP metrics use delta temporality
    /// (`OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE=delta`).
    #[serde(default)]
    pub otlp_metrics_delta: bool,
    /// Trace sampling ratio (`OPENTELEMETRY_TRACES_SAMPLE_RATIO`, `0.0..=1.0`, default `1.0`).
    #[serde(default = "default_otlp_traces_sample_ratio")]
    pub otlp_traces_sample_ratio: f64,
    /// The sampler that decides in its place (`OTEL_TRACES_SAMPLER`).
    #[serde(default)]
    pub otlp_traces_sampler: Option<TracesSampler>,
    /// Optional dedicated Prometheus scrape port (`OPENTELEMETRY_PROMETHEUS_PORT`).
    #[serde(default)]
    pub prometheus_port: Option<u16>,
    /// Host address bound by the dedicated Prometheus scrape server
    /// (`OTEL_EXPORTER_PROMETHEUS_HOST`, default every address, IPv4 and IPv6).
    #[serde(default = "default_prometheus_host")]
    pub prometheus_host: String,
    /// Base OTLP resource attributes (`service.name`, `service.version`,
    /// `deployment.environment`, Kubernetes pod/namespace/deployment or `host.name`).
    #[serde(skip, default)]
    pub telemetry_resource: Vec<OtlpResourceAttribute>,
    /// Continuous profiling configuration (`ENABLE_PROFILING`, matching `Profiling.ts`).
    #[serde(skip, default)]
    pub profiling: ProfilingConfig,
    /// Whether Runner self-telemetry export is disabled (`DISABLE_TELEMETRY=true`).
    #[serde(default)]
    pub disable_telemetry: bool,
    /// Service name attached to Runner OTLP traces, metrics and logs (`OTEL_SERVICE_NAME` /
    /// `SERVICE_NAME`, defaulting to `"oneuptime-runner"`).
    #[serde(default = "default_otlp_service_name")]
    pub otlp_service_name: String,
    /// GitHub's API, which revokes the repository tokens a code fix was handed when it
    /// ends. Not a setting: tests name their own.
    #[serde(skip, default = "default_github_api_url")]
    pub github_api_url: String,
    /// Whether a repository on a Git server may be a directory of this machine
    /// (`file://`). Not a setting: for tests, whose Git server is one.
    #[serde(skip)]
    pub allows_local_repositories: bool,
}

fn default_github_api_url() -> String {
    "https://api.github.com".to_string()
}

fn default_runner_version() -> String {
    "1.0.0".to_string()
}

fn default_otlp_service_name() -> String {
    "oneuptime-runner".to_string()
}

fn default_otlp_metric_export_interval_ms() -> u64 {
    DEFAULT_OTLP_METRICS_INTERVAL_MS
}

fn default_otlp_metric_export_timeout_ms() -> u64 {
    DEFAULT_OTLP_METRICS_TIMEOUT_MS
}

fn default_otlp_traces_sample_ratio() -> f64 {
    1.0
}

fn default_prometheus_host() -> String {
    EVERY_ADDRESS.to_string()
}

fn parse_trace_sample_ratio(env: &EnvSource, key: &str, warnings: &mut Vec<String>) -> f64 {
    let Some(raw) = env.get_non_empty(key) else {
        return 1.0;
    };
    match raw.trim().parse::<f64>() {
        Ok(ratio) if ratio.is_finite() && (0.0..=1.0).contains(&ratio) => ratio,
        _ => {
            warnings.push(format!(
                "Invalid {key}=\"{raw}\" (expected a number between 0 and 1). Falling back to 1.0."
            ));
            1.0
        }
    }
}

/// How this Runner establishes its identity with OneUptime on startup.
#[derive(Clone, PartialEq, Eq)]
pub enum RunnerRegistrationMode {
    /// Standard Runner configured with `ONEUPTIME_RUNNER_ID` and `ONEUPTIME_RUNNER_KEY`.
    Static {
        /// Runner UUID.
        runner_id: Uuid,
        /// Runner secret key.
        runner_key: String,
    },
    /// Deprecated in-cluster Kubernetes-agent Runner (charts 14.0.2–14.0.8) that
    /// exchanges `ONEUPTIME_INGESTION_KEY` + `ONEUPTIME_KUBERNETES_CLUSTER_NAME`
    /// for a server-issued Runner identity via `/runner-ingest/register-kubernetes-agent`.
    KubernetesAgent {
        /// Cluster name bound to the in-cluster Runner.
        cluster_name: String,
        /// Project telemetry ingestion key presented in `x-oneuptime-token`.
        ingestion_key: String,
    },
}

/// Neither `runner_key` nor `ingestion_key` is printed.
impl fmt::Debug for RunnerRegistrationMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Static { runner_id, .. } => f
                .debug_struct("Static")
                .field("runner_id", runner_id)
                .finish_non_exhaustive(),
            Self::KubernetesAgent { cluster_name, .. } => f
                .debug_struct("KubernetesAgent")
                .field("cluster_name", cluster_name)
                .finish_non_exhaustive(),
        }
    }
}

/// Its key, ingestion key, and OTLP headers are secrets: none are printed.
impl fmt::Debug for RunnerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunnerConfig")
            .field("oneuptime_url", &self.oneuptime_url)
            .field("runner_id", &self.runner_id)
            .field("concurrency", &self.concurrency)
            .field("poll_interval_ms", &self.poll_interval_ms)
            .field("heartbeat_interval_ms", &self.heartbeat_interval_ms)
            .field("job_heartbeat_interval_ms", &self.job_heartbeat_interval_ms)
            .field("metrics_port", &self.metrics_port)
            .field("local_overrides", &self.local_overrides)
            .field("mcp_stdio_allowlist", &self.mcp_stdio_allowlist)
            .field("sandbox_mode", &self.sandbox_mode)
            .field("sandbox", &self.sandbox)
            .field("sandbox_verification", &self.sandbox_verification)
            .field("kubectl_posture", &self.kubectl_posture)
            .field("is_global_runner", &self.is_global_runner)
            .field("is_kubernetes_agent_mode", &self.is_kubernetes_agent_mode)
            .field("cluster_identifier", &self.cluster_identifier)
            .field("runner_version", &self.runner_version)
            .field("temp_dir", &self.temp_dir)
            .field("extra_ca_certs", &self.extra_ca_certs)
            .field(
                "kubernetes_agent_chart_version",
                &self.kubernetes_agent_chart_version,
            )
            .field("otlp_endpoint", &self.otlp_endpoint)
            .field("otlp_export_traces", &self.otlp_export_traces)
            .field("otlp_export_metrics", &self.otlp_export_metrics)
            .field("otlp_export_logs", &self.otlp_export_logs)
            .field("prometheus_port", &self.prometheus_port)
            .field("profiling", &self.profiling)
            .field("disable_telemetry", &self.disable_telemetry)
            .field("otlp_service_name", &self.otlp_service_name)
            .finish_non_exhaustive()
    }
}

impl RunnerConfig {
    /// Parses `RunnerConfig` cleanly from an `ou_config::EnvSource`.
    pub fn from_env(env: &EnvSource) -> Result<Self, RunnerRuntimeError> {
        // Unset, the Runner does not start (`validate_for_run`).
        let oneuptime_url = env.get_non_empty("ONEUPTIME_URL").unwrap_or_default();
        if !oneuptime_url.is_empty() {
            Url::parse(&oneuptime_url).map_err(|e| {
                RunnerRuntimeError::Config(format!("invalid ONEUPTIME_URL `{oneuptime_url}`: {e}"))
            })?;
        }
        let mut warnings = Vec::new();
        let log_level = read_log_level(env, &mut warnings);
        let json_logs = read_log_format_is_json(env, &mut warnings);
        let shutdown_overall_timeout_ms = read_shutdown_overall_timeout_ms(env, &mut warnings);

        // Node's minimums (Runner/Config.ts); a value below one is not
        // raised to it but replaced by the default.
        let concurrency = usize::try_from(parse_number_with_default(
            env,
            "ONEUPTIME_RUNNER_CONCURRENCY",
            DEFAULT_RUNNER_CONCURRENCY as u64,
            1,
        ))
        .unwrap_or(usize::MAX);
        let poll_interval_ms = parse_number_with_default(
            env,
            "ONEUPTIME_RUNNER_POLL_INTERVAL_MS",
            DEFAULT_POLL_INTERVAL_MS,
            1_000,
        );
        let heartbeat_interval_ms = parse_number_with_default(
            env,
            "ONEUPTIME_RUNNER_HEARTBEAT_INTERVAL_MS",
            DEFAULT_HEARTBEAT_INTERVAL_MS,
            5_000,
        );
        let job_heartbeat_interval_ms = parse_number_with_default(
            env,
            "ONEUPTIME_RUNNER_JOB_HEARTBEAT_INTERVAL_MS",
            DEFAULT_JOB_HEARTBEAT_INTERVAL_MS,
            1_000,
        );
        let metrics_port = read_port(env, &mut warnings);

        let is_global_runner = read_switch(env, "ONEUPTIME_RUNNER_IS_GLOBAL", &mut warnings);
        // Node's `IS_KUBERNETES_AGENT_MODE` (Runner/Config.ts): a Runner
        // without an id whose chart gives it its cluster's name and an
        // ingestion key; the Rust-only switch can turn the mode on too, never
        // off.
        let runner_id = env.get_non_empty("ONEUPTIME_RUNNER_ID");
        let cluster_identifier = env.get_non_empty("ONEUPTIME_KUBERNETES_CLUSTER_NAME");
        let ingestion_key = env.get_non_empty("ONEUPTIME_INGESTION_KEY");
        let kubernetes_agent_chart_version =
            env.get_non_empty("ONEUPTIME_KUBERNETES_AGENT_CHART_VERSION");
        let uses_legacy_k8s_registration =
            runner_id.is_none() && cluster_identifier.is_some() && ingestion_key.is_some();
        let is_kubernetes_agent_mode =
            read_switch(env, "ONEUPTIME_KUBERNETES_AGENT_MODE", &mut warnings)
                || uses_legacy_k8s_registration;
        if uses_legacy_k8s_registration {
            warnings.push(KUBERNETES_AGENT_REGISTRATION_DEPRECATED_WARNING.to_string());
        }

        let runner_version = env
            .get("APP_VERSION")
            .filter(|version| !version.is_empty())
            .map_or_else(default_runner_version, str::to_string);
        let telemetry = parse_runner_telemetry_from_env(env, &runner_version, &mut warnings);

        // Node's `parseRunnerSandboxConfigFromEnv`: parse all `ONEUPTIME_RUNNER_SANDBOX_*`
        // variables; an unrecognized mode falls back to host mode and warns.
        let sandbox = RunnerSandboxConfig::from_env(env, is_global_runner);
        let sandbox_mode = sandbox.mode;
        if let Some(ref raw) = sandbox.invalid_mode_value {
            warnings.push(format!(
                "ONEUPTIME_RUNNER_SANDBOX_MODE=\"{raw}\" is not a recognised sandbox mode; falling back to un-sandboxed host mode (refused on Global Runners). Valid values: host, docker, podman, gvisor, kata."
            ));
        }

        // Settings Node's Runner read that this one does not: said once at start, so an
        // operator who set one knows it has no effect (#14472, finding 13).
        for (key, message) in SETTINGS_THIS_RUNNER_IGNORES {
            if env.get_non_empty(key).is_some() {
                warnings.push((*message).to_string());
            }
        }

        // Node's `parseMcpStdioAllowlist`: valid commands only, split at
        // commas, semicolons and line ends.
        let mcp_stdio_allowlist = crate::mcp_proxy::parse_stdio_allowlist(
            env.get(crate::mcp_proxy::STDIO_ALLOWLIST_ENV_VAR),
        );

        let kubectl_posture = parse_kubectl_posture_from_env(env, is_kubernetes_agent_mode);

        Ok(Self {
            oneuptime_url,
            runner_id,
            runner_key: env.get_non_empty("ONEUPTIME_RUNNER_KEY"),
            concurrency,
            poll_interval_ms,
            heartbeat_interval_ms,
            job_heartbeat_interval_ms,
            metrics_port,
            local_overrides: RunnerLocalCapabilityOverrides {
                enable_runbooks: parse_capability_override(env, "ONEUPTIME_RUNNER_ENABLE_RUNBOOKS"),
                enable_code_fixes: parse_capability_override(
                    env,
                    "ONEUPTIME_RUNNER_ENABLE_CODE_FIXES",
                ),
                enable_ai_commands: parse_capability_override(
                    env,
                    "ONEUPTIME_RUNNER_ENABLE_AI_COMMANDS",
                ),
            },
            mcp_stdio_allowlist,
            sandbox_mode,
            sandbox,
            sandbox_verification: None,
            kubectl_posture,
            is_global_runner,
            is_kubernetes_agent_mode,
            cluster_identifier,
            runner_version,
            shared_runner_switch: js_trim(env.get("ONEUPTIME_RUNNER_SHARED").unwrap_or_default())
                .to_lowercase()
                == "true",
            warnings,
            log_level,
            json_logs,
            shutdown_overall_timeout_ms,
            temp_dir: node_temp_dir(env),
            extra_ca_certs: env.get_non_empty("NODE_EXTRA_CA_CERTS").map(PathBuf::from),
            ingestion_key,
            kubernetes_agent_chart_version,
            otlp_endpoint: telemetry.otlp_endpoint,
            otlp_headers: telemetry.otlp_headers,
            otlp_traces_headers: telemetry.otlp_traces_headers,
            otlp_metrics_headers: telemetry.otlp_metrics_headers,
            otlp_logs_headers: telemetry.otlp_logs_headers,
            otlp_without_headers: telemetry.otlp_without_headers,
            otlp_export_traces: telemetry.otlp_export_traces,
            otlp_export_metrics: telemetry.otlp_export_metrics,
            otlp_export_logs: telemetry.otlp_export_logs,
            otlp_metric_export_interval_ms: telemetry.otlp_metric_export_interval_ms,
            otlp_metric_export_timeout_ms: telemetry.otlp_metric_export_timeout_ms,
            otlp_metrics_delta: telemetry.otlp_metrics_delta,
            otlp_traces_sample_ratio: telemetry.otlp_traces_sample_ratio,
            otlp_traces_sampler: telemetry.otlp_traces_sampler,
            prometheus_port: telemetry.prometheus_port,
            prometheus_host: telemetry.prometheus_host,
            telemetry_resource: telemetry.telemetry_resource,
            profiling: telemetry.profiling,
            disable_telemetry: telemetry.disable_telemetry,
            otlp_service_name: telemetry.otlp_service_name,
            github_api_url: default_github_api_url(),
            allows_local_repositories: false,
        })
    }

    /// Whether OTLP self-telemetry export is active for at least one signal on this Runner.
    pub fn otlp_telemetry_enabled(&self) -> bool {
        !self.disable_telemetry
            && self
                .otlp_endpoint
                .as_deref()
                .is_some_and(|ep| !ep.is_empty())
            && (self.otlp_export_traces || self.otlp_export_metrics || self.otlp_export_logs)
    }

    /// The certificates the Runner's own HTTPS clients trust: Node's
    /// Runner's, which ran with `--use-openssl-ca` (OpenSSL's store, and
    /// `NODE_EXTRA_CA_CERTS`'s), with the warning Node prints when that file
    /// cannot be read through.
    pub fn trust_roots(&self) -> (TrustRoots, Option<String>) {
        TrustRoots::openssl_store(self.extra_ca_certs.as_deref())
    }

    /// The most detailed log line the Runner writes, as `LOG_LEVEL` says.
    pub fn log_level_filter(&self) -> LevelFilter {
        match self.log_level.as_str() {
            "DEBUG" => LevelFilter::DEBUG,
            "WARN" => LevelFilter::WARN,
            "ERROR" => LevelFilter::ERROR,
            "OFF" => LevelFilter::OFF,
            _ => LevelFilter::INFO,
        }
    }

    /// Validates startup settings and resolves how this Runner establishes its
    /// identity (either static `ONEUPTIME_RUNNER_ID` + `ONEUPTIME_RUNNER_KEY`, or
    /// deprecated kubernetes-agent registration with `ONEUPTIME_INGESTION_KEY` +
    /// `ONEUPTIME_KUBERNETES_CLUSTER_NAME`).
    pub fn validate_registration(&self) -> Result<RunnerRegistrationMode, RunnerRuntimeError> {
        let refuse = |reason: &str| RunnerRuntimeError::Config(reason.to_string());
        if self.oneuptime_url.is_empty() {
            return Err(refuse("ONEUPTIME_URL is not set"));
        }
        if self.shared_runner_switch {
            return Err(refuse(SHARED_RUNNER_REMOVED_MESSAGE));
        }
        if self.runner_id.is_none() && self.is_kubernetes_agent_mode {
            if let (Some(cluster_name), Some(ingestion_key)) = (
                self.cluster_identifier
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
                self.ingestion_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
            ) {
                return Ok(RunnerRegistrationMode::KubernetesAgent {
                    cluster_name: cluster_name.to_string(),
                    ingestion_key: ingestion_key.to_string(),
                });
            }
            return Err(refuse(RUNNER_ID_NOT_SET_MESSAGE));
        }
        let id_str = self
            .runner_id
            .as_deref()
            .ok_or_else(|| refuse(RUNNER_ID_NOT_SET_MESSAGE))?;
        let id = Uuid::parse_str(id_str).map_err(|_| {
            RunnerRuntimeError::Config(format!(
                "ONEUPTIME_RUNNER_ID `{id_str}` is not a valid UUID"
            ))
        })?;
        let key = self
            .runner_key
            .clone()
            .filter(|k| !k.is_empty())
            .ok_or_else(|| refuse(RUNNER_KEY_NOT_SET_MESSAGE))?;
        Ok(RunnerRegistrationMode::Static {
            runner_id: id,
            runner_key: key,
        })
    }

    /// What the Runner needs to start, checked in the order Node's
    /// Runner/Config.ts checks it, and refused in its words: OneUptime's
    /// address, no shared Runner switch, then its id and key — or legacy
    /// kubernetes-agent registration credentials (returns `Uuid::nil()` and an
    /// empty key until `/runner-ingest/register-kubernetes-agent` issues them).
    pub fn validate_for_run(&self) -> Result<(Uuid, String), RunnerRuntimeError> {
        match self.validate_registration()? {
            RunnerRegistrationMode::Static {
                runner_id,
                runner_key,
            } => Ok((runner_id, runner_key)),
            RunnerRegistrationMode::KubernetesAgent { .. } => Ok((Uuid::nil(), String::new())),
        }
    }

    /// Builds the `RunnerSandboxConfig` enforcing Global Runner isolation requirements.
    pub fn sandbox_config(&self) -> RunnerSandboxConfig {
        let mut cfg = self.sandbox.clone();
        cfg.mode = self.sandbox_mode;
        cfg.require_isolated_sandbox = self.is_global_runner;
        cfg
    }

    /// Where the commands of code fixes run, with what asking for it showed. The server says
    /// whether this is a global Runner, whose commands have to be kept apart.
    pub fn sandbox_driver(&self, is_global_runner: bool) -> RunnerSandboxDriver {
        let mut config = self.sandbox_config();
        config.require_isolated_sandbox = is_global_runner;
        RunnerSandboxDriver::new(config).with_verification(self.sandbox_verification.clone())
    }

    /// Whether this Runner says, on every heartbeat, that it takes AI code
    /// fixes when they are granted (Node's `RunnerCapabilities.takesCodeFixes`):
    /// every Runner except an in-cluster Kubernetes-agent Runner or one whose
    /// `ONEUPTIME_RUNNER_ENABLE_CODE_FIXES` override turned code fixes off.
    pub fn takes_code_fixes(&self) -> bool {
        !self.is_kubernetes_agent_mode && self.local_overrides.enable_code_fixes != Some(false)
    }
}

/// Computes effective Runner capabilities by intersecting authoritative server grants
/// with local host overrides. Local overrides can ONLY **narrow**, never widen!
pub fn resolve_effective_capabilities(
    server_granted: Option<RunnerCapabilitySet>,
    local: RunnerLocalCapabilityOverrides,
    is_global_runner: bool,
    is_kubernetes_agent: bool,
) -> RunnerCapabilitySet {
    let granted = server_granted.unwrap_or(RunnerCapabilitySet {
        can_run_runbooks: true,
        can_run_code_fix_tasks: local.enable_code_fixes == Some(true),
        // AI commands stay default-deny if an older server reports no capabilities.
        can_run_ai_commands: false,
    });

    let can_run_runbooks = granted.can_run_runbooks && local.enable_runbooks != Some(false);
    let can_run_code_fix_tasks = !is_kubernetes_agent
        && granted.can_run_code_fix_tasks
        && local.enable_code_fixes != Some(false);
    let can_run_ai_commands =
        !is_global_runner && granted.can_run_ai_commands && local.enable_ai_commands != Some(false);

    RunnerCapabilitySet {
        can_run_runbooks,
        can_run_code_fix_tasks,
        can_run_ai_commands,
    }
}

/// What OneUptime last told the Runner about itself, which both its loop and
/// its executor read (Node's `RunnerCapabilities` and `GlobalRunnerMode`):
/// the capabilities it granted, and whether it is a global Runner. An answer
/// that says neither leaves what was said before.
#[derive(Debug)]
pub struct RunnerStanding {
    overrides: RunnerLocalCapabilityOverrides,
    is_kubernetes_agent: bool,
    /// `ONEUPTIME_RUNNER_IS_GLOBAL`: a Rust-only switch, which can only make
    /// the Runner do less; OneUptime's word decides otherwise.
    configured_global: bool,
    granted: RwLock<Option<RunnerCapabilitySet>>,
    said_global: RwLock<Option<bool>>,
    /// Whether OneUptime takes the Runner's ID and key as an AI agent's, as a container from
    /// before Runners has them. It does code fixes alone then, until a heartbeat is accepted.
    is_ai_agent: AtomicBool,
}

impl RunnerStanding {
    /// What a Runner started with `config` knows before OneUptime answers.
    pub fn new(config: &RunnerConfig) -> Self {
        Self {
            overrides: config.local_overrides,
            is_kubernetes_agent: config.is_kubernetes_agent_mode,
            configured_global: config.is_global_runner,
            granted: RwLock::new(None),
            said_global: RwLock::new(None),
            is_ai_agent: AtomicBool::new(false),
        }
    }

    /// Takes in a heartbeat's answer, as Node's Heartbeat job does
    /// (`GlobalRunnerMode.setFromServer`, `RunnerCapabilities.setGrantedByServer`).
    pub fn note_heartbeat(&self, reply: &RunnerHeartbeatReply) {
        self.note_ai_agent(false);
        if let Some(is_global) = reply.is_global_runner {
            *self.said_global.write() = Some(is_global);
        }
        if let Some(granted) = reply.capabilities {
            *self.granted.write() = Some(granted);
        }
    }

    /// Takes in whether OneUptime takes the Runner's ID and key as an AI agent's. Returns
    /// whether that is news.
    fn note_ai_agent(&self, is_ai_agent: bool) -> bool {
        self.is_ai_agent.swap(is_ai_agent, Ordering::Relaxed) != is_ai_agent
    }

    /// Whether the Runner does the code fixes of an AI agent, and nothing else.
    fn is_ai_agent(&self) -> bool {
        self.is_ai_agent.load(Ordering::Relaxed)
    }

    /// Whether this is a global Runner: OneUptime says so, or this host does.
    pub fn is_global_runner(&self) -> bool {
        self.configured_global || self.is_said_to_be_global()
    }

    /// Whether OneUptime says that this is a global Runner.
    fn is_said_to_be_global(&self) -> bool {
        *self.said_global.read() == Some(true)
    }

    /// What the Runner may do now (Node's `RunnerCapabilities.resolve`).
    pub fn capabilities(&self) -> RunnerCapabilitySet {
        let granted = if self.is_ai_agent() {
            Some(RunnerCapabilitySet {
                can_run_runbooks: false,
                can_run_code_fix_tasks: true,
                can_run_ai_commands: false,
            })
        } else {
            *self.granted.read()
        };
        resolve_effective_capabilities(
            granted,
            self.overrides,
            self.is_global_runner(),
            self.is_kubernetes_agent,
        )
    }
}

/// A local capability override, read as Node's `parseCapabilityOverride`
/// (Runner/Config.ts): unset or empty says nothing; "false", "0", "no" and
/// "off" (any case, surrounding whitespace ignored) turn the capability off;
/// any other value leaves it on.
fn parse_capability_override(env: &EnvSource, key: &str) -> Option<bool> {
    let raw = env.get(key).filter(|value| !value.is_empty())?;
    let spelling = raw.trim().to_ascii_lowercase();
    Some(!["false", "0", "no", "off"].contains(&spelling.as_str()))
}

/// A kubectl security switch, read as Node's `parseKubectlSwitch`
/// (Runner/Config.ts): set, it fails closed, and only "true" (any case,
/// surrounding whitespace ignored) allows; unset or blank, an ordinary
/// Runner allows (the credential's RBAC bounds what kubectl can do) and a
/// kubernetes-agent Runner, whose chart always sets it, refuses.
fn parse_kubectl_switch(env: &EnvSource, key: &str, is_kubernetes_agent_mode: bool) -> bool {
    match env.get(key).map(js_trim).filter(|value| !value.is_empty()) {
        Some(value) => value.to_lowercase() == "true",
        None => !is_kubernetes_agent_mode,
    }
}

/// A switch that is off by default, by the rule of every OneUptime setting:
/// true or false, in any case. Another value keeps it off, and `warnings`
/// says so.
fn read_switch(env: &EnvSource, key: &str, warnings: &mut Vec<String>) -> bool {
    let mut refused = Vec::new();
    let is_on = env.parse_switch(key, false, false, &mut refused);
    warnings.extend(refused.into_iter().map(|warning| warning.message));
    is_on
}

/// A whole-number setting, read as Node's `NumberUtil.parseNumberWithDefault`
/// (Common/Utils/Number.ts): the leading whole number JavaScript's
/// `parseInt` finds after any leading whitespace (`2500ms` is 2500), or
/// `default` when there is none or it is below `min`. Every `min` here is at
/// least 1, so a negative number is always below it; one too large for a
/// `u64` is read as `u64::MAX`.
fn parse_number_with_default(env: &EnvSource, key: &str, default: u64, min: u64) -> u64 {
    let text = env.get(key).unwrap_or_default().trim_start();
    let (negative, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let digits = unsigned
        .find(|c: char| !c.is_ascii_digit())
        .map_or(unsigned, |end| &unsigned[..end]);
    if digits.is_empty() || negative {
        return default;
    }
    let value = digits.parse::<u64>().unwrap_or(u64::MAX);
    if value < min {
        default
    } else {
        value
    }
}

fn default_log_level() -> String {
    "INFO".to_string()
}

fn default_shutdown_overall_timeout_ms() -> u64 {
    DEFAULT_SHUTDOWN_OVERALL_TIMEOUT_MS
}

/// `GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS`, read as Node's GracefulShutdown
/// reads it (`parseClampedShutdownTimeoutMs`): unset or blank, 45 seconds;
/// else whole milliseconds, digits alone, kept from 5 to 300 seconds;
/// anything else the default, and Node's warning says so.
/// Settings Node's Runner read that this Runner does not, and what to tell an operator who
/// set one.
const SETTINGS_THIS_RUNNER_IGNORES: &[(&str, &str)] = &[
    (
        "ONEUPTIME_RUNNER_NAME",
        "ONEUPTIME_RUNNER_NAME is set, but this Runner does not read it.",
    ),
    (
        "ONEUPTIME_RUNNER_DESCRIPTION",
        "ONEUPTIME_RUNNER_DESCRIPTION is set, but this Runner does not read it.",
    ),
    (
        "CODE_AGENT_TYPE",
        "CODE_AGENT_TYPE is set, but this Runner has one code agent, the in-house one, and ignores it.",
    ),
];

fn read_shutdown_overall_timeout_ms(env: &EnvSource, warnings: &mut Vec<String>) -> u64 {
    let name = "GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS";
    let default = default_shutdown_overall_timeout_ms();
    let Some(raw) = env.get(name).filter(|raw| !js_trim(raw).is_empty()) else {
        return default;
    };
    let digits = js_trim(raw);
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        warnings.push(format!(
            "GracefulShutdown: invalid {name}=\"{raw}\" (expected integer milliseconds). Using default {default}ms."
        ));
        return default;
    }
    // Past JavaScript's safe integers, Node's Number of it is not this
    // number.
    match digits
        .parse::<u64>()
        .ok()
        .filter(|ms| *ms <= 9_007_199_254_740_991)
    {
        Some(ms) => ms.clamp(5_000, 300_000),
        None => {
            warnings.push(format!(
                "GracefulShutdown: invalid {name}=\"{raw}\". Using default {default}ms."
            ));
            default
        }
    }
}

/// `LOG_LEVEL`, read as Node's `readLogLevel` (Common/Server/EnvironmentConfig.ts):
/// unset or blank, INFO; else one of DEBUG, INFO, WARN (or WARNING), ERROR
/// and OFF in any case and with any space around it; anything else is INFO,
/// and Node's warning says so.
fn read_log_level(env: &EnvSource, warnings: &mut Vec<String>) -> String {
    let Some(raw) = env.get("LOG_LEVEL").filter(|raw| !js_trim(raw).is_empty()) else {
        return default_log_level();
    };
    let level = js_trim(raw).to_uppercase();
    match level.as_str() {
        "DEBUG" | "INFO" | "WARN" | "ERROR" | "OFF" => level,
        "WARNING" => "WARN".to_string(),
        _ => {
            warnings.push(format!(
                "Invalid environment variable LOG_LEVEL=\"{raw}\" (expected one of DEBUG, INFO, WARN, ERROR, OFF, in any case). Logging at INFO instead."
            ));
            default_log_level()
        }
    }
}

/// Whether `LOG_FORMAT` asks for JSON, read as Node's `readLogFormat`:
/// unset or blank, text; else `text` or `json` in any case and with any space
/// around it; anything else is text, and Node's warning says so.
fn read_log_format_is_json(env: &EnvSource, warnings: &mut Vec<String>) -> bool {
    let Some(raw) = env.get("LOG_FORMAT").filter(|raw| !js_trim(raw).is_empty()) else {
        return false;
    };
    match js_trim(raw).to_lowercase().as_str() {
        "json" => true,
        "text" => false,
        _ => {
            warnings.push(format!(
                "Invalid environment variable LOG_FORMAT=\"{raw}\" (expected one of text, json, in any case). Logging as text instead."
            ));
            false
        }
    }
}

/// `PORT`, read as Node's `parseNumberEnvVar("PORT", 3875, { min: 1, max:
/// 65535, isInteger: true })` (Common/Server/Utils/EnvParse.ts): unset or
/// blank, the default; else JavaScript's `Number` of it, which must be a
/// whole number from 1 to 65535, or the default is kept and Node's warning
/// says why.
fn read_port(env: &EnvSource, warnings: &mut Vec<String>) -> u16 {
    let Some(raw) = env.get("PORT").filter(|raw| !js_trim(raw).is_empty()) else {
        return DEFAULT_RUNNER_METRICS_PORT;
    };
    let number = js_number(js_trim(raw));
    // NaN and the infinities have no whole part either.
    let reason = if number.fract() != 0.0 || number.abs() > 9_007_199_254_740_991.0 {
        "expected a whole number"
    } else if number < 1.0 {
        "must be at least 1"
    } else {
        match u16::try_from(number as u64) {
            Ok(port) => return port,
            Err(_) => "must be at most 65535",
        }
    };
    warnings.push(format!(
        "Invalid environment variable PORT=\"{raw}\" ({reason}). Falling back to default {DEFAULT_RUNNER_METRICS_PORT}."
    ));
    DEFAULT_RUNNER_METRICS_PORT
}

/// JavaScript's `Number` of a trimmed text that is not empty: a decimal,
/// signed or not, with a fraction or an exponent; `Infinity`; or a 0x, 0o
/// or 0b literal. Anything else is NaN.
fn js_number(text: &str) -> f64 {
    let radix = match text.get(..2) {
        Some("0x" | "0X") => 16,
        Some("0o" | "0O") => 8,
        Some("0b" | "0B") => 2,
        _ => {
            // Of the words Rust's float parser reads (`inf`, `nan`, ...),
            // JavaScript reads only `Infinity`.
            let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
            if unsigned.starts_with(|c: char| c.is_ascii_alphabetic()) && unsigned != "Infinity" {
                return f64::NAN;
            }
            return text.parse::<f64>().unwrap_or(f64::NAN);
        }
    };
    let digits = &text[2..];
    digits
        .chars()
        .try_fold(0.0, |n, c| {
            Some(n * f64::from(radix) + f64::from(c.to_digit(radix)?))
        })
        .filter(|_| !digits.is_empty())
        .unwrap_or(f64::NAN)
}

struct ParsedRunnerTelemetry {
    otlp_endpoint: Option<String>,
    otlp_headers: Vec<(String, String)>,
    otlp_traces_headers: BTreeMap<String, String>,
    otlp_metrics_headers: BTreeMap<String, String>,
    otlp_logs_headers: BTreeMap<String, String>,
    otlp_without_headers: bool,
    otlp_export_traces: bool,
    otlp_export_metrics: bool,
    otlp_export_logs: bool,
    otlp_metric_export_interval_ms: u64,
    otlp_metric_export_timeout_ms: u64,
    otlp_metrics_delta: bool,
    otlp_traces_sample_ratio: f64,
    otlp_traces_sampler: Option<TracesSampler>,
    prometheus_port: Option<u16>,
    prometheus_host: String,
    telemetry_resource: Vec<OtlpResourceAttribute>,
    profiling: ProfilingConfig,
    disable_telemetry: bool,
    otlp_service_name: String,
}

fn parse_runner_telemetry_from_env(
    env: &EnvSource,
    runner_version: &str,
    warnings: &mut Vec<String>,
) -> ParsedRunnerTelemetry {
    let disable_telemetry = read_switch(env, "DISABLE_TELEMETRY", warnings);
    let enable_profiling = read_switch(env, "ENABLE_PROFILING", warnings);
    let otlp_endpoint = env
        .get_non_empty(OTLP_ENDPOINT_SETTING)
        .or_else(|| env.get_non_empty("OTEL_EXPORTER_OTLP_ENDPOINT"))
        .map(|ep| ep.trim().trim_end_matches('/').to_string())
        .filter(|ep| !ep.is_empty());
    let headers_read = read_otlp_headers(env.get(OTLP_HEADERS_SETTING));
    let standard_common = env.get("OTEL_EXPORTER_OTLP_HEADERS");
    let otlp_traces_headers = resolve_otlp_signal_headers(
        &headers_read,
        standard_common,
        env.get(OtlpSignal::Traces.standard_headers_setting()),
    );
    let otlp_metrics_headers = resolve_otlp_signal_headers(
        &headers_read,
        standard_common,
        env.get(OtlpSignal::Metrics.standard_headers_setting()),
    );
    let otlp_logs_headers = resolve_otlp_signal_headers(
        &headers_read,
        standard_common,
        env.get(OtlpSignal::Logs.standard_headers_setting()),
    );
    let otlp_without_headers = headers_read.without_headers;
    if !disable_telemetry {
        if let Some(problem) = describe_unreadable_otlp_headers(&headers_read) {
            warnings.push(problem);
        }
        if otlp_endpoint.is_some() {
            let unexported: Vec<OtlpSignal> = OTLP_SIGNALS
                .into_iter()
                .filter(|signal| {
                    let resolved = match signal {
                        OtlpSignal::Traces => &otlp_traces_headers,
                        OtlpSignal::Metrics => &otlp_metrics_headers,
                        OtlpSignal::Logs => &otlp_logs_headers,
                    };
                    !exports_otlp_signal(&headers_read, resolved)
                })
                .collect();
            if let Some(problem) = describe_signals_exported_without_a_header(&unexported) {
                warnings.push(problem);
            }
        }
    }
    let otlp_export_traces = !disable_telemetry
        && otlp_endpoint.is_some()
        && exports_otlp_signal(&headers_read, &otlp_traces_headers);
    let otlp_export_metrics = !disable_telemetry
        && otlp_endpoint.is_some()
        && exports_otlp_signal(&headers_read, &otlp_metrics_headers);
    let otlp_export_logs = !disable_telemetry
        && otlp_endpoint.is_some()
        && exports_otlp_signal(&headers_read, &otlp_logs_headers);
    let otlp_headers: Vec<(String, String)> = headers_read
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let otlp_metric_export_interval = read_bounded_ms(
        env.get("OTEL_METRIC_EXPORT_INTERVAL"),
        DEFAULT_OTLP_METRICS_INTERVAL_MS,
        1_000,
        600_000,
    );
    let otlp_metric_export_timeout = read_bounded_ms(
        env.get("OTEL_METRIC_EXPORT_TIMEOUT"),
        DEFAULT_OTLP_METRICS_TIMEOUT_MS,
        1_000,
        300_000,
    )
    .min(otlp_metric_export_interval);
    let otlp_metric_export_interval_ms = u64::try_from(otlp_metric_export_interval.as_millis())
        .unwrap_or(DEFAULT_OTLP_METRICS_INTERVAL_MS);
    let otlp_metric_export_timeout_ms = u64::try_from(otlp_metric_export_timeout.as_millis())
        .unwrap_or(DEFAULT_OTLP_METRICS_TIMEOUT_MS);
    let otlp_metrics_delta = env
        .get_non_empty("OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE")
        .is_some_and(|pref| pref.trim().eq_ignore_ascii_case("delta"));
    let otlp_traces_sample_ratio =
        parse_trace_sample_ratio(env, "OPENTELEMETRY_TRACES_SAMPLE_RATIO", warnings);
    let mut not_understood = Vec::new();
    let otlp_traces_sampler = TracesSampler::from_env(env, &mut not_understood);
    warnings.extend(not_understood.into_iter().map(|warning| warning.message));
    let prometheus_port = match read_prometheus_port(env.get(PROMETHEUS_PORT_SETTING)) {
        Ok(Some(_port)) if disable_telemetry => {
            warnings.push(NOT_SERVED_WITH_TELEMETRY_OFF.to_string());
            None
        }
        Ok(port) => port,
        Err(problem) => {
            warnings.push(problem);
            None
        }
    };
    let prometheus_host = env
        .get_non_empty("OTEL_EXPORTER_PROMETHEUS_HOST")
        .unwrap_or_else(default_prometheus_host);
    let otlp_service_name = env
        .get_non_empty("OTEL_SERVICE_NAME")
        .or_else(|| env.get_non_empty("SERVICE_NAME"))
        .unwrap_or_else(default_otlp_service_name);
    let hostname = env
        .get_non_empty("HOSTNAME")
        .unwrap_or_else(|| "localhost".to_string());
    let deployment_env = env
        .get_non_empty("NODE_ENV")
        .or_else(|| env.get_non_empty("ENVIRONMENT"));
    let telemetry_resource = service_resource_attributes(
        &otlp_service_name,
        runner_version,
        deployment_env.as_deref(),
        &hostname,
        &|key| env.get(key).map(ToString::to_string),
        &read_k8s_service_account_namespace,
    );
    let profiling = ProfilingConfig::build(
        enable_profiling,
        otlp_endpoint.as_deref(),
        &headers_read.headers,
        &read_standard_otlp_headers(standard_common),
    );
    if profiling.enabled && profiling.server_address.is_none() {
        warnings.push(PROFILING_MISSING_ENDPOINT_WARNING.to_string());
    }

    ParsedRunnerTelemetry {
        otlp_endpoint,
        otlp_headers,
        otlp_traces_headers,
        otlp_metrics_headers,
        otlp_logs_headers,
        otlp_without_headers,
        otlp_export_traces,
        otlp_export_metrics,
        otlp_export_logs,
        otlp_metric_export_interval_ms,
        otlp_metric_export_timeout_ms,
        otlp_metrics_delta,
        otlp_traces_sample_ratio,
        otlp_traces_sampler,
        prometheus_port,
        prometheus_host,
        telemetry_resource,
        profiling,
        disable_telemetry,
        otlp_service_name,
    }
}

fn parse_kubectl_posture_from_env(
    env: &EnvSource,
    is_kubernetes_agent_mode: bool,
) -> KubectlPosture {
    // Node's switches (Runner/Config.ts, the names from
    // KubernetesClusterAiAccess.ts).
    let allow_writes = parse_kubectl_switch(
        env,
        "ONEUPTIME_KUBECTL_ALLOW_WRITES",
        is_kubernetes_agent_mode,
    );
    let allow_node_operations = parse_kubectl_switch(
        env,
        "ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS",
        is_kubernetes_agent_mode,
    );
    let mut write_namespaces: Vec<String> = Vec::new();
    for part in env
        .get("ONEUPTIME_KUBECTL_WRITE_NAMESPACES")
        .unwrap_or_default()
        .split(',')
    {
        let namespace = js_trim(part).to_lowercase();
        if !namespace.is_empty() && !write_namespaces.contains(&namespace) {
            write_namespaces.push(namespace);
        }
    }
    let runner_pod_namespace = env
        .get("ONEUPTIME_RUNNER_POD_NAMESPACE")
        .map(|namespace| js_trim(namespace).to_lowercase())
        .filter(|namespace| !namespace.is_empty());

    KubectlPosture {
        allow_writes,
        allow_node_operations,
        write_namespaces,
        runner_pod_namespace,
        allow_writes_setting: env
            .get("ONEUPTIME_KUBECTL_ALLOW_WRITES")
            .map(str::to_string),
        allow_node_operations_setting: env
            .get("ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS")
            .map(str::to_string),
        kubernetes_agent_mode: is_kubernetes_agent_mode,
    }
}
