//! Production Runner runtime library used by `bins/oneuptime-runner`:
//! configuration, narrow-only capability intersection, ingest HTTP client
//! (pre-spawn heartbeat, 10s lease renewal, 6-attempt result submission backoff),
//! step executors (`Bash`, `JavaScript`, `Kubectl`/`Kubernetes`, `SSH`, `McpProxy`),
//! `/metrics` KEDA endpoint, and concurrent work loops (`ou-runbook::runner_runtime`).

use crate::code_agent::{
    is_same_server_redirect, without_runner_own_environment, CodeAgentRunOutcome,
    CodeFixBackendClient, CodeFixTaskType, InHouseCodeAgent, RecordPullRequestRequest,
    RunnerSandboxConfig, RunnerSandboxDriver, SandboxRuntimeMode, TaskHandlerRegistry,
    TaskHandlerSpec, RUNNER_SANDBOX_HOST_INFO_KEY,
};
use crate::code_fix_log::{CodeFixTaskLog, CodeFixTaskLogger};
use crate::code_fix_task::{execute_code_fix_task, CodeFixTaskFinish, CodeFixTaskRun};
use crate::code_task_outcome::CodeTaskOutcomeReport;
use crate::git_host_guard::GitHostGuard;
use crate::governance::{
    build_runbook_input_env, evaluate_kubectl_argv, redact_runner_own_credentials,
    redact_secret_values, CommandPolicy, KubectlPosture, RunbookStepType, RunnerJobOrigin,
    RunnerJobResult, SecretRedactor,
};
use crate::kubectl_policy::js_trim;
use crate::kubectl_step::{
    build_in_cluster_kubeconfig, build_kubeconfig, describe_api_server,
    format_in_cluster_server_url, format_request_timeout, has_long_flag, in_cluster_api_server,
    kubectl_environment, kubectl_request_timeout_ms, normalize_cluster_identifier,
    payload_cluster_identifier, SERVICE_ACCOUNT_DIR,
};
use crate::server_api::RunnerCapabilitySet;
use crate::ssh_step::{
    read_pinned_ssh_host_keys, unchecked_host_key_note, SshSignIn, SshTransport, SystemSshTransport,
};
use crate::step_dirs::{
    default_temp_dir, node_temp_dir, reclaim_step_dirs, remove_step_dirs, step_dir, PrivateDir,
    KUBECONFIG_DIRS,
};
use async_trait::async_trait;
use axum::{extract::State, http::StatusCode, response::IntoResponse, routing::get, Json, Router};
use chrono::{DateTime, Utc};
use ou_config::EnvSource;
use ou_http_kit::{
    node_tls_config_with, parse_retry_after, AllowlistEntry, CertificateCheck, SsrfPolicy,
    TrustRoots,
};
use ou_runtime::log_level::{apply_raised_log_level, LogLevelSwitch, RaiseApplied, RaisedLogLevel};
use ou_runtime::own_telemetry::{
    describe_serve_failure, describe_signals_exported_without_a_header,
    describe_unreadable_otlp_headers, exports_otlp_signal, otlp_logs_request, otlp_spans_request,
    read_bounded_ms, read_k8s_service_account_namespace, read_otlp_headers, read_prometheus_port,
    read_standard_otlp_headers, resolve_otlp_signal_headers, service_resource_attributes,
    DeltaTemporality, OtlpLogRecord, OtlpResourceAttribute, OtlpSignal, OwnTelemetryCollector,
    ProfilingConfig, NOT_SERVED_WITH_TELEMETRY_OFF, OTLP_ENDPOINT_SETTING, OTLP_HEADERS_SETTING,
    OTLP_SIGNALS, OWN_TELEMETRY_INTERNAL_TARGET, PROFILING_MISSING_ENDPOINT_WARNING,
    PROMETHEUS_PORT_SETTING,
};
use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use parking_lot::{Mutex, RwLock};
use rand::Rng as _;
use reqwest::header::{
    HeaderMap as ReqwestHeaderMap, HeaderName as ReqwestHeaderName,
    HeaderValue as ReqwestHeaderValue, CONTENT_TYPE as REQWEST_CONTENT_TYPE,
    RETRY_AFTER as REQWEST_RETRY_AFTER,
};
use reqwest::redirect::Policy as RedirectPolicy;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::future::Future;
use std::net::SocketAddr;
use std::os::unix::fs::DirBuilderExt as _;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio::sync::{watch, Semaphore};
use tracing::level_filters::LevelFilter;
use tracing::Instrument as _;
use url::Url;
use uuid::Uuid;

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
/// Retry attempts for final code-fix status reports (Node's `FINAL_STATUS_REPORT_RETRIES`).
pub const CODE_FIX_FINAL_STATUS_RETRIES: usize = 3;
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
            Self::Config(reason) | Self::Ingest(reason) | Self::Bind(reason) => reason,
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
    /// written in a private directory of its own (Node's `os.tmpdir()`:
    /// `TMPDIR`, else `TMP`, else `TEMP`, else /tmp).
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
    /// Optional dedicated Prometheus scrape port (`OPENTELEMETRY_PROMETHEUS_PORT`).
    #[serde(default)]
    pub prometheus_port: Option<u16>,
    /// Host address bound by the dedicated Prometheus scrape server
    /// (`OTEL_EXPORTER_PROMETHEUS_HOST`, default `"0.0.0.0"`).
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
    "0.0.0.0".to_string()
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

        let is_global_runner =
            parse_opt_bool_env(env, "ONEUPTIME_RUNNER_IS_GLOBAL").unwrap_or(false);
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
        let is_kubernetes_agent_mode = parse_opt_bool_env(env, "ONEUPTIME_KUBERNETES_AGENT_MODE")
            == Some(true)
            || uses_legacy_k8s_registration;
        if uses_legacy_k8s_registration {
            warnings.push(KUBERNETES_AGENT_REGISTRATION_DEPRECATED_WARNING.to_string());
        }

        let disable_telemetry = parse_opt_bool_env(env, "DISABLE_TELEMETRY").unwrap_or(false);
        let enable_profiling = parse_opt_bool_env(env, "ENABLE_PROFILING").unwrap_or(false);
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
            parse_trace_sample_ratio(env, "OPENTELEMETRY_TRACES_SAMPLE_RATIO", &mut warnings);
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
        let runner_version = env
            .get("APP_VERSION")
            .filter(|version| !version.is_empty())
            .map_or_else(default_runner_version, str::to_string);
        let hostname = env
            .get_non_empty("HOSTNAME")
            .unwrap_or_else(|| "localhost".to_string());
        let deployment_env = env
            .get_non_empty("NODE_ENV")
            .or_else(|| env.get_non_empty("ENVIRONMENT"));
        let telemetry_resource = service_resource_attributes(
            &otlp_service_name,
            &runner_version,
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
            kubectl_posture: KubectlPosture {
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
            },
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
            prometheus_port,
            prometheus_host,
            telemetry_resource,
            profiling,
            disable_telemetry,
            otlp_service_name,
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
        }
    }

    /// Takes in a heartbeat's answer, as Node's Heartbeat job does
    /// (`GlobalRunnerMode.setFromServer`, `RunnerCapabilities.setGrantedByServer`).
    pub fn note_heartbeat(&self, reply: &RunnerHeartbeatReply) {
        if let Some(is_global) = reply.is_global_runner {
            *self.said_global.write() = Some(is_global);
        }
        if let Some(granted) = reply.capabilities {
            *self.granted.write() = Some(granted);
        }
    }

    /// Whether this is a global Runner: OneUptime says so, or this host does.
    pub fn is_global_runner(&self) -> bool {
        self.configured_global || *self.said_global.read() == Some(true)
    }

    /// What the Runner may do now (Node's `RunnerCapabilities.resolve`).
    pub fn capabilities(&self) -> RunnerCapabilitySet {
        resolve_effective_capabilities(
            *self.granted.read(),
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

/// A Rust-only switch (`ONEUPTIME_RUNNER_IS_GLOBAL`,
/// `ONEUPTIME_KUBERNETES_AGENT_MODE`): "true", "1" or "yes" turn it on.
fn parse_opt_bool_env(env: &EnvSource, key: &str) -> Option<bool> {
    let raw = env.get_non_empty(key)?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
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

// ============================================================================
// Runner Wire Types & HTTP Ingest Client
// ============================================================================

/// A job payload received from `POST /runner-ingest/claim-next-job`.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimedRunnerJob {
    /// Unique job ID.
    pub job_id: Uuid,
    /// Optional parent runbook execution ID.
    pub runbook_execution_id: Option<Uuid>,
    /// Job origin (`Runbook`, `AiRemediation`, `AiInvestigation`).
    #[serde(default = "default_origin_runbook")]
    pub origin: RunnerJobOrigin,
    /// Step ID.
    pub step_id: String,
    /// Step type.
    pub step_type: RunbookStepType,
    /// Script body.
    #[serde(default)]
    pub script: String,
    /// Structured step payload.
    #[serde(default)]
    pub payload: Value,
    /// Optional server-injected credential (e.g. ExternalMcpServer).
    #[serde(default)]
    pub credential: Option<Value>,
    /// Runbook inputs handed strictly as data (`ONEUPTIME_INPUT_*` / `args.inputs`).
    #[serde(default)]
    pub inputs: Value,
    /// Trigger label handed as `ONEUPTIME_TRIGGER` / `args.trigger`.
    #[serde(default)]
    pub trigger: Option<String>,
    /// Step execution timeout in milliseconds.
    #[serde(default = "default_job_timeout_ms")]
    pub timeout_in_ms: u64,
    /// Initial lease expiry timestamp.
    #[serde(default)]
    pub lease_expires_at: Option<DateTime<Utc>>,
    /// Secret values resolved by server for Runner-side redaction.
    #[serde(default)]
    pub secret_values: Vec<String>,
}

fn default_origin_runbook() -> RunnerJobOrigin {
    RunnerJobOrigin::Runbook
}

/// What the step runs and is handed (its script, payload, credential, inputs
/// and the secrets' values) can hold secrets: only what names the job is
/// printed.
impl fmt::Debug for ClaimedRunnerJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClaimedRunnerJob")
            .field("job_id", &self.job_id)
            .field("runbook_execution_id", &self.runbook_execution_id)
            .field("origin", &self.origin)
            .field("step_id", &self.step_id)
            .field("step_type", &self.step_type)
            .field("trigger", &self.trigger)
            .field("timeout_in_ms", &self.timeout_in_ms)
            .field("lease_expires_at", &self.lease_expires_at)
            .finish_non_exhaustive()
    }
}

fn default_job_timeout_ms() -> u64 {
    300_000
}

/// Answer returned from `POST /runner-ingest/heartbeat`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerHeartbeatReply {
    /// Server-granted capabilities; `None` when the answer gives none, and
    /// the Runner keeps the ones it has.
    #[serde(default)]
    pub capabilities: Option<RunnerCapabilitySet>,
    /// Whether the server classifies this Runner as a Global Runner; `None`
    /// when the answer does not say, and the Runner keeps what it was told.
    #[serde(default)]
    pub is_global_runner: Option<bool>,
    /// The log level a master admin raised for the global Runner, while it
    /// holds (`readRaisedLogLevelFromAnswer`): `None` logs at `LOG_LEVEL`.
    #[serde(default)]
    pub raised_log_level: Option<RaisedLogLevel>,
}

impl RunnerHeartbeatReply {
    /// Reads a heartbeat answer as Node's `AgentClient.heartbeat`: each
    /// capability on its own (runbooks unless `false`, the others only if
    /// `true`), an answer that is not JSON as an empty one.
    fn from_answer(answer: &Value) -> Self {
        let capabilities = answer
            .get("capabilities")
            .filter(|granted| granted.is_object())
            .map(|granted| RunnerCapabilitySet {
                can_run_runbooks: granted.get("canRunRunbooks") != Some(&Value::Bool(false)),
                can_run_code_fix_tasks: granted.get("canRunCodeFixTasks")
                    == Some(&Value::Bool(true)),
                can_run_ai_commands: granted.get("canRunAiCommands") == Some(&Value::Bool(true)),
            });
        Self {
            capabilities,
            is_global_runner: answer.get("isGlobalRunner").and_then(Value::as_bool),
            raised_log_level: RaisedLogLevel::from_answer(answer),
        }
    }
}

/// Outcome of `POST /runner-ingest/job/:jobId/heartbeat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobHeartbeatOutcome {
    /// Lease renewed cleanly.
    Renewed,
    /// Server requested immediate stop (`stop: true`, e.g., kill switch or cancelled execution).
    Stop(String),
    /// Server refused the heartbeat (any 4xx but 408/429: lease lapsed, job
    /// ended or reassigned): the job is no longer this Runner's.
    LeaseLost,
}

/// Computes the capped exponential backoff delay for result submission attempt `attempt` (0-indexed: 0..6).
/// Produces 500ms, 1000ms, 2000ms, 4000ms, 8000ms, 8000ms.
pub fn result_submit_backoff(attempt: usize, base_ms: u64, max_ms: u64) -> Duration {
    let shift = u32::try_from(attempt).unwrap_or(6).min(10);
    let ms = base_ms.saturating_mul(1u64 << shift).min(max_ms);
    Duration::from_millis(ms)
}

/// Returns `true` for retryable Runner ingest HTTP statuses (5xx, 408, 429).
pub fn is_retryable_ingest_status(status: StatusCode) -> bool {
    status.is_server_error()
        || status == StatusCode::REQUEST_TIMEOUT
        || status == StatusCode::TOO_MANY_REQUESTS
}

/// A request to OneUptime that got no usable answer.
fn ingest_error(err: reqwest::Error) -> RunnerRuntimeError {
    RunnerRuntimeError::Ingest(err.to_string())
}

/// Why one attempt at delivering a result failed, and how long the server
/// asked the Runner to wait before the next.
#[derive(Debug)]
struct DeliveryFailure {
    message: String,
    retry_after: Option<Duration>,
}

impl DeliveryFailure {
    fn unanswered(err: reqwest::Error) -> Self {
        Self {
            message: err.to_string(),
            retry_after: None,
        }
    }
}

/// The wait a retryable answer asks for, as Node's
/// `parseRetryAfterFromResponse`: `retryAfterSeconds` in its body, else its
/// `Retry-After` header (seconds or an HTTP date, at least one second and at
/// most an hour, as `RetryAfter.parseSeconds`; the obsolete RFC 850 and
/// asctime date forms are not read).
fn retry_after_from(body: &Value, header: Option<&str>) -> Option<Duration> {
    body.get("retryAfterSeconds")
        .and_then(Value::as_f64)
        .filter(|seconds| *seconds > 0.0)
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
        .or_else(|| {
            let wait = parse_retry_after(header?, Utc::now(), Duration::from_secs(3_600))?;
            Some(wait.max(Duration::from_secs(1)))
        })
}

/// Computes the next `PollRunbookWork` sleep delay, mirroring Node's
/// `PollRunbookWork.computeNextPollDelayMs`:
/// - On failures: honors server `Retry-After` (capped at `MAX_RETRY_AFTER_MS`) + up to
///   25%/5s positive jitter; otherwise retries first failure within base interval and
///   backs off exponentially up to `MAX_POLL_BACKOFF_MS` (60s) with ±25% jitter.
/// - On repeated empty polls (`>= 3`): ramps up linearly to `MAX_IDLE_POLL_INTERVAL_MS` (15s).
/// - Steady state: mild negative jitter (85%–100% of `base_interval_ms`).
pub fn compute_next_poll_delay_ms(
    base_interval_ms: u64,
    consecutive_failures: u32,
    consecutive_empty_polls: u32,
    retry_after: Option<Duration>,
    jitter_unit: f64,
) -> Duration {
    let rand = if jitter_unit.is_finite() {
        jitter_unit.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let base_ms = base_interval_ms.max(100) as f64;

    if consecutive_failures > 0 {
        let retry_after_ms = retry_after
            .map(|d| (d.as_secs_f64() * 1000.0).ceil())
            .filter(|ms| ms.is_finite() && *ms > 0.0)
            .map(|ms| ms.min(MAX_RETRY_AFTER_MS as f64))
            .unwrap_or(0.0);

        if retry_after_ms > 0.0 {
            let spread_ms = (rand * (retry_after_ms * 0.25).min(5_000.0)).round();
            let total_ms =
                (retry_after_ms + spread_ms).clamp(100.0, (MAX_RETRY_AFTER_MS + 5_000) as f64);
            return Duration::from_millis(total_ms as u64);
        }

        if consecutive_failures == 1 {
            let ms = (base_ms * (0.85 + rand * 0.15)).round().max(100.0);
            return Duration::from_millis(ms as u64);
        }

        let exp = 2.0_f64.powi(
            i32::try_from(consecutive_failures.saturating_sub(1))
                .unwrap_or(16)
                .min(16),
        );
        let exp_ms = (base_ms * exp).min(MAX_POLL_BACKOFF_MS as f64);
        let ms = (exp_ms * (0.75 + rand * 0.5)).round().max(100.0);
        return Duration::from_millis(ms as u64);
    }

    if consecutive_empty_polls >= IDLE_BACKOFF_THRESHOLD {
        let idle_step = f64::from(consecutive_empty_polls - IDLE_BACKOFF_THRESHOLD + 1);
        let idle_target_ms =
            (base_ms * (1.0 + idle_step * 0.5)).min(base_ms.max(MAX_IDLE_POLL_INTERVAL_MS as f64));
        let ms = (idle_target_ms * (0.85 + rand * 0.3)).round().max(100.0);
        return Duration::from_millis(ms as u64);
    }

    let ms = (base_ms * (0.85 + rand * 0.15)).round().max(100.0);
    Duration::from_millis(ms as u64)
}

fn encode_lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[usize::from(b >> 4)] as char);
        out.push(HEX[usize::from(b & 0x0f)] as char);
    }
    out
}

/// Optional OTLP HTTP/JSON self-telemetry exporter for the Runner
/// (`OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` / `OTEL_EXPORTER_OTLP_ENDPOINT`),
/// sending periodic Runner metrics to `/v1/metrics`, `runner.job` & tracing spans
/// to `/v1/traces`, and Runner logs to `/v1/logs` under Node's exact header,
/// sampling, temporality, and resource settings (`#14100`).
#[derive(Clone)]
pub struct RunnerOtlpExporter {
    endpoint: String,
    service_name: String,
    runner_version: String,
    traces_headers: BTreeMap<String, String>,
    metrics_headers: BTreeMap<String, String>,
    logs_headers: BTreeMap<String, String>,
    export_traces: bool,
    export_metrics: bool,
    export_logs: bool,
    metric_export_interval: Duration,
    export_timeout: Duration,
    delta_metrics: bool,
    trace_sample_ratio: f64,
    resource: Vec<OtlpResourceAttribute>,
    delta: Arc<tokio::sync::Mutex<DeltaTemporality>>,
    http: reqwest::Client,
}

/// OTLP headers may contain bearer tokens / ingestion keys: never printed.
impl fmt::Debug for RunnerOtlpExporter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunnerOtlpExporter")
            .field("endpoint", &self.endpoint)
            .field("service_name", &self.service_name)
            .field("runner_version", &self.runner_version)
            .field("export_traces", &self.export_traces)
            .field("export_metrics", &self.export_metrics)
            .field("export_logs", &self.export_logs)
            .field("delta_metrics", &self.delta_metrics)
            .field("trace_sample_ratio", &self.trace_sample_ratio)
            .finish_non_exhaustive()
    }
}

impl RunnerOtlpExporter {
    /// Builds an OTLP exporter when at least one telemetry signal is enabled in
    /// `config`, or `None` when `DISABLE_TELEMETRY=true`, no OTLP endpoint is
    /// configured, or no signal has a header (nor `OPENTELEMETRY_EXPORTER_OTLP_HEADERS=none`).
    pub fn from_config(config: &RunnerConfig, roots: &TrustRoots) -> Option<Self> {
        if !config.otlp_telemetry_enabled() {
            return None;
        }
        let endpoint = config.otlp_endpoint.clone()?;
        let export_timeout = Duration::from_millis(config.otlp_metric_export_timeout_ms);
        let tls = node_tls_config_with(CertificateCheck::Required, roots).ok();
        let http = tls
            .into_iter()
            .fold(reqwest::Client::builder(), |builder, tls| {
                builder.use_preconfigured_tls(tls)
            })
            .timeout(export_timeout)
            .build()
            .ok()?;
        let resource = if config.telemetry_resource.is_empty() {
            vec![
                OtlpResourceAttribute::string("service.name", &config.otlp_service_name),
                OtlpResourceAttribute::string("service.version", &config.runner_version),
            ]
        } else {
            config.telemetry_resource.clone()
        };
        Some(Self {
            endpoint,
            service_name: config.otlp_service_name.clone(),
            runner_version: config.runner_version.clone(),
            traces_headers: config.otlp_traces_headers.clone(),
            metrics_headers: config.otlp_metrics_headers.clone(),
            logs_headers: config.otlp_logs_headers.clone(),
            export_traces: config.otlp_export_traces,
            export_metrics: config.otlp_export_metrics,
            export_logs: config.otlp_export_logs,
            metric_export_interval: Duration::from_millis(config.otlp_metric_export_interval_ms),
            export_timeout,
            delta_metrics: config.otlp_metrics_delta,
            trace_sample_ratio: config.otlp_traces_sample_ratio,
            resource,
            delta: Arc::new(tokio::sync::Mutex::new(DeltaTemporality::default())),
            http,
        })
    }

    /// Periodic metrics export interval (`OTEL_METRIC_EXPORT_INTERVAL`).
    pub fn metric_export_interval(&self) -> Duration {
        self.metric_export_interval
    }

    /// Whether `/v1/traces` export is enabled.
    pub fn exports_traces(&self) -> bool {
        self.export_traces
    }

    /// Whether `/v1/metrics` export is enabled.
    pub fn exports_metrics(&self) -> bool {
        self.export_metrics
    }

    /// Whether `/v1/logs` export is enabled.
    pub fn exports_logs(&self) -> bool {
        self.export_logs
    }

    fn signal_url(&self, signal: OtlpSignal) -> String {
        let suffix = signal.path_suffix();
        if self.endpoint.ends_with(suffix) {
            self.endpoint.clone()
        } else {
            format!("{}{suffix}", self.endpoint.trim_end_matches('/'))
        }
    }

    /// Resolved OTLP metrics ingest URL (`{endpoint}/v1/metrics`).
    pub fn metrics_url(&self) -> String {
        self.signal_url(OtlpSignal::Metrics)
    }

    /// Resolved OTLP traces ingest URL (`{endpoint}/v1/traces`).
    pub fn traces_url(&self) -> String {
        self.signal_url(OtlpSignal::Traces)
    }

    /// Resolved OTLP logs ingest URL (`{endpoint}/v1/logs`).
    pub fn logs_url(&self) -> String {
        self.signal_url(OtlpSignal::Logs)
    }

    fn build_headers_for(&self, map: &BTreeMap<String, String>) -> ReqwestHeaderMap {
        let mut headers = ReqwestHeaderMap::new();
        headers.insert(
            REQWEST_CONTENT_TYPE,
            ReqwestHeaderValue::from_static("application/json"),
        );
        for (k, v) in map {
            if let (Ok(name), Ok(val)) = (
                ReqwestHeaderName::from_bytes(k.as_bytes()),
                ReqwestHeaderValue::from_str(v),
            ) {
                headers.insert(name, val);
            }
        }
        headers
    }

    fn resource_attributes_json(&self) -> Vec<Value> {
        self.resource
            .iter()
            .map(OtlpResourceAttribute::to_otlp_json)
            .collect()
    }

    fn should_sample_trace(&self) -> bool {
        if self.trace_sample_ratio <= 0.0 {
            false
        } else if self.trace_sample_ratio >= 1.0 {
            true
        } else {
            rand::thread_rng().gen::<f64>() < self.trace_sample_ratio
        }
    }

    /// Exports a single OTLP HTTP/JSON metrics snapshot for Runner self-telemetry.
    pub async fn export_metrics_once(
        &self,
        metrics: &RunnerMetricsState,
        uptime_seconds: f64,
    ) -> Result<(), String> {
        if !self.export_metrics {
            return Ok(());
        }
        let now_nanos = Utc::now().timestamp_nanos_opt().unwrap_or(0).to_string();
        let active = metrics.active_jobs.load(Ordering::Relaxed);
        let completed = metrics.completed_jobs.load(Ordering::Relaxed);
        let failed = metrics.failed_jobs.load(Ordering::Relaxed);
        let raw_metrics = vec![
            json!({
                "name": "oneuptime.runner.up",
                "gauge": { "dataPoints": [{ "timeUnixNano": now_nanos, "asInt": "1" }] }
            }),
            json!({
                "name": "oneuptime.runner.uptime_seconds",
                "gauge": { "dataPoints": [{ "timeUnixNano": now_nanos, "asDouble": uptime_seconds }] }
            }),
            json!({
                "name": "oneuptime.runner.jobs.active",
                "gauge": { "dataPoints": [{ "timeUnixNano": now_nanos, "asInt": active.to_string() }] }
            }),
            json!({
                "name": "oneuptime.runner.jobs.completed",
                "sum": {
                    "isMonotonic": true,
                    "aggregationTemporality": 2,
                    "dataPoints": [{ "timeUnixNano": now_nanos, "asInt": completed.to_string() }]
                }
            }),
            json!({
                "name": "oneuptime.runner.jobs.failed",
                "sum": {
                    "isMonotonic": true,
                    "aggregationTemporality": 2,
                    "dataPoints": [{ "timeUnixNano": now_nanos, "asInt": failed.to_string() }]
                }
            }),
        ];
        let metric_list = if self.delta_metrics {
            let mut delta = self.delta.lock().await;
            delta.deltas(raw_metrics, &now_nanos)
        } else {
            raw_metrics
        };
        let payload = json!({
            "resourceMetrics": [{
                "resource": { "attributes": self.resource_attributes_json() },
                "scopeMetrics": [{
                    "scope": { "name": "ou-runbook", "version": self.runner_version },
                    "metrics": metric_list
                }]
            }]
        });
        let resp = self
            .http
            .post(self.metrics_url())
            .timeout(self.export_timeout)
            .headers(self.build_headers_for(&self.metrics_headers))
            .json(&payload)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!(
                "OTLP metrics endpoint answered HTTP {}",
                resp.status().as_u16()
            ));
        }
        Ok(())
    }

    /// Exports a single `runner.job` span to `/v1/traces` (`runner.job {job_kind}/{job_subtype}`),
    /// respecting `OPENTELEMETRY_TRACES_SAMPLE_RATIO` and per-signal headers.
    #[allow(clippy::too_many_arguments)]
    pub async fn export_job_span(
        &self,
        job_kind: &str,
        job_subtype: &str,
        job_id: &str,
        outcome: &str,
        error_message: Option<&str>,
        start_time: DateTime<Utc>,
        end_time: DateTime<Utc>,
    ) -> Result<(), String> {
        if !self.export_traces || !self.should_sample_trace() {
            return Ok(());
        }
        let trace_id = {
            let bytes: [u8; 16] = rand::thread_rng().gen();
            encode_lower_hex(&bytes)
        };
        let span_id = {
            let bytes: [u8; 8] = rand::thread_rng().gen();
            encode_lower_hex(&bytes)
        };
        let start_nanos = start_time.timestamp_nanos_opt().unwrap_or(0).to_string();
        let end_nanos = end_time.timestamp_nanos_opt().unwrap_or(0).to_string();
        let status = if outcome == "success" {
            json!({ "code": 1 })
        } else {
            json!({
                "code": 2,
                "message": error_message.unwrap_or("Runner job failed"),
            })
        };
        let payload = json!({
            "resourceSpans": [{
                "resource": { "attributes": self.resource_attributes_json() },
                "scopeSpans": [{
                    "scope": { "name": "ou-runbook", "version": self.runner_version },
                    "spans": [{
                        "traceId": trace_id,
                        "spanId": span_id,
                        "name": format!("runner.job {job_kind}/{job_subtype}"),
                        "kind": 1,
                        "startTimeUnixNano": start_nanos,
                        "endTimeUnixNano": end_nanos,
                        "attributes": [
                            { "key": "job.kind", "value": { "stringValue": job_kind } },
                            { "key": "job.subtype", "value": { "stringValue": job_subtype } },
                            { "key": "runner.job.id", "value": { "stringValue": job_id } },
                            { "key": "runner.job.outcome", "value": { "stringValue": outcome } },
                        ],
                        "status": status,
                    }]
                }]
            }]
        });
        let resp = self
            .http
            .post(self.traces_url())
            .timeout(self.export_timeout)
            .headers(self.build_headers_for(&self.traces_headers))
            .json(&payload)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!(
                "OTLP traces endpoint answered HTTP {}",
                resp.status().as_u16()
            ));
        }
        Ok(())
    }

    /// Exports a batch of [`OtlpLogRecord`] entries to `/v1/logs`.
    pub async fn export_log_records(&self, records: &[OtlpLogRecord]) -> Result<(), String> {
        if !self.export_logs || records.is_empty() {
            return Ok(());
        }
        let payload = otlp_logs_request(
            &self.resource,
            "ou-runbook",
            Some(env!("CARGO_PKG_VERSION")),
            records,
        );
        let resp = self
            .http
            .post(self.logs_url())
            .timeout(self.export_timeout)
            .headers(self.build_headers_for(&self.logs_headers))
            .json(&payload)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!(
                "OTLP logs endpoint answered HTTP {}",
                resp.status().as_u16()
            ));
        }
        Ok(())
    }

    /// Exports one structured Runner log record to `/v1/logs`.
    pub async fn export_log_event(
        &self,
        severity_number: u8,
        severity_text: &'static str,
        body: &str,
        attributes: &[(&str, &str)],
    ) -> Result<(), String> {
        if !self.export_logs {
            return Ok(());
        }
        let now_nanos = u128::try_from(Utc::now().timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0);
        let record = OtlpLogRecord {
            time_unix_nano: now_nanos.to_string(),
            severity_number,
            severity_text,
            body: body.to_string(),
            attributes: attributes
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
            trace_id: None,
            span_id: None,
        };
        self.export_log_records(&[record]).await
    }

    /// Drains and exports buffered tracing log records and spans captured by `collector`.
    pub async fn flush_collector(&self, collector: &OwnTelemetryCollector) -> Result<(), String> {
        if self.export_logs {
            loop {
                let batch = collector.drain_logs(OTLP_MAX_BATCH_SIZE);
                if batch.is_empty() {
                    break;
                }
                self.export_log_records(&batch).await?;
            }
        }
        if self.export_traces {
            loop {
                let batch = collector.drain_spans(OTLP_MAX_BATCH_SIZE);
                if batch.is_empty() {
                    break;
                }
                let payload = otlp_spans_request(
                    &self.resource,
                    "ou-runbook",
                    Some(env!("CARGO_PKG_VERSION")),
                    &batch,
                );
                let resp = self
                    .http
                    .post(self.traces_url())
                    .timeout(self.export_timeout)
                    .headers(self.build_headers_for(&self.traces_headers))
                    .json(&payload)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !resp.status().is_success() {
                    return Err(format!(
                        "OTLP traces endpoint answered HTTP {}",
                        resp.status().as_u16()
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Identity returned by `POST /runner-ingest/register-kubernetes-agent` for legacy
/// kubernetes-agent Helm charts 14.0.2–14.0.8.
#[derive(Clone)]
pub struct RegisteredKubernetesAgentIdentity {
    /// Server-issued Runner UUID.
    pub runner_id: Uuid,
    /// Server-issued Runner secret key (rotated on every registration).
    pub runner_key: String,
    /// Server-granted capabilities.
    pub capabilities: Option<RunnerCapabilitySet>,
    /// Cluster binding state (`first_bind` / `already_bound`).
    pub binding_state: Option<String>,
}

/// Its server-issued key is a secret: never printed.
impl fmt::Debug for RegisteredKubernetesAgentIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegisteredKubernetesAgentIdentity")
            .field("runner_id", &self.runner_id)
            .field("capabilities", &self.capabilities)
            .field("binding_state", &self.binding_state)
            .finish_non_exhaustive()
    }
}

/// Failure returned by `POST /runner-ingest/register-kubernetes-agent`.
#[derive(Debug, Clone)]
pub struct KubernetesAgentRegistrationError {
    /// Human-readable reason (with ingestion key redacted).
    pub message: String,
    /// Optional HTTP status returned by the server.
    pub status: Option<u16>,
    /// Optional machine-readable server refusal reason (e.g. `previous_instance_online`).
    pub reason: Option<String>,
    /// Optional server-requested retry delay (`retryAfterSeconds` / `Retry-After`).
    pub retry_after: Option<Duration>,
}

/// Internal claim failure carrying `Retry-After` and retryability for the poll loop.
#[derive(Debug)]
struct ClaimFailure {
    message: String,
    retry_after: Option<Duration>,
    non_retryable: bool,
}

fn build_runner_http_client(
    oneuptime_url: &str,
    roots: Option<&TrustRoots>,
) -> Result<(Url, reqwest::Client), RunnerRuntimeError> {
    let parsed = Url::parse(oneuptime_url)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .ok_or_else(|| {
            RunnerRuntimeError::Config(format!(
                "invalid ONEUPTIME_URL `{oneuptime_url}`: expected an http or https address"
            ))
        })?;
    let origin = parsed.clone();
    let redirect_policy = RedirectPolicy::custom(move |attempt| {
        if attempt.previous().len() >= 5 {
            attempt.error("too many redirects")
        } else if is_same_server_redirect(&origin, attempt.url()) {
            attempt.follow()
        } else {
            attempt.error("refused cross-server redirect")
        }
    });
    // reqwest's own TLS if the Runner's could not be set up.
    let tls = roots.and_then(|roots| node_tls_config_with(CertificateCheck::Required, roots).ok());
    let http = tls
        .into_iter()
        .fold(reqwest::Client::builder(), |builder, tls| {
            builder.use_preconfigured_tls(tls)
        })
        .redirect(redirect_policy)
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(ingest_error)?;
    Ok((parsed, http))
}

fn runner_ingest_endpoint(base_url: &Url, route: &str) -> Url {
    let mut url = base_url.clone();
    let path = format!(
        "{}/runner-ingest{route}",
        base_url.path().trim_end_matches('/')
    );
    url.set_path(&path);
    url
}

/// HTTP client talking to `/runner-ingest/*` with same-server redirect protection.
#[derive(Clone)]
pub struct RunnerIngestClient {
    base_url: Url,
    runner_id: Uuid,
    runner_key: String,
    http: reqwest::Client,
    result_base_delay_ms: u64,
    result_max_delay_ms: u64,
}

/// Its key is a secret: it is not printed.
impl fmt::Debug for RunnerIngestClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunnerIngestClient")
            .field("base_url", &self.base_url.as_str())
            .field("runner_id", &self.runner_id)
            .finish_non_exhaustive()
    }
}

impl RunnerIngestClient {
    /// Creates a new Runner ingest client targeting `{oneuptime_url}/runner-ingest/*`.
    ///
    /// The address must be http or https. Node's axios takes any address
    /// and fails each request; refusing it here says so once, at start-up,
    /// and leaves every endpoint built from it well-formed (`endpoint`).
    pub fn new(
        oneuptime_url: &str,
        runner_id: Uuid,
        runner_key: impl Into<String>,
    ) -> Result<Self, RunnerRuntimeError> {
        Self::with_key(oneuptime_url, runner_id, runner_key.into(), None)
    }

    /// [`RunnerIngestClient::new`], trusting `roots` rather than the web
    /// PKI's: the Runner's own (see [`RunnerConfig::trust_roots`]).
    pub fn trusting(
        oneuptime_url: &str,
        runner_id: Uuid,
        runner_key: impl Into<String>,
        roots: &TrustRoots,
    ) -> Result<Self, RunnerRuntimeError> {
        Self::with_key(oneuptime_url, runner_id, runner_key.into(), Some(roots))
    }

    fn with_key(
        oneuptime_url: &str,
        runner_id: Uuid,
        runner_key: String,
        roots: Option<&TrustRoots>,
    ) -> Result<Self, RunnerRuntimeError> {
        let (parsed, http) = build_runner_http_client(oneuptime_url, roots)?;

        Ok(Self {
            base_url: parsed,
            runner_id,
            runner_key,
            http,
            result_base_delay_ms: RESULT_SUBMIT_BASE_DELAY_MS,
            result_max_delay_ms: RESULT_SUBMIT_MAX_DELAY_MS,
        })
    }

    /// Registers a legacy kubernetes-agent chart (14.0.2–14.0.8) in-cluster Runner
    /// via `POST {oneuptime_url}/runner-ingest/register-kubernetes-agent`, exchanging
    /// the project's telemetry ingestion key (`x-oneuptime-token`) and cluster name
    /// for a server-issued Runner identity and rotated key.
    pub fn register_kubernetes_agent<'a>(
        oneuptime_url: &'a str,
        cluster_name: &'a str,
        ingestion_key: &'a str,
        config: &'a RunnerConfig,
        previous_runner_key: Option<&'a str>,
        roots: Option<&'a TrustRoots>,
    ) -> BoxedFuture<'a, Result<RegisteredKubernetesAgentIdentity, KubernetesAgentRegistrationError>>
    {
        Box::pin(Self::send_register_kubernetes_agent(
            oneuptime_url,
            cluster_name,
            ingestion_key,
            config,
            previous_runner_key,
            roots,
        ))
    }

    async fn send_register_kubernetes_agent(
        oneuptime_url: &str,
        cluster_name: &str,
        ingestion_key: &str,
        config: &RunnerConfig,
        previous_runner_key: Option<&str>,
        roots: Option<&TrustRoots>,
    ) -> Result<RegisteredKubernetesAgentIdentity, KubernetesAgentRegistrationError> {
        let (base_url, http) = build_runner_http_client(oneuptime_url, roots).map_err(|err| {
            KubernetesAgentRegistrationError {
                message: err.to_string(),
                status: None,
                reason: None,
                retry_after: None,
            }
        })?;
        let url = runner_ingest_endpoint(&base_url, "/register-kubernetes-agent");
        let token_header = ReqwestHeaderValue::from_str(ingestion_key).map_err(|_| {
            KubernetesAgentRegistrationError {
                message: "ONEUPTIME_INGESTION_KEY contains invalid HTTP header characters"
                    .to_string(),
                status: None,
                reason: None,
                retry_after: None,
            }
        })?;
        let mut payload = json!({
            "clusterName": cluster_name,
            "agentVersion": config.runner_version,
            "allowWrites": config.kubectl_posture.allow_writes,
            "allowNodeOperations": config.kubectl_posture.allow_node_operations,
            "writeNamespaces": config.kubectl_posture.write_namespaces,
        });
        if let Some(ref ns) = config.kubectl_posture.runner_pod_namespace {
            payload["podNamespace"] = json!(ns);
        }
        if let Some(ref chart_version) = config.kubernetes_agent_chart_version {
            payload["agentChartVersion"] = json!(chart_version);
        }
        if let Some(prev) = previous_runner_key.filter(|k| !k.is_empty()) {
            payload["previousRunnerKey"] = json!(prev);
        }

        let resp = http
            .post(url)
            .header("x-oneuptime-token", token_header)
            .json(&payload)
            .send()
            .await
            .map_err(|err| KubernetesAgentRegistrationError {
                message: err
                    .to_string()
                    .replace(ingestion_key, "[redacted ingestion key]"),
                status: None,
                reason: None,
                retry_after: None,
            })?;

        let status = resp.status();
        let retry_header = resp
            .headers()
            .get(REQWEST_RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let body: Value = resp.json().await.unwrap_or(Value::Null);

        if !status.is_success() {
            let raw_msg = body
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
            let message = if ingestion_key.is_empty() {
                raw_msg
            } else {
                raw_msg.replace(ingestion_key, "[redacted ingestion key]")
            };
            let reason = body
                .get("reason")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            return Err(KubernetesAgentRegistrationError {
                message,
                status: Some(status.as_u16()),
                reason,
                retry_after: retry_after_from(&body, retry_header.as_deref()),
            });
        }

        let runner_id = body
            .get("runnerId")
            .and_then(Value::as_str)
            .and_then(|raw| Uuid::parse_str(raw.trim()).ok())
            .ok_or_else(|| KubernetesAgentRegistrationError {
                message: "register-kubernetes-agent answer omitted a valid runnerId".to_string(),
                status: Some(status.as_u16()),
                reason: None,
                retry_after: None,
            })?;
        let runner_key = body
            .get("runnerKey")
            .and_then(Value::as_str)
            .filter(|k| !k.is_empty())
            .map(ToOwned::to_owned)
            .ok_or_else(|| KubernetesAgentRegistrationError {
                message: "register-kubernetes-agent answer omitted runnerKey".to_string(),
                status: Some(status.as_u16()),
                reason: None,
                retry_after: None,
            })?;
        let reply = RunnerHeartbeatReply::from_answer(&body);
        let binding_state = body
            .get("bindingState")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        Ok(RegisteredKubernetesAgentIdentity {
            runner_id,
            runner_key,
            capabilities: reply.capabilities,
            binding_state,
        })
    }

    /// Overrides result submission backoff delays (useful in fast tests).
    pub fn with_result_backoff_ms(mut self, base_ms: u64, max_ms: u64) -> Self {
        self.result_base_delay_ms = base_ms;
        self.result_max_delay_ms = max_ms;
        self
    }

    /// Returns this Runner's key (for Runner-side redaction).
    pub fn runner_key(&self) -> &str {
        &self.runner_key
    }

    /// `{ONEUPTIME_URL}/runner-ingest{route}`: appended to the address's own
    /// path, as Node's `URL.addRoute` does, so a OneUptime served under a
    /// path (`https://example.com/oneuptime`) is reached there.
    fn endpoint(&self, route: &str) -> Url {
        runner_ingest_endpoint(&self.base_url, route)
    }

    fn auth_body(&self, extra: Value) -> Value {
        let mut map = Map::new();
        map.insert("agentId".to_string(), json!(self.runner_id.to_string()));
        map.insert("agentKey".to_string(), json!(self.runner_key));
        // Every caller hands an object; its keys follow the Runner's own.
        map.extend(serde_json::from_value::<Map<String, Value>>(extra).unwrap_or_default());
        Value::Object(map)
    }

    /// `POST /runner-ingest/heartbeat`: the Runner's version as
    /// `agentVersion` (left out when empty), as Node's `AgentClient.heartbeat`.
    pub fn heartbeat<'a>(
        &'a self,
        version: &'a str,
        host_info: Value,
        takes_code_fixes: bool,
    ) -> BoxedFuture<'a, Result<RunnerHeartbeatReply, RunnerRuntimeError>> {
        Box::pin(self.send_heartbeat(version, host_info, takes_code_fixes))
    }

    async fn send_heartbeat(
        &self,
        version: &str,
        host_info: Value,
        takes_code_fixes: bool,
    ) -> Result<RunnerHeartbeatReply, RunnerRuntimeError> {
        let url = self.endpoint("/heartbeat");
        let mut body = json!({
            "hostInfo": host_info,
            "takesCodeFixes": takes_code_fixes,
        });
        if !version.is_empty() {
            body["agentVersion"] = json!(version);
        }
        let resp = self
            .http
            .post(url)
            .json(&self.auth_body(body))
            .send()
            .await
            .map_err(ingest_error)?;

        if !resp.status().is_success() {
            return Err(RunnerRuntimeError::Ingest(format!(
                "HTTP {}",
                resp.status().as_u16()
            )));
        }
        let answer: Value = resp.json().await.unwrap_or_default();
        Ok(RunnerHeartbeatReply::from_answer(&answer))
    }

    /// `POST /runner-ingest/claim-next-job`
    pub fn claim_next_job<'a>(
        &'a self,
        allowed_origins: &'a [RunnerJobOrigin],
        step_types: &'a [RunbookStepType],
        cluster_identifier: Option<&'a str>,
    ) -> BoxedFuture<'a, Result<Option<ClaimedRunnerJob>, RunnerRuntimeError>> {
        Box::pin(self.send_claim(allowed_origins, step_types, cluster_identifier))
    }

    async fn send_claim(
        &self,
        allowed_origins: &[RunnerJobOrigin],
        step_types: &[RunbookStepType],
        cluster_identifier: Option<&str>,
    ) -> Result<Option<ClaimedRunnerJob>, RunnerRuntimeError> {
        match self
            .send_claim_for_loop(allowed_origins, step_types, cluster_identifier)
            .await
        {
            Ok(job) => Ok(job),
            Err(failure) if failure.non_retryable => {
                tracing::warn!(error = %failure.message, "claim-next-job refused");
                Ok(None)
            }
            Err(failure) => Err(RunnerRuntimeError::Ingest(failure.message)),
        }
    }

    async fn send_claim_for_loop(
        &self,
        allowed_origins: &[RunnerJobOrigin],
        step_types: &[RunbookStepType],
        cluster_identifier: Option<&str>,
    ) -> Result<Option<ClaimedRunnerJob>, ClaimFailure> {
        let url = self.endpoint("/claim-next-job");
        let resp = self
            .http
            .post(url)
            .json(&self.auth_body(json!({
                "allowedOrigins": allowed_origins,
                "stepTypes": step_types,
                "features": RUNNER_ADVERTISED_FEATURES,
                "clusterIdentifier": cluster_identifier,
            })))
            .send()
            .await
            .map_err(|err| ClaimFailure {
                message: err.to_string(),
                retry_after: None,
                non_retryable: false,
            })?;

        let status = resp.status();
        if !status.is_success() {
            let retry_header = resp
                .headers()
                .get(REQWEST_RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .map(str::to_string);
            let body: Value = resp.json().await.unwrap_or(Value::Null);
            let detail = body
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let message = match detail {
                Some(detail) => format!(
                    "claim-next-job returned HTTP {} ({detail})",
                    status.as_u16()
                ),
                None => format!("claim-next-job returned HTTP {}", status.as_u16()),
            };
            return Err(ClaimFailure {
                message,
                retry_after: retry_after_from(&body, retry_header.as_deref()),
                non_retryable: !is_retryable_ingest_status(status),
            });
        }
        let body: Value = resp.json().await.unwrap_or_default();
        let Some(job_val) = body.get("job").filter(|v| !v.is_null()) else {
            return Ok(None);
        };
        let job: ClaimedRunnerJob =
            serde_json::from_value(job_val.clone()).map_err(|e| ClaimFailure {
                message: format!("invalid claimed job JSON: {e}"),
                retry_after: None,
                non_retryable: false,
            })?;
        Ok(Some(job))
    }

    /// `POST /runner-ingest/job/{jobId}/heartbeat` with explicit per-call `timeout`
    /// (5s for pre-spawn check; 10s cadence for active lease renewal).
    pub fn heartbeat_job(
        &self,
        job_id: Uuid,
        timeout: Duration,
    ) -> BoxedFuture<'_, Result<JobHeartbeatOutcome, RunnerRuntimeError>> {
        Box::pin(self.send_job_heartbeat(job_id, timeout))
    }

    async fn send_job_heartbeat(
        &self,
        job_id: Uuid,
        timeout: Duration,
    ) -> Result<JobHeartbeatOutcome, RunnerRuntimeError> {
        let url = self.endpoint(&format!("/job/{job_id}/heartbeat"));

        let resp = self
            .http
            .post(url)
            .timeout(timeout)
            .json(&self.auth_body(json!({})))
            .send()
            .await
            .map_err(ingest_error)?;

        // As Node's `AgentClient.jobHeartbeat`: a status worth retrying
        // (5xx, 408, 429) says nothing about the lease; any other refusal
        // means the job is no longer this Runner's.
        if is_retryable_ingest_status(resp.status()) {
            return Err(RunnerRuntimeError::Ingest(format!(
                "job heartbeat returned HTTP {}",
                resp.status().as_u16()
            )));
        }
        if !resp.status().is_success() {
            return Ok(JobHeartbeatOutcome::LeaseLost);
        }
        // As Node's `jobHeartbeat`: an answer that is not JSON renews.
        let body: Value = resp.json().await.unwrap_or_default();
        if body.get("stop").and_then(Value::as_bool) == Some(true) {
            let reason = body
                .get("reason")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("OneUptime said to stop this step.")
                .chars()
                .take(500)
                .collect();
            return Ok(JobHeartbeatOutcome::Stop(reason));
        }
        Ok(JobHeartbeatOutcome::Renewed)
    }

    /// `POST /runner-ingest/job/{jobId}/result`, tried up to
    /// `RESULT_SUBMIT_MAX_ATTEMPTS` times as Node's `deliverResult` tries it
    /// (`deliver_job_result`), giving up once the next attempt would fall
    /// after `lease_expires_at`. `Ok(false)`: the server will not take it.
    pub fn submit_job_result<'a>(
        &'a self,
        job_id: Uuid,
        result: &'a RunnerJobResult,
        lease_expires_at: Option<DateTime<Utc>>,
    ) -> BoxedFuture<'a, Result<bool, RunnerRuntimeError>> {
        Box::pin(self.deliver_job_result(
            job_id,
            result,
            Box::new(move |delay| {
                lease_expires_at.is_none_or(|end| {
                    chrono::Duration::from_std(delay)
                        .ok()
                        .and_then(|delay| Utc::now().checked_add_signed(delay))
                        .is_some_and(|next_attempt| next_attempt < end)
                })
            }),
        ))
    }

    /// Node's `deliverResult` (RunbookExecutor.ts): each failed attempt waits
    /// the backoff, or as long as the server asked (`Retry-After`, or
    /// `retryAfterSeconds` in its answer) plus up to half a second, and the
    /// result is not sent again once `may_retry_after(wait)` says the lease
    /// will not hold that long. A refusal that is not worth retrying counts
    /// as the server not taking the result, as Node's `submitJobResult` does.
    async fn deliver_job_result(
        &self,
        job_id: Uuid,
        result: &RunnerJobResult,
        may_retry_after: Box<dyn Fn(Duration) -> bool + Send + Sync + '_>,
    ) -> Result<bool, RunnerRuntimeError> {
        let url = self.endpoint(&format!("/job/{job_id}/result"));
        let payload = self.auth_body(json!({
            "success": result.success,
            "output": result.output,
            "exitCode": result.exit_code,
            "errorMessage": result.error_message,
        }));

        let mut attempt = 0;
        loop {
            attempt += 1;
            let failure = match self.send_job_result(&url, &payload).await {
                Ok(accepted) => return Ok(accepted),
                Err(failure) => failure,
            };
            if attempt >= RESULT_SUBMIT_MAX_ATTEMPTS {
                return Err(RunnerRuntimeError::Ingest(format!(
                    "result submission exhausted {attempt} attempts: {}",
                    failure.message
                )));
            }
            let backoff = result_submit_backoff(
                attempt - 1,
                self.result_base_delay_ms,
                self.result_max_delay_ms,
            );
            let delay =
                failure.retry_after.map_or(backoff, |wait| {
                    backoff.max(wait.saturating_add(Duration::from_millis(
                        rand::thread_rng().gen_range(0..=500),
                    )))
                });
            if !may_retry_after(delay) {
                return Err(RunnerRuntimeError::Ingest(format!(
                    "result submission stopped after attempt {attempt} ({}): the lease on the job ends before another attempt",
                    failure.message
                )));
            }
            tokio::time::sleep(delay).await;
        }
    }

    /// One attempt at delivering a result: whether the server took it, or
    /// why it should be tried again.
    async fn send_job_result(&self, url: &Url, payload: &Value) -> Result<bool, DeliveryFailure> {
        let resp = self
            .http
            .post(url.clone())
            .json(payload)
            .send()
            .await
            .map_err(DeliveryFailure::unanswered)?;
        let status = resp.status();
        if status.is_success() {
            let body: Value = resp.json().await.unwrap_or(Value::Null);
            return Ok(body.get("accepted") != Some(&Value::Bool(false)));
        }
        if !is_retryable_ingest_status(status) {
            return Ok(false);
        }
        let header = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        Err(DeliveryFailure {
            message: format!("HTTP {}", status.as_u16()),
            retry_after: retry_after_from(&body, header.as_deref()),
        })
    }

    /// `POST /runner-ingest/disconnect` on clean shutdown, waiting for its
    /// answer as long as any other request (Node's `AgentClient.disconnect`):
    /// a sign-off nobody answers holds the Runner until its shutdown deadline
    /// forces it out.
    pub fn disconnect(&self) -> BoxedFuture<'_, Result<(), RunnerRuntimeError>> {
        Box::pin(self.send_disconnect())
    }

    async fn send_disconnect(&self) -> Result<(), RunnerRuntimeError> {
        let url = self.endpoint("/disconnect");
        let resp = self
            .http
            .post(url)
            .json(&self.auth_body(json!({})))
            .send()
            .await
            .map_err(ingest_error)?;
        if !resp.status().is_success() {
            return Err(RunnerRuntimeError::Ingest(format!(
                "disconnect returned HTTP {}",
                resp.status().as_u16()
            )));
        }
        Ok(())
    }
}

// ============================================================================
// Step Executors (Bash, JavaScript, Kubectl/Kubernetes, SSH, McpProxy)
// ============================================================================

/// Pluggable JavaScript step evaluator.
#[async_trait]
pub trait JsStepEvaluator: Send + Sync + std::fmt::Debug {
    /// Runs a JavaScript runbook step with `args` (`{ inputs, trigger }`),
    /// for at most `timeout`, and reports it as Node's Runner reports one.
    async fn evaluate(
        &self,
        script: &str,
        args: &Value,
        is_global_runner: bool,
        timeout: Duration,
    ) -> RunnerJobResult;

    /// How a global Runner keeps its steps apart, as its heartbeat says it under
    /// `hostInfo.javaScriptSandbox` (`JavaScriptSandbox.getHostInfo`), deciding it first if it
    /// has not yet: none for an evaluator that runs no step in a process of its own.
    async fn sandbox_report(&self) -> Option<Value> {
        None
    }
}

/// What a JavaScript step that asks for a private network address is told
/// it can do instead, after the refusal's own sentence (Node's
/// `OWN_RUNNER_JAVASCRIPT_PRIVATE_NETWORK_HINT`).
const OWN_RUNNER_JAVASCRIPT_PRIVATE_NETWORK_HINT: &str = " A JavaScript step reaches public addresses only. Use a Bash step to call an address on this Runner's network.";

/// The same, on a global Runner (`GLOBAL_RUNNER_JAVASCRIPT_PRIVATE_NETWORK_HINT`).
const GLOBAL_RUNNER_JAVASCRIPT_PRIVATE_NETWORK_HINT: &str = " Global Runners reach the internet only, and so do JavaScript steps on your own Runners. Use a Bash step on one of your own Runners to call an address on your network.";

/// The memory a JavaScript step may hold: Node's isolate's
/// (`new ivm.Isolate({ memoryLimit: 128 })`, in MiB).
const JAVASCRIPT_STEP_MEMORY_LIMIT_BYTES: usize = 128 * 1024 * 1024;

/// The JavaScript step as Node's Runner runs one (`runJavaScriptLocally`,
/// `getJavaScriptSandboxPolicy`, `getJavaScriptStepOutcome`): the script in
/// the `ou-sandbox` interpreter, bounded as Node bounds it by the step's
/// timeout and 128 MiB, with no limit on how many statements it runs; it
/// reaches public addresses only, a refusal of a private network address
/// saying what does reach one (a global Runner's errors say no more than
/// that a target could not be reached, never what DNS answered); its
/// `console.log` lines and, when it returned a value, null included,
/// "Return: " and the value (text as it is, anything else as indented JSON)
/// as the output, cut to `MAX_BASH_OUTPUT_BYTES`; what it threw as the
/// error, the output kept. Its HTTPS requests trust the certificates the
/// Runner does, as Node's isolate's axios did.
#[derive(Debug, Clone)]
pub struct DefaultJsStepEvaluator {
    trust_roots: TrustRoots,
}

impl DefaultJsStepEvaluator {
    /// An evaluator whose scripts' HTTPS requests trust `trust_roots`.
    pub fn new(trust_roots: TrustRoots) -> Self {
        Self { trust_roots }
    }

    /// What a step's script runs with: its arguments, its timeout and
    /// memory, the refusal of private addresses (a global Runner's opaque),
    /// and the certificates its HTTPS requests trust.
    pub fn options(
        &self,
        args: &Value,
        is_global_runner: bool,
        timeout: Duration,
    ) -> SandboxOptions {
        let private_network_hint = if is_global_runner {
            GLOBAL_RUNNER_JAVASCRIPT_PRIVATE_NETWORK_HINT
        } else {
            OWN_RUNNER_JAVASCRIPT_PRIVATE_NETWORK_HINT
        };
        SandboxOptions {
            args: args.clone(),
            script_timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
            fuel_limit: u64::MAX,
            memory_limit_bytes: JAVASCRIPT_STEP_MEMORY_LIMIT_BYTES,
            http_policy: SsrfPolicy {
                opaque_errors: is_global_runner,
                ..SsrfPolicy::default()
            },
            private_network_hint: private_network_hint.to_string(),
            trust_roots: self.trust_roots.clone(),
            ..SandboxOptions::default()
        }
    }
}

#[async_trait]
impl JsStepEvaluator for DefaultJsStepEvaluator {
    async fn evaluate(
        &self,
        script: &str,
        args: &Value,
        is_global_runner: bool,
        timeout: Duration,
    ) -> RunnerJobResult {
        let options = self.options(args, is_global_runner, timeout);
        javascript_step_outcome(SandboxRunner::new().run_code(script, options).await)
    }
}

/// A JavaScript step's report from what its script did (`getJavaScriptStepOutcome`): its
/// `console.log` lines and, when it returned a value, null included, "Return: " and the value
/// (text as it is, anything else as indented JSON), cut to `MAX_BASH_OUTPUT_BYTES`; what it threw
/// as the error, the output kept.
pub fn javascript_step_outcome(result: SandboxResult) -> RunnerJobResult {
    let mut lines = result.log_messages;
    if result.has_return_value {
        lines.push(match &result.return_value {
            Value::String(text) => format!("Return: {text}"),
            other => format!(
                "Return: {}",
                serde_json::to_string_pretty(other).unwrap_or_default()
            ),
        });
    }
    let output = truncate_bytes(&lines.join("\n"), MAX_BASH_OUTPUT_BYTES);
    RunnerJobResult {
        success: result.script_error.is_none(),
        output,
        exit_code: None,
        error_message: result.script_error,
    }
}

/// The certificates this process trusts, which a step's HTTPS requests trust where nothing
/// else is said.
pub fn process_trust_roots() -> TrustRoots {
    TrustRoots::of_process()
}

/// This process's environment, as Node's `process.env` reads it.
pub fn process_environment() -> BTreeMap<String, String> {
    lossy_environment(std::env::vars_os().collect())
}

/// A global Runner could not start the step's own process (`STEP_NO_PRIVILEGE_MESSAGE`'s kin):
/// the step is not run in the Runner's own process instead.
pub const GLOBAL_RUNNER_STEP_PROCESS_UNAVAILABLE_MESSAGE: &str = "This global Runner could not start the JavaScript step in a process of its own, so the step was not run.";

/// The JavaScript steps of a Runner of either kind (`RunbookExecutor`'s choice): a project's own
/// Runner runs them in its own process, its project's own as its Bash steps are; a global Runner
/// runs each in a process of its own ([`crate::js_step_process`]), and never in its own process.
#[derive(Debug, Clone)]
pub struct RunnerJsStepEvaluator {
    local: DefaultJsStepEvaluator,
    #[cfg(unix)]
    own_process: Option<crate::js_step_process::ProcessJsStepEvaluator>,
}

impl RunnerJsStepEvaluator {
    /// The evaluator of a Runner whose scripts' HTTPS requests trust `trust_roots`: a global
    /// Runner's steps each in a process of this binary's one-step mode.
    pub fn new(trust_roots: TrustRoots) -> Self {
        Self {
            #[cfg(unix)]
            own_process: crate::js_step_process::StepProcessCommand::of_this_binary()
                .ok()
                .map(|command| {
                    crate::js_step_process::ProcessJsStepEvaluator::new(
                        command,
                        trust_roots.clone(),
                    )
                }),
            local: DefaultJsStepEvaluator::new(trust_roots),
        }
    }

    /// The same, a global Runner's steps each in a process `command` starts.
    #[cfg(unix)]
    pub fn with_step_process(
        trust_roots: TrustRoots,
        command: crate::js_step_process::StepProcessCommand,
    ) -> Self {
        Self {
            own_process: Some(crate::js_step_process::ProcessJsStepEvaluator::new(
                command,
                trust_roots.clone(),
            )),
            local: DefaultJsStepEvaluator::new(trust_roots),
        }
    }
}

#[async_trait]
impl JsStepEvaluator for RunnerJsStepEvaluator {
    async fn evaluate(
        &self,
        script: &str,
        args: &Value,
        is_global_runner: bool,
        timeout: Duration,
    ) -> RunnerJobResult {
        if !is_global_runner {
            return self
                .local
                .evaluate(script, args, is_global_runner, timeout)
                .await;
        }
        #[cfg(unix)]
        if let Some(own_process) = &self.own_process {
            return own_process
                .evaluate(script, args, is_global_runner, timeout)
                .await;
        }
        RunnerJobResult {
            success: false,
            output: String::new(),
            exit_code: None,
            error_message: Some(GLOBAL_RUNNER_STEP_PROCESS_UNAVAILABLE_MESSAGE.to_string()),
        }
    }

    async fn sandbox_report(&self) -> Option<Value> {
        #[cfg(unix)]
        if let Some(own_process) = &self.own_process {
            return own_process.sandbox_report().await;
        }
        None
    }
}

/// An environment's variables as Node's `process.env` reads them: a name or
/// value that is not UTF-8 is decoded lossily (each bad byte becomes U+FFFD)
/// where `std::env::vars()` would panic and take the Runner down.
fn lossy_environment(vars: Vec<(OsString, OsString)>) -> BTreeMap<String, String> {
    vars.into_iter()
        .map(|(name, value)| {
            (
                name.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            )
        })
        .collect()
}

/// A command's stdout or stderr, read the same way whichever it is.
struct Pipe(Box<dyn AsyncRead + Unpin + Send>);

impl From<tokio::process::ChildStdout> for Pipe {
    fn from(pipe: tokio::process::ChildStdout) -> Self {
        Self(Box::new(pipe))
    }
}

impl From<tokio::process::ChildStderr> for Pipe {
    fn from(pipe: tokio::process::ChildStderr) -> Self {
        Self(Box::new(pipe))
    }
}

/// How much of a stream a command's run keeps.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Keep {
    /// Its first this many bytes.
    Head(usize),
    /// Its last this many bytes.
    Tail(usize),
}

/// What a command printed on one stream, as kept.
#[derive(Debug, Default)]
pub(crate) struct Captured {
    /// The bytes kept, decoded as UTF-8 once the stream ended (a bad or cut
    /// sequence as U+FFFD; Node decodes each chunk as it arrives, which can
    /// split a character between two chunks into two).
    pub(crate) text: String,
    /// More was printed than was kept.
    pub(crate) truncated: bool,
}

/// How a command the Runner ran for a step ended, as Node's host driver
/// reports it (`executeSpawnedCommand`, Runner/Sandbox/RunnerSandboxDriver.ts).
#[derive(Debug)]
pub(crate) enum CommandRun {
    /// It could not be started (Node's `spawnError`).
    NotStarted(std::io::Error),
    /// It ended, by itself or killed.
    Ended {
        /// What it printed on stdout.
        stdout: Captured,
        /// What it printed on stderr.
        stderr: Captured,
        /// Its exit code; `None` when a signal ended it.
        exit_code: Option<i32>,
        /// Its timeout ran out, or a SIGKILL ended it.
        killed: bool,
    },
}

/// Runs `command` as Node's host driver does: no stdin, in a process group
/// of its own, killed with that whole group at `timeout_ms` (no timeout
/// for 0), and once its output is closed whatever it left running in the
/// group is killed too (`reapProcessGroupOnClose`). Each stream keeps what
/// `stdout` and `stderr` say.
pub(crate) async fn run_command(
    mut command: Command,
    timeout_ms: u64,
    stdout: Keep,
    stderr: Keep,
) -> CommandRun {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .process_group(0);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => return CommandRun::NotStarted(err),
    };
    let group = child.id();
    let stdout = tokio::spawn(read_stream(child.stdout.take().map(Pipe::from), stdout));
    let stderr = tokio::spawn(read_stream(child.stderr.take().map(Pipe::from), stderr));
    // Ended: exited, and both streams closed (Node's "close").
    let closed = async move {
        let status = child.wait().await.ok();
        (
            status,
            stdout.await.unwrap_or_default(),
            stderr.await.unwrap_or_default(),
        )
    };
    tokio::pin!(closed);
    let mut timed_out = false;
    let (status, stdout, stderr) = if timeout_ms == 0 {
        closed.await
    } else {
        tokio::select! {
            ended = &mut closed => ended,
            () = tokio::time::sleep(Duration::from_millis(timeout_ms)) => {
                timed_out = true;
                kill_process_group(group).await;
                closed.await
            }
        }
    };
    kill_process_group(group).await;
    CommandRun::Ended {
        stdout,
        stderr,
        exit_code: status.and_then(|status| status.code()),
        killed: timed_out || status.and_then(|status| status.signal()) == Some(9),
    }
}

/// Node's message for a command that could not start: `spawn <program>
/// <errno>`, with the errno names of the two ways a missing or unusable
/// program fails; any other failure is described in the system's words.
fn spawn_error(program: &str, err: &std::io::Error) -> String {
    let reason = match err.kind() {
        std::io::ErrorKind::NotFound => "ENOENT".to_string(),
        std::io::ErrorKind::PermissionDenied => "EACCES".to_string(),
        _ => err.to_string(),
    };
    format!("spawn {program} {reason}")
}

/// Reads `pipe` to its end, keeping what `keep` says.
async fn read_stream(mut pipe: Option<Pipe>, keep: Keep) -> Captured {
    let mut kept = Vec::new();
    let mut total = 0usize;
    let mut chunk = [0u8; 8_192];
    while let Some(read) = read_chunk(&mut pipe, &mut chunk).await {
        total += read;
        match keep {
            Keep::Head(max) => {
                let room = max.saturating_sub(kept.len());
                kept.extend_from_slice(&chunk[..read.min(room)]);
            }
            Keep::Tail(max) => {
                kept.extend_from_slice(&chunk[..read]);
                if kept.len() > 2 * max {
                    kept.drain(..kept.len() - max);
                }
            }
        }
    }
    if let Keep::Tail(max) = keep {
        kept.drain(..kept.len().saturating_sub(max));
    }
    Captured {
        text: String::from_utf8_lossy(&kept).into_owned(),
        truncated: total > kept.len(),
    }
}

/// The next bytes `pipe` gives, into `chunk`: `None` once it has ended or
/// failed. (A command's pipes are always there: `run_command` asks for both.)
async fn read_chunk(pipe: &mut Option<Pipe>, chunk: &mut [u8]) -> Option<usize> {
    let read = pipe.as_mut()?.0.read(chunk).await.ok()?;
    (read > 0).then_some(read)
}

/// How a step's exit code reads in its result: the number, or `?` when a
/// signal ended it (Node's `code ?? "?"`).
fn exit_code_text(exit_code: Option<i32>) -> String {
    match exit_code {
        Some(code) => code.to_string(),
        None => "?".to_string(),
    }
}

/// A kubectl step's output, as Node's `formatKubectlOutput`
/// (KubectlExecutor.ts): `[stdout]` then `[stderr]`. stderr (its end, where
/// kubectl's error is) is never cut to make room; stdout gets what is left
/// of `MAX_KUBECTL_OUTPUT_BYTES` and says so when it was cut. Node also
/// marks stdout the capture cut; the capture keeps more than stdout's room
/// here, so such stdout is always cut here too.
fn format_kubectl_output(stdout: &str, stderr: &str, stderr_truncated: bool) -> String {
    let mut sections = Vec::new();
    let stderr_section = (!stderr.is_empty()).then(|| {
        let marker = if stderr_truncated {
            "... [earlier stderr truncated]\n"
        } else {
            ""
        };
        format!("[stderr]\n{marker}{stderr}")
    });
    if !stdout.is_empty() {
        let room = MAX_KUBECTL_OUTPUT_BYTES
            - stderr_section
                .as_ref()
                .map_or(0, |section| section.len() + 1)
            - "[stdout]\n".len();
        let section = match stdout.as_bytes().get(..room) {
            Some(head) if head.len() < stdout.len() => {
                let kept = String::from_utf8_lossy(head);
                let follows = if stderr_section.is_some() {
                    "; stderr follows"
                } else {
                    ""
                };
                format!(
                    "[stdout]\n{kept}\n... [output truncated: stdout cut at {} bytes{follows}]",
                    kept.len()
                )
            }
            _ => format!("[stdout]\n{stdout}"),
        };
        sections.push(section);
    }
    sections.extend(stderr_section);
    sections.join("\n")
}

/// kubectl's reason for a failure, as Node's `lastStderrLine`: the last
/// stderr line with anything on it, trimmed, cut at 500 characters.
fn last_stderr_line(stderr: &str) -> String {
    let last = stderr
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or_default();
    if last.chars().count() > 500 {
        format!("{}...", last.chars().take(500).collect::<String>())
    } else {
        last.to_string()
    }
}

/// Why a kubectl step was killed, as Node's `describeKill`: with no output
/// at all, the API server it was trying to reach (the credential's, named
/// by `api_server`, or the in-cluster one) is most likely out of reach.
fn describe_kubectl_kill(
    timeout_in_ms: u64,
    produced_output: bool,
    api_server: Option<&str>,
) -> String {
    let killed = format!("Killed (timeout {timeout_in_ms}ms)");
    if produced_output {
        return killed;
    }
    let target = match api_server {
        Some(api_server) => format!("the Kubernetes API server at {api_server}"),
        None => "the in-cluster Kubernetes API server".to_string(),
    };
    format!("{killed}: kubectl produced no output at all, so {target} is probably unreachable from this Runner. Check the API server address, the network path from the Runner (firewall, egress policy, proxy settings) and the CA certificate.")
}

/// A kubectl command's or a kubectl script's private directory, in the
/// Runner's kubeconfig directory in `temp_dir` (Node's
/// `createKubeconfigDir`): its kubeconfig (`config`, readable by the
/// Runner's user alone), an empty HOME and, beside it, the cache kubectl
/// makes; removed with everything in it when the step is done. Returns it
/// and where its kubeconfig is.
fn private_kubeconfig_dir(
    temp_dir: &Path,
    kubeconfig: &str,
) -> std::io::Result<(PrivateDir, PathBuf)> {
    let dir = step_dir(temp_dir, &KUBECONFIG_DIRS)?;
    let config = dir.write_file("config", kubeconfig, 0o600)?;
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(dir.path().join("home"))?;
    Ok((dir, config))
}

/// SIGKILLs every process of the group `group` leads, as Node's
/// `process.kill(-pid, "SIGKILL")`. Sent with bash's own `kill`: the Runner
/// runs no unsafe code to signal a group itself, and bash is what a step
/// runs anyway. A group that is already gone is no error.
async fn kill_process_group(group: Option<u32>) {
    let Some(group) = group else { return };
    let _ = Command::new("bash")
        .arg("-c")
        .arg("kill -s KILL -- \"-$1\" 2>/dev/null")
        .arg("bash")
        .arg(group.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

/// The environment variables holding the Runner's own credentials, besides
/// the key it presents: the key it was started with and Node's
/// `RUNNER_OWN_ENVIRONMENT_NAMES` (Runner/Utils/RunnerCredentialRedaction.ts).
const RUNNER_OWN_CREDENTIAL_NAMES: &[&str] = &[
    "ONEUPTIME_RUNNER_KEY",
    "ONEUPTIME_INGESTION_KEY",
    "ONEUPTIME_SECRET",
];

/// Node's `redactJobResult` then `redactRunnerCredentialsFromResult`
/// (Runner/Services/RunbookExecutor.ts), on one text of a step's result.
fn hide_step_secrets(text: &str, secret_values: &[String], credentials: &[String]) -> String {
    redact_runner_own_credentials(&redact_secret_values(text, secret_values), credentials)
}

/// Step execution context passed to `RunnerStepExecutor`.
pub struct RunnerStepExecutor {
    /// Runner config (posture, allowlists, mode flags).
    pub config: RunnerConfig,
    /// Runner's own key for Runner-side redaction.
    pub runner_key: String,
    /// Dynamically registered Runner key (set after legacy kubernetes-agent registration).
    dynamic_runner_key: RwLock<Option<String>>,
    /// JavaScript step evaluator.
    pub js_evaluator: Arc<dyn JsStepEvaluator>,
    /// SSH transport.
    pub ssh_transport: Arc<dyn SshTransport>,
    /// Optional kubectl binary path override (defaults to `"kubectl"`).
    pub kubectl_binary: String,
    /// Where the pod's ServiceAccount is mounted (defaults to
    /// `SERVICE_ACCOUNT_DIR`), for the Kubernetes agent's in-cluster Runner.
    pub service_account_dir: PathBuf,
    /// The temporary directory a kubectl step's private directory is made
    /// in (defaults to the Runner's, `config.temp_dir`).
    pub work_dir: Option<PathBuf>,
    /// Optional base environment override for Bash steps (defaults to process env).
    pub base_env_override: Option<BTreeMap<String, String>>,
    /// Addresses an MCP call's requests reach whatever the egress check
    /// says of them: a test's own server. None in production, where the
    /// check is Node's (`allowPrivateNetwork` decides private networks).
    pub mcp_egress_allowlist: Vec<AllowlistEntry>,
    /// What OneUptime last told the Runner (its grants, whether it is
    /// global), shared with the loop that hears it.
    pub standing: Arc<RunnerStanding>,
    /// The certificates the Runner's own HTTPS clients trust (see
    /// [`RunnerConfig::trust_roots`]).
    pub trust_roots: TrustRoots,
}

/// The Runner's key, and the environment a Bash step is handed, are secrets:
/// neither is printed.
impl fmt::Debug for RunnerStepExecutor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunnerStepExecutor")
            .field("config", &self.config)
            .field("kubectl_binary", &self.kubectl_binary)
            .field("service_account_dir", &self.service_account_dir)
            .field("work_dir", &self.work_dir)
            .field("mcp_egress_allowlist", &self.mcp_egress_allowlist)
            .field("standing", &self.standing)
            .finish_non_exhaustive()
    }
}

impl RunnerStepExecutor {
    /// Creates a production step executor from `config` and `runner_key`.
    pub fn new(config: RunnerConfig, runner_key: impl Into<String>) -> Self {
        let (trust_roots, warning) = config.trust_roots();
        if let Some(warning) = warning {
            tracing::warn!("{warning}");
        }
        Self {
            js_evaluator: Arc::new(RunnerJsStepEvaluator::new(trust_roots.clone())),
            trust_roots,
            standing: Arc::new(RunnerStanding::new(&config)),
            ssh_transport: Arc::new(SystemSshTransport {
                work_dir: Some(config.temp_dir.clone()),
                ..SystemSshTransport::default()
            }),
            config,
            runner_key: runner_key.into(),
            dynamic_runner_key: RwLock::new(None),
            kubectl_binary: "kubectl".to_string(),
            service_account_dir: PathBuf::from(SERVICE_ACCOUNT_DIR),
            work_dir: None,
            base_env_override: None,
            mcp_egress_allowlist: Vec::new(),
        }
    }

    /// Updates the Runner's active key for output redaction (used after legacy
    /// kubernetes-agent registration issues a rotated `runnerKey`).
    pub fn set_runner_key(&self, key: impl Into<String>) {
        *self.dynamic_runner_key.write() = Some(key.into());
    }

    /// Where a kubectl step's private directory is made.
    fn temp_dir(&self) -> PathBuf {
        self.work_dir
            .clone()
            .unwrap_or_else(|| self.config.temp_dir.clone())
    }

    /// Why this Runner refuses `job` without running it, in Node's words and
    /// order (`prepareStep`, RunbookExecutor.ts), whatever the server sent:
    /// the Kubernetes agent's in-cluster Runner runs kubectl only
    /// (`KubernetesAgentMode`); a Global Runner runs only a runbook's own
    /// JavaScript steps, never with a credential (`GlobalRunnerMode`); an AI
    /// command is checked again here (`ai_command_refusal`); no Runner runs a
    /// step type the server runs itself.
    fn refusal(&self, job: &ClaimedRunnerJob) -> Option<String> {
        let step_type = step_type_name(job.step_type);
        if self.config.is_kubernetes_agent_mode && job.step_type != RunbookStepType::Kubectl {
            return Some(format!(
                "This Runner is the Kubernetes agent's in-cluster Runner: it only runs policy-tiered kubectl for OneUptime AI and never {step_type} steps. Bash and SSH commands need a Runner installed on a host (Runbooks > Runners)."
            ));
        }
        if self.standing.is_global_runner() {
            if !job.step_type.is_global_runner_allowed() {
                return Some(format!(
                    "This is a global Runner: it runs JavaScript steps for every project, in a sandbox, and never {step_type} steps. Pick one of your own Runners for this step (Runbooks > Runners)."
                ));
            }
            if job.origin != RunnerJobOrigin::Runbook {
                return Some("This is a global Runner: it runs a runbook's own steps only, never commands composed by OneUptime AI.".to_string());
            }
            if job
                .credential
                .as_ref()
                .is_some_and(|credential| !credential.is_null())
            {
                return Some("This is a global Runner: it is never handed a credential. Pick one of your own Runners for a step that needs one (Runbooks > Runners).".to_string());
            }
        }
        if job.origin.is_ai_origin() {
            if let Some(refusal) = self.ai_command_refusal(job, &step_type) {
                return Some(refusal);
            }
        }
        if let Some(refusal) = missing_part_refusal(job, &step_type) {
            return Some(refusal);
        }
        (!job.step_type.is_runner_side()).then(|| format!("Unsupported step type: {step_type}"))
    }

    /// Node's defence in depth for a command OneUptime AI composed
    /// (`prepareStep`): this host's own refusal of AI commands, an
    /// investigation that is anything but kubectl, a step type AI may not
    /// use, an SSH job that carries a script, and the command denylist, all
    /// checked here, where no server can skip them.
    fn ai_command_refusal(&self, job: &ClaimedRunnerJob, step_type: &str) -> Option<String> {
        if !self.standing.capabilities().can_run_ai_commands {
            return Some(
                "This Runner does not accept AI-composed commands (disabled locally or by the dashboard).".to_string(),
            );
        }
        if job.origin == RunnerJobOrigin::AiInvestigation
            && job.step_type != RunbookStepType::Kubectl
        {
            return Some(format!(
                "AI investigation jobs may only run read-only kubectl, not {step_type}."
            ));
        }
        let command = match job.step_type {
            RunbookStepType::Kubectl => return None,
            RunbookStepType::Bash => job.script.clone(),
            RunbookStepType::Ssh if ssh_script(&job.payload).is_some() => {
                return Some("AI-composed SSH jobs carry a command, never a script.".to_string());
            }
            RunbookStepType::Ssh => ssh_command_to_run(&job.payload),
            _ => {
                return Some(format!(
                    "AI-composed jobs may not use step type {step_type}."
                ));
            }
        };
        CommandPolicy::get_deny_reason(&command)
            .map(|deny| format!("Refused by the Runner's command policy: {deny}."))
    }

    /// Executes a claimed job and guarantees Runner-side secret redaction of output & error.
    pub fn execute<'a>(&'a self, job: &'a ClaimedRunnerJob) -> BoxedFuture<'a, RunnerJobResult> {
        Box::pin(self.execute_job(job))
    }

    async fn execute_job(&self, job: &ClaimedRunnerJob) -> RunnerJobResult {
        if let Some(refusal) = self.refusal(job) {
            return RunnerJobResult {
                success: false,
                output: String::new(),
                exit_code: None,
                error_message: Some(refusal),
            };
        }

        let mut raw = match job.step_type {
            RunbookStepType::Bash => self.execute_bash(job).await,
            RunbookStepType::JavaScript => self.execute_javascript(job).await,
            RunbookStepType::Ssh => self.execute_ssh(job).await,
            RunbookStepType::McpProxy => self.execute_mcp_proxy(job).await,
            RunbookStepType::Kubernetes => self.execute_kubernetes(job).await,
            // `refusal` leaves only runner-side step types; the rest run kubectl.
            _ => self.execute_kubectl(job).await,
        };

        // Runner-side pass of the double-redaction invariant, as Node's
        // RunbookExecutor does it: the secret runbook variables the job was
        // handed (redactJobResult), then the Runner's own credentials
        // (redactRunnerCredentialsFromResult): the key it presents and the
        // ones it was started with (RunnerCredentialRedaction).
        let credentials = self.own_credentials(&self.base_environment());
        raw.output = hide_step_secrets(&raw.output, &job.secret_values, &credentials);
        raw.error_message = raw
            .error_message
            .as_deref()
            .map(|message| hide_step_secrets(message, &job.secret_values, &credentials));
        raw
    }

    /// The environment a step's command starts from: the override, or the
    /// Runner's own process environment.
    fn base_environment(&self) -> BTreeMap<String, String> {
        match &self.base_env_override {
            Some(env) => env.clone(),
            None => lossy_environment(std::env::vars_os().collect()),
        }
    }

    /// Node's `runBash` (Runner/Utils/RunBash.ts): the script runs with
    /// bash in its own process group, without the Runner's own settings;
    /// its stdout and stderr are kept apart, each to `MAX_BASH_OUTPUT_BYTES`,
    /// and reported as `[stdout]` then `[stderr]`; at its timeout (none for
    /// 0) the whole group is killed.
    async fn execute_bash(&self, job: &ClaimedRunnerJob) -> RunnerJobResult {
        self.run_bash_script(job, &job.script, None).await
    }

    /// A Kubernetes step, as Node's `prepareStep` routes one: its kubectl
    /// script run as a Bash step is (`KubectlScriptExecutor`), with
    /// KUBECONFIG pointing at the kubeconfig the server sent, written to a
    /// private file of the step's own, or with this Runner's own access when
    /// it sent none; a credential that is no kubeconfig is refused rather
    /// than ignored. A step written as a Kubernetes API action, a restart or
    /// a scale, is the one PATCH Node's `KubernetesExecutor` sends, on the
    /// credential the server resolved for it.
    async fn execute_kubernetes(&self, job: &ClaimedRunnerJob) -> RunnerJobResult {
        let failure = |message: String| RunnerJobResult {
            success: false,
            output: String::new(),
            exit_code: None,
            error_message: Some(message),
        };
        let Some(script) = kubernetes_script(&job.payload) else {
            // `refusal` saw to it that an action came with its credential.
            let credential = job.credential.as_ref().unwrap_or(&Value::Null);
            return crate::kubernetes_action::execute(
                &job.payload,
                credential,
                job.timeout_in_ms,
                &self.base_environment(),
                &self.trust_roots,
            )
            .await;
        };
        let credential = job
            .credential
            .as_ref()
            .filter(|credential| !credential.is_null());
        let kubeconfig = kubeconfig_from_credential(credential);
        if kubeconfig.trim().is_empty() {
            if credential.is_some() {
                return failure(
                    "This kubectl step was handed a credential that is not a kubeconfig, so it was not run."
                        .to_string(),
                );
            }
            return self.run_bash_script(job, script, None).await;
        }
        match private_kubeconfig_dir(&self.temp_dir(), kubeconfig) {
            Ok((_dir, path)) => self.run_bash_script(job, script, Some(&path)).await,
            Err(err) => failure(format!(
                "Could not prepare the kubeconfig for this step: {err}"
            )),
        }
    }

    /// `script` run with bash as Node's `runBash` runs a step's, in the
    /// step's environment (`getBashEnvironment`), and with KUBECONFIG set
    /// to `kubeconfig` when given.
    async fn run_bash_script(
        &self,
        job: &ClaimedRunnerJob,
        script: &str,
        kubeconfig: Option<&Path>,
    ) -> RunnerJobResult {
        let base_env = self.base_environment();
        let mut clean_env = without_runner_own_environment(&base_env);

        // Inject runbook inputs strictly as `ONEUPTIME_INPUT_*` / `ONEUPTIME_INPUTS` / `ONEUPTIME_TRIGGER`
        // — NEVER interpolated into script text. A job sent without inputs
        // (one outside a run, such as an AI command) gets none of them, as
        // Node's `getBashEnvironment`.
        if !job.inputs.is_null() {
            let empty_map = Map::new();
            let inputs_map = job.inputs.as_object().unwrap_or(&empty_map);
            clean_env.extend(build_runbook_input_env(inputs_map, job.trigger.as_deref()));
        }
        if let Some(kubeconfig) = kubeconfig {
            clean_env.insert(
                "KUBECONFIG".to_string(),
                kubeconfig.to_string_lossy().into_owned(),
            );
        }

        let mut command = Command::new("bash");
        command.arg("-c").arg(script).env_clear().envs(clean_env);

        let (stdout, stderr, exit_code, killed) = match run_command(
            command,
            job.timeout_in_ms,
            Keep::Head(MAX_BASH_OUTPUT_BYTES),
            Keep::Head(MAX_BASH_OUTPUT_BYTES),
        )
        .await
        {
            CommandRun::NotStarted(err) => {
                return RunnerJobResult {
                    success: false,
                    output: String::new(),
                    exit_code: None,
                    error_message: Some(spawn_error("bash", &err)),
                };
            }
            CommandRun::Ended {
                stdout,
                stderr,
                exit_code,
                killed,
            } => (stdout.text, stderr.text, exit_code, killed),
        };
        let output = truncate_bytes(
            &[("[stdout]", stdout), ("[stderr]", stderr)]
                .iter()
                .filter(|(_, text)| !text.is_empty())
                .map(|(header, text)| format!("{header}\n{text}"))
                .collect::<Vec<_>>()
                .join("\n"),
            MAX_BASH_OUTPUT_BYTES,
        );
        if killed {
            return RunnerJobResult {
                success: false,
                output,
                exit_code: None,
                error_message: Some(format!("Killed (timeout {}ms)", job.timeout_in_ms)),
            };
        }
        let success = exit_code == Some(0);
        RunnerJobResult {
            success,
            output,
            exit_code,
            error_message: (!success).then(|| format!("Exit code {}", exit_code_text(exit_code))),
        }
    }

    async fn execute_javascript(&self, job: &ClaimedRunnerJob) -> RunnerJobResult {
        // Node's `getRunbookInputArgs`, for a job sent with inputs.
        let args = if job.inputs.is_null() {
            json!({})
        } else {
            json!({
                "inputs": if job.inputs.is_object() { job.inputs.clone() } else { json!({}) },
                "trigger": job.trigger,
            })
        };
        let timeout = Duration::from_millis(job.timeout_in_ms.max(1_000));
        self.js_evaluator
            .evaluate(
                &job.script,
                &args,
                self.standing.is_global_runner(),
                timeout,
            )
            .await
    }

    /// Node's kubectl run (`KubectlExecutor.execute` and `spawnKubectl`,
    /// Runner/Services/KubectlExecutor.ts): an argv of strings only, checked
    /// before kubectl starts and never handed to a shell; the cluster the
    /// job's credential names, or for the Kubernetes agent's in-cluster
    /// Runner of that very cluster its pod's ServiceAccount, written out as
    /// a kubeconfig of the step's own; nothing else of this host's (its
    /// kubeconfig, HOME, kuberc or environment); kubectl killed at the
    /// step's timeout (none for 0); its result in Node's words.
    async fn execute_kubectl(&self, job: &ClaimedRunnerJob) -> RunnerJobResult {
        let failure = |message: String| RunnerJobResult {
            success: false,
            output: String::new(),
            exit_code: None,
            error_message: Some(message),
        };
        // A word that is not a string refuses the whole command: dropped,
        // it would change what the command does.
        let args: Option<Vec<String>> = job
            .payload
            .get("args")
            .and_then(Value::as_array)
            .filter(|words| !words.is_empty())
            .and_then(|words| {
                words
                    .iter()
                    .map(|word| word.as_str().map(str::to_string))
                    .collect()
            });
        let Some(args) = args else {
            return failure("Kubectl job arrived without an argv to run.".to_string());
        };

        let base_env = self.base_environment();
        let credential = job
            .credential
            .as_ref()
            .filter(|credential| !credential.is_null());
        let field = |name: &str| js_text(credential.and_then(|credential| credential.get(name)));
        let (api_server_url, token) = (field("apiServerUrl"), field("token"));
        let uses_credential = !api_server_url.is_empty() && !token.is_empty();

        if let Err(err) =
            evaluate_kubectl_argv(&args, job.origin, &self.kubectl_posture(), uses_credential)
        {
            return failure(err.to_string());
        }
        let kubeconfig = if uses_credential {
            let ca = field("caCertificate");
            build_kubeconfig(&api_server_url, &token, Some(ca.as_str()))
        } else if credential.is_some() {
            return failure(
                "The Kubernetes credential is missing an API server URL or token.".to_string(),
            );
        } else {
            match self.own_service_account_kubeconfig(job, &base_env) {
                Ok(kubeconfig) => kubeconfig,
                Err(refusal) => return failure(refusal),
            }
        };
        let (dir, _) = match private_kubeconfig_dir(&self.temp_dir(), &kubeconfig) {
            Ok(written) => written,
            Err(err) => {
                return failure(format!(
                    "{}: {err}",
                    if uses_credential {
                        "Could not prepare the Kubernetes credential"
                    } else {
                        "Could not prepare the in-cluster kubeconfig for kubectl"
                    }
                ));
            }
        };

        // Every API call is bounded well inside the step's time, so kubectl
        // says what went wrong before it is killed.
        let mut final_args = vec![
            "--kubeconfig".to_string(),
            dir.path().join("config").display().to_string(),
        ];
        if !has_long_flag(&args, "request-timeout") {
            final_args.push(format!(
                "--request-timeout={}",
                format_request_timeout(kubectl_request_timeout_ms(job.timeout_in_ms))
            ));
        }
        final_args.extend(args);
        let mut command = Command::new(&self.kubectl_binary);
        command
            .args(&final_args)
            .env_clear()
            .envs(kubectl_environment(&base_env, dir.path(), uses_credential))
            .current_dir(dir.path().join("home"));

        let (stdout, stderr, exit_code, killed) = match run_command(
            command,
            job.timeout_in_ms,
            Keep::Head(MAX_KUBECTL_OUTPUT_BYTES),
            Keep::Tail(KUBECTL_STDERR_MAX_BYTES),
        )
        .await
        {
            CommandRun::NotStarted(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return failure("kubectl is not installed on this Runner. Use the oneuptime/runner image (which bundles kubectl) or install kubectl on the host.".to_string());
            }
            CommandRun::NotStarted(err) => return failure(spawn_error("kubectl", &err)),
            CommandRun::Ended {
                stdout,
                stderr,
                exit_code,
                killed,
            } => (stdout, stderr, exit_code, killed),
        };
        let stdout_text = stdout.text.replace('\0', "\u{FFFD}");
        let stderr_text = stderr.text.replace('\0', "\u{FFFD}");
        let output = format_kubectl_output(&stdout_text, &stderr_text, stderr.truncated);
        if killed {
            let produced_output = !stdout_text.trim().is_empty() || !stderr_text.trim().is_empty();
            let api_server = uses_credential.then(|| describe_api_server(&api_server_url));
            return RunnerJobResult {
                output,
                ..failure(describe_kubectl_kill(
                    job.timeout_in_ms,
                    produced_output,
                    api_server.as_deref(),
                ))
            };
        }
        if exit_code == Some(0) {
            return RunnerJobResult {
                success: true,
                output,
                exit_code,
                error_message: None,
            };
        }
        let reason = last_stderr_line(&stderr_text);
        let message = format!("Exit code {}", exit_code_text(exit_code));
        RunnerJobResult {
            output,
            exit_code,
            ..failure(if reason.is_empty() {
                message
            } else {
                format!("{message}: {reason}")
            })
        }
    }

    /// The posture kubectl is judged by: the configured one, with the pod's
    /// own namespace read from its ServiceAccount when the Runner was not
    /// told it (Node's `KubernetesPosture.getOwnPodNamespace`).
    fn kubectl_posture(&self) -> KubectlPosture {
        let mut posture = self.config.kubectl_posture.clone();
        if posture.runner_pod_namespace.is_none() {
            posture.runner_pod_namespace =
                std::fs::read_to_string(self.service_account_dir.join("namespace"))
                    .ok()
                    .map(|namespace| js_trim(&namespace).to_string())
                    .filter(|namespace| !namespace.is_empty());
        }
        posture
    }

    /// The kubeconfig of a kubectl job that carries no credential: its
    /// pod's own ServiceAccount, which only the Kubernetes agent's
    /// in-cluster Runner of the very cluster the job names may use; or why
    /// not, in Node's words (`KubectlExecutor.execute`,
    /// `getInClusterAccessRefusal`). Any other Runner in a pod would run the
    /// command against whatever cluster that pod lives in.
    fn own_service_account_kubeconfig(
        &self,
        job: &ClaimedRunnerJob,
        base_env: &BTreeMap<String, String>,
    ) -> Result<String, String> {
        let api_server = in_cluster_api_server(base_env)
            .filter(|_| self.service_account_dir.join("token").is_file())
            .filter(|_| self.config.is_kubernetes_agent_mode);
        let Some((host, port)) = api_server else {
            return Err("This kubectl command has no Kubernetes credential, and only the in-cluster Runner installed by the Kubernetes agent chart may run kubectl with its pod's own ServiceAccount — this Runner is not that Runner (or is not running inside a cluster). Install the Kubernetes AI agent in that cluster (it ships with the Kubernetes agent chart: helm upgrade ... --reset-then-reuse-values --set aiAgent.enabled=true), or reach the cluster through a Runner with a Kubernetes credential.".to_string());
        };
        let job_cluster = payload_cluster_identifier(&job.payload);
        let own_cluster = self
            .config
            .cluster_identifier
            .as_deref()
            .map(str::trim)
            .unwrap_or_default();
        let same_cluster = !job_cluster.is_empty()
            && !own_cluster.is_empty()
            && normalize_cluster_identifier(&job_cluster)
                == normalize_cluster_identifier(own_cluster);
        if !same_cluster {
            let named = |cluster: &str| {
                if cluster.is_empty() {
                    "(not specified)".to_string()
                } else {
                    cluster.to_string()
                }
            };
            return Err(format!(
                "Refused by the Runner: this kubectl command targets cluster \"{}\" but this Runner is the Kubernetes agent of cluster \"{}\" and only runs credential-less kubectl for its own cluster. Check that this Runner was installed in that cluster (its ONEUPTIME_KUBERNETES_CLUSTER_NAME must match the cluster's identifier), or upgrade the Kubernetes agent chart so the Kubernetes AI agent replaces it.",
                named(&job_cluster),
                named(&normalize_cluster_identifier(own_cluster)),
            ));
        }
        let ca = self.service_account_dir.join("ca.crt");
        if !ca.is_file() {
            return Err(format!(
                "Refused by the Runner: this kubectl command must run with the pod's own ServiceAccount, but {} is not mounted in this pod. Make sure the pod's ServiceAccount token is mounted (automountServiceAccountToken must not be false on the pod or its ServiceAccount).",
                ca.display()
            ));
        }
        Ok(build_in_cluster_kubeconfig(
            &format_in_cluster_server_url(&host, &port),
            &self.service_account_dir,
            self.kubectl_posture().runner_pod_namespace.as_deref(),
        ))
    }

    /// Node's `SSHExecutor.execute`: the machine, the user, the port, the
    /// key and the host keys all come from the step's credential, never from
    /// its instructions; a script runs with bash there, quoted once and whole.
    async fn execute_ssh(&self, job: &ClaimedRunnerJob) -> RunnerJobResult {
        let failure = |message: &str| RunnerJobResult {
            success: false,
            output: String::new(),
            exit_code: None,
            error_message: Some(message.to_string()),
        };
        // `refusal` lets no SSH job through without its credential.
        let credential = job.credential.as_ref().unwrap_or(&Value::Null);
        let text = |name: &str| js_text(credential.get(name));
        let (hostname, username) = (text("hostname"), text("username"));
        if hostname.is_empty() || username.is_empty() {
            return failure("SSH credential is missing a hostname or username.");
        }
        let command = ssh_command_to_run(&job.payload);
        if command.is_empty() {
            return failure("SSH step has no script to run.");
        }
        let secret = |name: &str| Some(text(name)).filter(|value| !value.is_empty());
        let (private_key, password) = (secret("privateKey"), secret("password"));
        if private_key.is_none() && password.is_none() {
            return failure("SSH credential has neither a private key nor a password.");
        }
        let Some(port) = ssh_port(credential.get("port")) else {
            return failure("The SSH credential's port is not a port number (1 to 65535).");
        };
        let sign_in = SshSignIn {
            hostname,
            port,
            username,
            command,
            private_key,
            passphrase: secret("passphrase"),
            password,
            pinned_host_keys: read_pinned_ssh_host_keys(credential.get("hostKeys")),
            timeout: Duration::from_millis(job.timeout_in_ms),
        };
        match self.ssh_transport.run_ssh(&sign_in).await {
            Ok(run) => {
                let mut output = truncate_bytes(&run.output, MAX_BASH_OUTPUT_BYTES);
                // A step that names no host key says which one it signed in to.
                if let Some(presented) = run
                    .presented_host_key
                    .filter(|_| sign_in.pinned_host_keys.is_empty())
                {
                    if !output.is_empty() {
                        output.push('\n');
                    }
                    output.push_str(&unchecked_host_key_note(&presented));
                }
                let success = run.exit_code == 0;
                RunnerJobResult {
                    success,
                    output,
                    exit_code: Some(run.exit_code),
                    error_message: (!success)
                        .then(|| format!("Command exited with code {}.", run.exit_code)),
                }
            }
            Err(failed) => RunnerJobResult {
                success: false,
                output: truncate_bytes(&failed.output, MAX_BASH_OUTPUT_BYTES),
                exit_code: None,
                error_message: Some(failed.message),
            },
        }
    }

    /// Node's `McpProxyExecutor.execute`: the framed MCP call the job
    /// carries, answered with Node's response envelope.
    async fn execute_mcp_proxy(&self, job: &ClaimedRunnerJob) -> RunnerJobResult {
        let base_env = self.base_environment();
        let own_credentials = self.own_credentials(&base_env);
        let context = crate::mcp_proxy::ProxyContext {
            base_env: &base_env,
            own_credentials: &own_credentials,
            stdio_allowlist: &self.config.mcp_stdio_allowlist,
            temp_dir: &self.config.temp_dir,
            egress_allowlist: &self.mcp_egress_allowlist,
            trust_roots: &self.trust_roots,
        };
        crate::mcp_proxy::execute(
            &job.payload,
            job.credential.as_ref(),
            job.timeout_in_ms,
            &context,
        )
        .await
    }

    /// The Runner's own credentials: the key it presents, any dynamically
    /// registered key or ingestion key, and the ones it was started with
    /// (RunnerCredentialRedaction).
    fn own_credentials(&self, base: &BTreeMap<String, String>) -> Vec<String> {
        let dynamic_key = self.dynamic_runner_key.read().clone();
        std::iter::once(self.runner_key.clone())
            .chain(dynamic_key)
            .chain(self.config.ingestion_key.clone())
            .chain(
                RUNNER_OWN_CREDENTIAL_NAMES
                    .iter()
                    .filter_map(|name| base.get(*name).cloned()),
            )
            .filter(|secret| !secret.is_empty())
            .collect()
    }
}

/// Why a job whose step lacks a part it needs is refused before any
/// executor sees it, in Node's words (`prepareStep`): an MCP call or a
/// kubectl step without its instructions, and an SSH step or a Kubernetes
/// step that is no kubectl script, which act on another system, without
/// their instructions or the credential the server resolved for them. A
/// missing credential means the server declined to hand one over: a
/// refusal, never a reason to sign in some other way.
fn missing_part_refusal(job: &ClaimedRunnerJob, step_type: &str) -> Option<String> {
    let has_payload = !job.payload.is_null();
    let has_credential = job
        .credential
        .as_ref()
        .is_some_and(|credential| !credential.is_null());
    let acts_with_credential = match job.step_type {
        RunbookStepType::McpProxy if !has_payload => {
            return Some("MCP proxy job arrived without its request payload.".to_string());
        }
        RunbookStepType::Kubectl if !has_payload => {
            return Some("Kubectl step arrived without its instructions.".to_string());
        }
        RunbookStepType::Ssh => true,
        RunbookStepType::Kubernetes => kubernetes_script(&job.payload).is_none(),
        _ => false,
    };
    (acts_with_credential && !(has_payload && has_credential)).then(|| {
        format!(
            "{step_type} step arrived without its {}.",
            if has_payload {
                "credential"
            } else {
                "instructions"
            }
        )
    })
}

/// A step type as a job names it (`Bash`, `SSH`, ...).
fn step_type_name(step_type: RunbookStepType) -> String {
    serde_json::to_value(step_type)
        .ok()
        .as_ref()
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string()
}

/// A Kubernetes step's kubectl script (`payload.script`), when it has one
/// that is not blank.
fn kubernetes_script(payload: &Value) -> Option<&str> {
    ssh_script(payload)
}

/// Node's `getKubeconfigFromCredential`: the kubeconfig a credential of
/// type `Kubeconfig` carries, else nothing (the Runner's own access).
fn kubeconfig_from_credential(credential: Option<&Value>) -> &str {
    credential
        .filter(|credential| {
            credential.get("credentialType").and_then(Value::as_str) == Some("Kubeconfig")
        })
        .and_then(|credential| credential.get("kubeconfig"))
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// An SSH step's script (`payload.script`), when it has one that is not blank.
fn ssh_script(payload: &Value) -> Option<&str> {
    payload
        .get("script")
        .and_then(Value::as_str)
        .filter(|script| !script.trim().is_empty())
}

/// Node's `shellQuote` (Common/Types/Runbook/ShellWord.ts): a word of plain
/// characters as it is, anything else in single quotes.
pub(crate) fn shell_quote(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '/');
    if !word.is_empty() && word.chars().all(plain) {
        return word.to_string();
    }
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// What an SSH step runs on its machine, as Node's `getSshCommandToRun`
/// (SSHExecutor.ts): a script with bash, quoted once and whole; otherwise
/// the command as it was written (`String(payload.command || "")`).
fn ssh_command_to_run(payload: &Value) -> String {
    match ssh_script(payload) {
        Some(script) => format!("bash -c {}", shell_quote(script)),
        None => js_text(payload.get("command")),
    }
}

/// A value of a job as Node's `String(value || "")` reads it, for the text a
/// step is handed: nothing for a falsy value, a number or `true` as written.
/// A list or an object is no text a step takes, and reads as nothing.
fn js_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) if number.as_f64() != Some(0.0) => number.to_string(),
        Some(Value::Bool(true)) => "true".to_string(),
        _ => String::new(),
    }
}

/// An SSH credential's port, as Node's `Number(credential.port || 22)`:
/// 22 when it has none; `None` when what it has is no port.
fn ssh_port(value: Option<&Value>) -> Option<u16> {
    let text = js_text(value);
    if text.is_empty() {
        return Some(22);
    }
    text.trim().parse::<u16>().ok().filter(|port| *port > 0)
}

/// `text` cut to at most `max_bytes` bytes of UTF-8, with a line that says it
/// was cut, as Node's `truncateToBytes` (Runner/Utils/OutputTruncation.ts):
/// a character the cut splits is kept as U+FFFD, as Node decodes it.
pub fn truncate_bytes(text: &str, max_bytes: usize) -> String {
    match text.as_bytes().get(..max_bytes) {
        Some(kept) if kept.len() < text.len() => {
            format!("{}\n... [output truncated]", String::from_utf8_lossy(kept))
        }
        _ => text.to_string(),
    }
}

// ============================================================================
// Running a Claimed Job: Start, Lease Renewal and Result Delivery
// ============================================================================

/// Node's `JOB_LEASE_MS` (RunbookExecutor.ts): how long after the server last
/// confirmed a job the Runner still counts it as its own.
pub const JOB_LEASE_MS: u64 = 30_000;

/// The result of a step the Runner did not start because the server said the
/// job is no longer its own (Node's `NOT_RUN_LEASE_LOST_MESSAGE`).
pub const NOT_RUN_LEASE_LOST_MESSAGE: &str = "The Runner did not run this step: when it was about to start it, the server answered that the job is no longer this Runner's (its lease lapsed and it was timed out, or it already ended).";

/// The result of a step the Runner did not start because the server said to
/// stop, followed by `: <reason>` (Node's `NOT_RUN_STOPPED_MESSAGE`).
pub const NOT_RUN_STOPPED_MESSAGE: &str =
    "The Runner did not run this step: when it was about to start it, OneUptime said to stop";

/// What the Runner knows of its lease on a job, as Node's `JobLease`.
#[derive(Debug)]
struct JobLease {
    /// Until when the server's last answer keeps the job this Runner's.
    confirmed_until: Instant,
    /// The server said the job is no longer this Runner's.
    is_lost: bool,
    /// The server said to stop (the first reason it gave).
    stop_reason: Option<String>,
}

impl JobLease {
    fn starting_now() -> Self {
        Self {
            confirmed_until: Instant::now() + Duration::from_millis(JOB_LEASE_MS),
            is_lost: false,
            stop_reason: None,
        }
    }

    /// Records the answer to a job heartbeat sent at `sent_at`, as Node's
    /// `noteStop`, `renewLease` and `markLeaseLost`: an answered heartbeat
    /// keeps the job the Runner's for another `JOB_LEASE_MS` from then.
    fn note(&mut self, outcome: JobHeartbeatOutcome, sent_at: Instant) {
        match outcome {
            JobHeartbeatOutcome::LeaseLost => {
                self.is_lost = true;
                return;
            }
            JobHeartbeatOutcome::Stop(reason) => {
                self.stop_reason.get_or_insert(reason);
            }
            JobHeartbeatOutcome::Renewed => {}
        }
        self.confirmed_until = self
            .confirmed_until
            .max(sent_at + Duration::from_millis(JOB_LEASE_MS));
    }

    /// Whether the job is still the Runner's after waiting `delay`.
    fn holds_after(&self, delay: Duration) -> bool {
        !self.is_lost
            && Instant::now()
                .checked_add(delay)
                .is_some_and(|next_attempt| next_attempt < self.confirmed_until)
    }
}

/// Tells the server a step is starting (Node's `markStepStarting`, 5s
/// timeout); returns why the step must not run, if the server's answers say
/// so. A heartbeat that goes unanswered does not keep the step from running:
/// the server may only be slow.
async fn mark_step_starting(
    client: &RunnerIngestClient,
    job_id: Uuid,
    lease: &Mutex<JobLease>,
) -> Option<String> {
    let sent_at = Instant::now();
    match client
        .heartbeat_job(
            job_id,
            Duration::from_millis(PRE_SPAWN_HEARTBEAT_TIMEOUT_MS),
        )
        .await
    {
        Ok(JobHeartbeatOutcome::LeaseLost) => {
            lease.lock().is_lost = true;
            return Some(NOT_RUN_LEASE_LOST_MESSAGE.to_string());
        }
        Ok(outcome) => lease.lock().note(outcome, sent_at),
        Err(_) => {}
    }
    lease
        .lock()
        .stop_reason
        .as_ref()
        .map(|reason| format!("{NOT_RUN_STOPPED_MESSAGE}: {reason}"))
}

/// Renews the lease every `every` while the step runs and its result is
/// delivered, as Node's `renewLeaseInBackground` interval: each heartbeat is
/// sent on its own, so a slow answer never holds up the next or the step,
/// and none is sent once the job is lost. A stop the server asks for once
/// the step has started is noted, never acted on: the step is left to
/// finish and its result is reported.
async fn renew_lease_in_background(
    client: RunnerIngestClient,
    job_id: Uuid,
    every: Duration,
    lease: Arc<Mutex<JobLease>>,
) {
    let mut ticker = tokio::time::interval(every.max(Duration::from_millis(1)));
    ticker.tick().await;
    loop {
        ticker.tick().await;
        if lease.lock().is_lost {
            return;
        }
        let client = client.clone();
        let lease = lease.clone();
        tokio::spawn(async move {
            let sent_at = Instant::now();
            if let Ok(outcome) = client.heartbeat_job(job_id, Duration::from_secs(30)).await {
                lease.lock().note(outcome, sent_at);
            }
        });
    }
}

/// Runs a claimed job's step unless it is refused or not the Runner's to
/// run (Node's `runStep`).
async fn run_step(
    client: &RunnerIngestClient,
    executor: &RunnerStepExecutor,
    job: &ClaimedRunnerJob,
    lease: &Mutex<JobLease>,
) -> RunnerJobResult {
    // A step this Runner refuses is reported without asking the server,
    // as Node's `prepareStep` refuses before `markStepStarting`.
    let not_run = match executor.refusal(job) {
        Some(refusal) => Some(refusal),
        None => mark_step_starting(client, job.job_id, lease).await,
    };
    match not_run {
        Some(message) => RunnerJobResult {
            success: false,
            output: String::new(),
            exit_code: None,
            error_message: Some(message),
        },
        None => executor.execute(job).await,
    }
}

/// Runs a claimed job as Node's `Executor.executeAndReport` does: refuses
/// it or tells the server it is starting (`run_step`), runs it to the end
/// while the lease is renewed beside it (`renew_lease_in_background`), and
/// delivers its double-redacted result while the lease holds
/// (`deliver_job_result`). `Ok(false)`: the server did not take the result.
pub fn run_claimed_job_lifecycle<'a>(
    client: &'a RunnerIngestClient,
    executor: &'a RunnerStepExecutor,
    job: ClaimedRunnerJob,
    job_heartbeat_interval: Duration,
) -> BoxedFuture<'a, Result<bool, RunnerRuntimeError>> {
    Box::pin(run_claimed_job(
        client,
        executor,
        job,
        job_heartbeat_interval,
    ))
}

async fn run_claimed_job(
    client: &RunnerIngestClient,
    executor: &RunnerStepExecutor,
    job: ClaimedRunnerJob,
    job_heartbeat_interval: Duration,
) -> Result<bool, RunnerRuntimeError> {
    let (_step_ok, _err_msg, delivered) =
        run_claimed_job_detailed(client, executor, job, job_heartbeat_interval).await;
    delivered
}

async fn run_claimed_job_detailed(
    client: &RunnerIngestClient,
    executor: &RunnerStepExecutor,
    job: ClaimedRunnerJob,
    job_heartbeat_interval: Duration,
) -> (bool, Option<String>, Result<bool, RunnerRuntimeError>) {
    let lease = Arc::new(Mutex::new(JobLease::starting_now()));
    let renewals = tokio::spawn(renew_lease_in_background(
        client.clone(),
        job.job_id,
        job_heartbeat_interval,
        lease.clone(),
    ));
    let result = run_step(client, executor, &job, &lease).await;
    let step_succeeded = result.success;
    let step_error = result.error_message.clone();
    let delivered = client
        .deliver_job_result(
            job.job_id,
            &result,
            Box::new(|delay| lease.lock().holds_after(delay)),
        )
        .await;
    renewals.abort();
    (step_succeeded, step_error, delivered)
}

// ============================================================================
// Metrics Server (`/metrics`, `/metrics/queue-size`, `/status/*`, `/health`) &
// RunnerRuntime
// ============================================================================

/// Heartbeats in a row that may fail before the Runner says it is not ready
/// (Node's `MAX_CONSECUTIVE_HEARTBEAT_FAILURES`, Utils/RunnerReadiness.ts).
pub const MAX_CONSECUTIVE_HEARTBEAT_FAILURES: u32 = 3;

/// What `/status/ready` answers from, as Node's `RunnerReadiness`: whether
/// OneUptime has answered a heartbeat yet (Node's registration is that
/// heartbeat), and how many heartbeats since the last it answered failed,
/// and why the last one did.
#[derive(Debug, Default)]
struct Readiness {
    registered: bool,
    failures_in_a_row: u32,
    last_failure: Option<String>,
}

/// Shared runtime metrics & capability state exposed on `PORT` (`3875`).
#[derive(Debug)]
pub struct RunnerMetricsState {
    /// Active effective capabilities (updated on every 60s heartbeat).
    pub capabilities: RwLock<RunnerCapabilitySet>,
    /// Currently executing runbook/AI jobs.
    pub active_jobs: AtomicU64,
    /// Total completed runbook/AI jobs.
    pub completed_jobs: AtomicU64,
    /// Total failed runbook/AI jobs.
    pub failed_jobs: AtomicU64,
    /// Optional code-fix backend client for KEDA pending task count scraping.
    pub code_fix_client: Option<CodeFixBackendClient>,
    /// The queue size OneUptime last gave and until when it is kept (10s).
    /// Held while OneUptime is asked, so requests that arrive meanwhile
    /// wait for that answer instead of asking again (Node's
    /// `inFlightQueueSizeFetch`).
    cached_queue_size: tokio::sync::Mutex<Option<(u64, Instant)>>,
    readiness: Mutex<Readiness>,
}

impl RunnerMetricsState {
    /// Creates metrics state with initial capabilities and optional code-fix client.
    pub fn new(
        initial_caps: RunnerCapabilitySet,
        code_fix_client: Option<CodeFixBackendClient>,
    ) -> Self {
        Self {
            capabilities: RwLock::new(initial_caps),
            active_jobs: AtomicU64::new(0),
            completed_jobs: AtomicU64::new(0),
            failed_jobs: AtomicU64::new(0),
            code_fix_client,
            cached_queue_size: tokio::sync::Mutex::new(None),
            readiness: Mutex::new(Readiness::default()),
        }
    }

    /// OneUptime answered a heartbeat: the Runner is registered, and no
    /// heartbeat has failed since (Node's `markRegistered` and
    /// `markHeartbeatSuccess`).
    pub fn note_heartbeat_answered(&self) {
        let mut readiness = self.readiness.lock();
        readiness.registered = true;
        readiness.failures_in_a_row = 0;
        readiness.last_failure = None;
    }

    /// A heartbeat got no answer that OneUptime accepted, for `reason`
    /// (Node's `markHeartbeatFailure`).
    pub fn note_heartbeat_failed(&self, reason: &str) {
        let mut readiness = self.readiness.lock();
        readiness.failures_in_a_row = readiness.failures_in_a_row.saturating_add(1);
        readiness.last_failure = Some(reason.to_string());
    }

    /// Why the Runner is not ready, in Node's words (`RunnerReadiness.checkReady`):
    /// OneUptime has answered no heartbeat yet, or the last
    /// `MAX_CONSECUTIVE_HEARTBEAT_FAILURES` or more failed. `None` when it is.
    pub fn why_not_ready(&self) -> Option<String> {
        let readiness = self.readiness.lock();
        if !readiness.registered {
            return Some("Runner is not registered with the OneUptime server yet.".to_string());
        }
        if readiness.failures_in_a_row < MAX_CONSECUTIVE_HEARTBEAT_FAILURES {
            return None;
        }
        let detail = readiness
            .last_failure
            .as_ref()
            .map(|reason| format!(" ({reason})"))
            .unwrap_or_default();
        Some(format!(
            "Runner has failed {} consecutive heartbeats{detail}.",
            readiness.failures_in_a_row
        ))
    }

    /// The number of code-fix tasks waiting, which KEDA scales the code-fix
    /// lane by, as Node's `/metrics/queue-size` (API/Metrics.ts): `0`,
    /// without asking, when the Runner takes no code fixes (and the kept
    /// count is forgotten); else the count OneUptime gave less than 10s ago,
    /// or a fresh one, kept for 10s. A count OneUptime does not give is an
    /// error, and nothing is kept.
    pub fn get_queue_size(&self) -> BoxedFuture<'_, Result<u64, RunnerRuntimeError>> {
        Box::pin(self.fetch_queue_size())
    }

    async fn fetch_queue_size(&self) -> Result<u64, RunnerRuntimeError> {
        let mut cached = self.cached_queue_size.lock().await;
        if !self.capabilities.read().can_run_code_fix_tasks {
            *cached = None;
            return Ok(0);
        }
        if let Some((value, _)) = cached.filter(|(_, expires)| Instant::now() < *expires) {
            return Ok(value);
        }
        let fetched = match &self.code_fix_client {
            Some(client) => client
                .get_pending_task_count()
                .await
                .map_err(|err| RunnerRuntimeError::Ingest(err.to_string()))?,
            None => 0,
        };
        *cached = Some((
            fetched,
            Instant::now() + Duration::from_millis(QUEUE_SIZE_CACHE_TTL_MS),
        ));
        Ok(fetched)
    }
}

/// Builds the Runner's HTTP router: `/metrics`, `/metrics/queue-size`, the
/// probes Node's Runner answers (`/status`, `/status/live`, `/status/ready`;
/// the Helm chart's startup, liveness and readiness probes and the Compose
/// healthcheck ask them), and `/health`.
pub fn build_metrics_router(state: Arc<RunnerMetricsState>) -> Router {
    Router::new()
        .route("/metrics/queue-size", get(handle_metrics_queue_size))
        .route("/metrics", get(handle_prometheus_metrics))
        .route("/status", get(handle_runner_health))
        .route("/status/live", get(handle_runner_health))
        .route("/status/ready", get(handle_runner_ready))
        .route("/health", get(handle_runner_health))
        .with_state(state)
}

/// Node's `/status/ready` for the Runner: `{"status":"ok"}` once ready, else
/// a 500 (Node's `ServerException`) whose message says why.
async fn handle_runner_ready(State(state): State<Arc<RunnerMetricsState>>) -> impl IntoResponse {
    match state.why_not_ready() {
        None => (StatusCode::OK, Json(json!({ "status": "ok" }))),
        Some(reason) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "message": reason })),
        ),
    }
}

async fn handle_metrics_queue_size(
    State(state): State<Arc<RunnerMetricsState>>,
) -> impl IntoResponse {
    match state.get_queue_size().await {
        Ok(queue_size) => (StatusCode::OK, Json(json!({ "queueSize": queue_size }))),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        ),
    }
}

async fn handle_prometheus_metrics(
    State(state): State<Arc<RunnerMetricsState>>,
) -> impl IntoResponse {
    let active = state.active_jobs.load(Ordering::Relaxed);
    let completed = state.completed_jobs.load(Ordering::Relaxed);
    let failed = state.failed_jobs.load(Ordering::Relaxed);
    let mut body = format!(
        "# TYPE oneuptime_runner_active_jobs gauge\noneuptime_runner_active_jobs {active}\n\
         # TYPE oneuptime_runner_jobs_completed_total counter\noneuptime_runner_jobs_completed_total {completed}\n\
         # TYPE oneuptime_runner_jobs_failed_total counter\noneuptime_runner_jobs_failed_total {failed}\n"
    );
    // A queue size OneUptime does not give is left out, not reported as 0.
    if let Ok(queue_size) = state.get_queue_size().await {
        body.push_str(&format!(
            "# TYPE oneuptime_runner_code_fix_queue_size gauge\noneuptime_runner_code_fix_queue_size {queue_size}\n"
        ));
    }
    (StatusCode::OK, body)
}

async fn handle_runner_health() -> impl IntoResponse {
    (StatusCode::OK, Json(json!({ "status": "ok" })))
}

/// Outcome of executing one claimed code-fix task via [`poll_code_fix_work_once`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeFixPollOutcome {
    /// Claimed task ID.
    pub task_id: String,
    /// Task type executed.
    pub task_type: CodeFixTaskType,
    /// Final status reported to `/api/ai-agent-task/update-task-status` (`"Completed"` or `"Error"`).
    pub reported_status: String,
    /// Agent run outcome when execution completed without error.
    pub run_outcome: Option<CodeAgentRunOutcome>,
    /// Error message when execution failed.
    pub error_message: Option<String>,
}

/// RAII cleanup guard ensuring temporary code-fix workspaces are removed on drop.
struct CodeFixWorkspaceCleanup(PathBuf);

impl Drop for CodeFixWorkspaceCleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// RAII guard stopping the background code-fix task lease heartbeat on drop.
struct CodeFixHeartbeatGuard {
    stop_tx: watch::Sender<bool>,
    handle: tokio::task::JoinHandle<()>,
}

impl CodeFixHeartbeatGuard {
    fn spawn(client: CodeFixBackendClient, interval: Duration) -> Self {
        let (stop_tx, mut stop_rx) = watch::channel(false);
        let tick_every = interval.max(Duration::from_millis(25));
        let handle = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(tick_every);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // Skip immediate tick so we heartbeat after the first interval.
            ticker.tick().await;
            loop {
                tokio::select! {
                    biased;
                    _ = wait_for_shutdown(&mut stop_rx) => break,
                    _ = ticker.tick() => {
                        let _ = client.alive().await;
                    }
                }
            }
        });
        Self { stop_tx, handle }
    }
}

impl Drop for CodeFixHeartbeatGuard {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
        self.handle.abort();
    }
}

/// Reports a task's final status with bounded retry backoff.
///
/// Mirrors legacy Node `PollCodeFixWork.ts`: when reporting `"NoFixFound"` to
/// an older server that rejects it with HTTP 400, falls back to `"Completed"`
/// so the task is not left stranded until the stale-run sweeper kills it.
async fn report_code_fix_final_status(
    client: &CodeFixBackendClient,
    task_id: &str,
    status: &str,
    status_message: Option<&str>,
    pull_request_urls: &[String],
    unrecorded_pull_requests: &[RecordPullRequestRequest],
    outcome: Option<&CodeTaskOutcomeReport>,
) -> String {
    let mut rejected_with_400 = false;
    for attempt in 0..CODE_FIX_FINAL_STATUS_RETRIES {
        match client
            .update_task_status_report(
                task_id,
                status,
                status_message,
                pull_request_urls,
                unrecorded_pull_requests,
                outcome,
            )
            .await
        {
            Ok(_) => return status.to_string(),
            Err((Some(400), _)) => {
                rejected_with_400 = true;
                break;
            }
            Err(_) => {}
        }
        if attempt + 1 < CODE_FIX_FINAL_STATUS_RETRIES {
            tokio::time::sleep(Duration::from_millis(250 * (1u64 << attempt))).await;
        }
    }

    if status == "NoFixFound" && rejected_with_400 {
        for attempt in 0..CODE_FIX_FINAL_STATUS_RETRIES {
            if client
                .update_task_status_report(task_id, "Completed", status_message, &[], &[], None)
                .await
                .is_ok()
            {
                return "Completed".to_string();
            }
            if attempt + 1 < CODE_FIX_FINAL_STATUS_RETRIES {
                tokio::time::sleep(Duration::from_millis(250 * (1u64 << attempt))).await;
            }
        }
    }

    status.to_string()
}

/// Executes a single `PollCodeFixWork` iteration (Node's `PollCodeFixWork.ts` and its task
/// handlers): checks effective capabilities, polls `/api/ai-agent-task/get-pending-task`,
/// marks the task `InProgress`, keeps the lease alive with `/api/ai-agent/alive`, runs
/// the task ([`execute_code_fix_task`]) while writing each step to its log
/// (`/api/ai-agent-task-log/create-log`), and reports how it ended: `Completed`,
/// `NoFixFound` (falling back to `Completed` on a server that refuses it) or `Error` with
/// the reason. A look-up that fails, or a task without a repository, ends in `Error`.
pub async fn poll_code_fix_work_once(
    client: &CodeFixBackendClient,
    config: &RunnerConfig,
    standing: &RunnerStanding,
) -> Result<Option<CodeFixPollOutcome>, RunnerRuntimeError> {
    if !standing.capabilities().can_run_code_fix_tasks {
        return Ok(None);
    }

    let pending_resp = client
        .get_pending_task()
        .await
        .map_err(|err| RunnerRuntimeError::Ingest(err.to_string()))?;

    let Some(task) = pending_resp.get("task").filter(|v| v.is_object()) else {
        return Ok(None);
    };
    let Some(task_id) = task
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
    else {
        return Ok(None);
    };

    // A server from before the task type sends none: such a task is a fix of an
    // exception. A type this Runner has no handler for is an error, never another task.
    let raw_task_type = task
        .get("taskType")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|raw| !raw.is_empty());
    let parsed_task_type =
        raw_task_type.map_or(Some(CodeFixTaskType::FixException), CodeFixTaskType::parse);
    let task_type = parsed_task_type.unwrap_or(CodeFixTaskType::FixException);

    // Notify server we are starting the claimed task (idempotent with server-side claim).
    if let Err(err) = client
        .update_task_status(&task_id, "InProgress", None)
        .await
    {
        return Err(RunnerRuntimeError::Ingest(err.to_string()));
    }

    // Keep the task lease / agent liveness fresh throughout clone, agent run, and push.
    let _lease_heartbeat = CodeFixHeartbeatGuard::spawn(
        client.clone(),
        Duration::from_millis(config.job_heartbeat_interval_ms),
    );

    let redactor = SecretRedactor::new();
    if let Some(ref key) = config.runner_key {
        redactor.register(key, "runnerKey");
    }
    let redactor = Arc::new(redactor);

    let registry = TaskHandlerRegistry::new();
    let handler = parsed_task_type.and_then(|task_type| registry.get(task_type));
    let context = handler.map_or("Code fix", |handler| handler.label);
    let logger = CodeFixTaskLogger::start(client.clone(), &task_id, context, redactor.clone());
    let log = logger.log();
    log.info(format!(
        "Starting {context} for task type: {}",
        raw_task_type.unwrap_or("FixException")
    ));

    let result = match handler {
        None => Err(format!(
            "No handler registered for task type: {}",
            raw_task_type.unwrap_or_default()
        )),
        Some(handler) => {
            run_code_fix_task(
                client, config, standing, task, &task_id, task_type, handler, &log, &redactor,
            )
            .await
        }
    };

    let (status, message, urls, unrecorded, outcome, run_outcome, error_message) = match result {
        Ok(finish) => {
            if finish.status == "Completed" {
                log.info(format!("Task completed: {}", finish.message));
            } else {
                log.warning(format!("Task did not succeed: {}", finish.message));
            }
            (
                finish.status,
                finish.message,
                finish.pull_request_urls,
                finish.unrecorded_pull_requests,
                finish.outcome,
                finish.run_outcome,
                None,
            )
        }
        Err(reason) => {
            let reason = redactor.redact(&reason, &[]);
            log.error(format!("Task failed: {reason}"));
            (
                "Error",
                reason.clone(),
                Vec::new(),
                Vec::new(),
                None,
                None,
                Some(reason),
            )
        }
    };
    // Every line reaches the task's page before the status that ends it.
    logger.finish().await;

    let status_message = (!message.is_empty()).then_some(message.as_str());
    let reported = report_code_fix_final_status(
        client,
        &task_id,
        status,
        status_message,
        &urls,
        &unrecorded,
        outcome.as_ref(),
    )
    .await;
    Ok(Some(CodeFixPollOutcome {
        task_id,
        task_type,
        reported_status: reported,
        run_outcome,
        error_message,
    }))
}

/// Prepares the task's workspace and agent, and runs it.
#[allow(clippy::too_many_arguments)]
async fn run_code_fix_task(
    client: &CodeFixBackendClient,
    config: &RunnerConfig,
    standing: &RunnerStanding,
    task: &Value,
    task_id: &str,
    task_type: CodeFixTaskType,
    handler: &TaskHandlerSpec,
    log: &CodeFixTaskLog,
    redactor: &Arc<SecretRedactor>,
) -> Result<CodeFixTaskFinish, String> {
    let workspace_dir = config
        .temp_dir
        .join(format!("oneuptime-code-fix-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&workspace_dir)
        .map_err(|err| format!("failed to prepare code-fix workspace: {err}"))?;
    let _cleanup = CodeFixWorkspaceCleanup(workspace_dir.clone());
    log.info(format!("Created workspace: {}", workspace_dir.display()));

    let mut sandbox_cfg = config.sandbox_config();
    sandbox_cfg.require_isolated_sandbox = standing.is_global_runner();
    let sandbox = RunnerSandboxDriver::new(sandbox_cfg);
    let agent = InHouseCodeAgent::new(Arc::new(client.clone()), sandbox, redactor.clone())
        .with_task_log(log.clone());

    let run = CodeFixTaskRun {
        client,
        agent: &agent,
        handler,
        task,
        task_id,
        task_type,
        log,
        redactor,
        workspace_dir: &workspace_dir,
        temp_dir: &config.temp_dir,
        git_hosts: GitHostGuard::new(standing.is_global_runner())
            .with_local_repositories(config.allows_local_repositories),
        unrecorded_pull_requests: parking_lot::Mutex::new(Vec::new()),
        github_tokens: parking_lot::Mutex::new(Vec::new()),
    };
    let result = execute_code_fix_task(&run).await;
    revoke_github_tokens(
        client,
        &config.github_api_url,
        run.github_tokens.into_inner(),
    )
    .await;
    log.info("Cleaning up workspace...");
    result
}

/// THE GITHUB TOKENS A CODE-FIX RUN WAS HANDED END WITH THE RUN (Node's
/// `RepositoryTokenRevocation`): GitHub keeps a repository's token good for an hour, and for
/// the rest of it the token would still push to the repository from wherever it was read. A
/// token GitHub could not be asked about runs out on its own, and the attempt is logged -
/// never the token. A repository on another Git server is reached with its connection's own
/// token, which is never revoked here.
async fn revoke_github_tokens(client: &CodeFixBackendClient, api_url: &str, tokens: Vec<String>) {
    for token in tokens {
        match client.revoke_github_token(api_url, &token).await {
            Ok(204) => {}
            Ok(status) => tracing::warn!(
                "GitHub did not revoke a repository token this run was handed (HTTP {status}); it ends on its own within the hour it was minted for."
            ),
            Err(error) => tracing::warn!(
                "Could not ask GitHub to revoke a repository token this run was handed ({error}); it ends on its own within the hour it was minted for."
            ),
        }
    }
}

/// Production Runner runtime orchestrating all 3 concurrent loops (`Heartbeat`,
/// `PollRunbookWork`, and `PollCodeFixWork`), legacy kubernetes-agent registration
/// when configured, optional OTLP self-telemetry export, and the `/metrics` server.
#[derive(Debug)]
pub struct RunnerRuntime {
    config: RunnerConfig,
    registration_mode: RunnerRegistrationMode,
    ingest_client: Option<RunnerIngestClient>,
    code_fix_client: Option<CodeFixBackendClient>,
    code_fix_poll_interval: Duration,
    executor: Arc<RunnerStepExecutor>,
    metrics: Arc<RunnerMetricsState>,
    otlp_exporter: Option<RunnerOtlpExporter>,
    telemetry_collector: Option<OwnTelemetryCollector>,
    /// The logs a raise for the global Runner reaches: this process's (`None`),
    /// or a test's.
    raised_logs: Option<LogLevelSwitch>,
}

impl RunnerRuntime {
    /// Constructs a ready-to-run `RunnerRuntime` from `RunnerConfig`.
    pub fn from_config(config: RunnerConfig) -> Result<Self, RunnerRuntimeError> {
        let registration_mode = config.validate_registration()?;
        let (ingest_client, code_fix_client, executor) = match &registration_mode {
            RunnerRegistrationMode::Static {
                runner_id,
                runner_key,
            } => {
                let executor =
                    Arc::new(RunnerStepExecutor::new(config.clone(), runner_key.clone()));
                let ingest_client = RunnerIngestClient::trusting(
                    &config.oneuptime_url,
                    *runner_id,
                    runner_key.clone(),
                    &executor.trust_roots,
                )?;
                let code_fix_client = if config.takes_code_fixes() {
                    Some(
                        CodeFixBackendClient::trusting(
                            &config.oneuptime_url,
                            runner_id.to_string(),
                            runner_key.clone(),
                            &executor.trust_roots,
                        )
                        .map_err(|err| RunnerRuntimeError::Config(err.to_string()))?,
                    )
                } else {
                    None
                };
                (Some(ingest_client), code_fix_client, executor)
            }
            RunnerRegistrationMode::KubernetesAgent { .. } => {
                // Validate ONEUPTIME_URL scheme up front before starting any loops.
                let _ = build_runner_http_client(&config.oneuptime_url, None)?;
                let executor = Arc::new(RunnerStepExecutor::new(config.clone(), String::new()));
                (None, None, executor)
            }
        };
        let otlp_exporter = RunnerOtlpExporter::from_config(&config, &executor.trust_roots);
        let metrics = Arc::new(RunnerMetricsState::new(
            executor.standing.capabilities(),
            code_fix_client.clone(),
        ));
        Ok(Self {
            config,
            registration_mode,
            ingest_client,
            code_fix_client,
            code_fix_poll_interval: Duration::from_millis(DEFAULT_CODE_FIX_POLL_INTERVAL_MS),
            executor,
            metrics,
            otlp_exporter,
            telemetry_collector: None,
            raised_logs: None,
        })
    }

    /// Attaches an [`OwnTelemetryCollector`] (typically installed into the process
    /// tracing subscriber via `ou_runtime::init_tracing_with_collector`) so captured
    /// Runner logs and spans are periodically flushed to OTLP `/v1/logs` and `/v1/traces`.
    pub fn with_telemetry_collector(mut self, collector: OwnTelemetryCollector) -> Self {
        self.telemetry_collector = Some(collector);
        self
    }

    /// Applies the raises its heartbeats are answered with to `switch`'s logs
    /// rather than this process's (for tests).
    pub fn with_raised_logs(mut self, switch: LogLevelSwitch) -> Self {
        self.raised_logs = Some(switch);
        self
    }

    /// Logs at the level a heartbeat's answer says now (Node's Heartbeat job,
    /// #12835): one a master admin raised for the global Runner, until it ends,
    /// or `LOG_LEVEL`; through `raised_logs` when a test gave them, else this
    /// process's.
    fn follow_raised_log_level(
        raised_logs: Option<&LogLevelSwitch>,
        reply: &RunnerHeartbeatReply,
    ) -> RaiseApplied {
        let raise = reply.raised_log_level.as_ref();
        match raised_logs {
            Some(switch) => switch.apply(raise),
            None => apply_raised_log_level(raise),
        }
    }

    /// Overrides the `PollCodeFixWork` polling interval (defaults to 60 seconds).
    pub fn with_code_fix_poll_interval(mut self, interval: Duration) -> Self {
        self.code_fix_poll_interval = interval.max(Duration::from_millis(25));
        self
    }

    /// Returns shared metrics state.
    pub fn metrics(&self) -> Arc<RunnerMetricsState> {
        self.metrics.clone()
    }

    /// Runs the Runner loops and `/metrics` server until `shutdown_rx` signals `true`,
    /// then sends a clean `/runner-ingest/disconnect`.
    pub fn run_until(
        self,
        shutdown_rx: watch::Receiver<bool>,
    ) -> BoxedFuture<'static, Result<(), RunnerRuntimeError>> {
        Box::pin(self.run_loops(shutdown_rx))
    }

    async fn run_loops(
        self,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> Result<(), RunnerRuntimeError> {
        // A token never outlives the Runner that wrote it by more than one
        // restart: what a step of a Runner killed mid-step (an OOM, a node
        // drain, a SIGKILL) left on disk goes before anything runs.
        reclaim_step_dirs(&self.config.temp_dir);

        let started_at = Instant::now();
        let addr = SocketAddr::from(([0, 0, 0, 0], self.config.metrics_port));
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|e| RunnerRuntimeError::Bind(format!("{addr}: {e}")))?;

        let metrics_router = build_metrics_router(self.metrics.clone());
        let mut srv_shutdown = shutdown_rx.clone();
        let mut metrics_task = tokio::spawn(async move {
            let _ = axum::serve(listener, metrics_router)
                .with_graceful_shutdown(async move {
                    wait_for_shutdown(&mut srv_shutdown).await;
                })
                .await;
        });

        // Optional dedicated Prometheus scrape endpoint (`OPENTELEMETRY_PROMETHEUS_PORT`,
        // matching Node's `PrometheusMetricsEndpoint.ts` & `ou-app/src/own_telemetry.rs`).
        let mut prometheus_task = match self.config.prometheus_port {
            Some(port) if !self.config.disable_telemetry => {
                let host = self.config.prometheus_host.as_str();
                match TcpListener::bind((host, port)).await {
                    Ok(prom_listener) => {
                        let prom_router = Router::new()
                            .route("/metrics", get(handle_prometheus_metrics))
                            .with_state(self.metrics.clone());
                        let mut prom_shutdown = shutdown_rx.clone();
                        tracing::info!(
                            target: OWN_TELEMETRY_INTERNAL_TARGET,
                            %host,
                            port,
                            "serving Runner's own metrics for Prometheus at /metrics"
                        );
                        Some(tokio::spawn(async move {
                            let _ = axum::serve(prom_listener, prom_router)
                                .with_graceful_shutdown(async move {
                                    wait_for_shutdown(&mut prom_shutdown).await;
                                })
                                .await;
                        }))
                    }
                    Err(err) => {
                        tracing::warn!(
                            target: OWN_TELEMETRY_INTERNAL_TARGET,
                            "{}",
                            describe_serve_failure(port, &err)
                        );
                        None
                    }
                }
            }
            _ => None,
        };

        if self.config.profiling.enabled {
            if let Some(ref server_address) = self.config.profiling.server_address {
                tracing::warn!(
                    target: OWN_TELEMETRY_INTERNAL_TARGET,
                    server_address = %server_address,
                    "Profiling enabled for service: {} -> {}, but the native continuous profiler is unavailable in the Rust Runner build. Continuing without profiling.",
                    self.config.otlp_service_name,
                    server_address
                );
            }
        }

        let standing = self.executor.standing.clone();

        // Optional OTLP periodic metrics & collector log/span exporter task (#14100).
        let otlp_metrics_task = self.otlp_exporter.clone().map(|exporter| {
            let metrics = self.metrics.clone();
            let collector = self.telemetry_collector.clone();
            let mut otlp_shutdown = shutdown_rx.clone();
            tokio::spawn(async move {
                let mut metrics_ticker = tokio::time::interval(exporter.metric_export_interval());
                metrics_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                // First tick waits one interval so startup work isn't blocked.
                metrics_ticker.tick().await;
                let mut collector_ticker = tokio::time::interval(OTLP_LOG_SPAN_FLUSH_INTERVAL);
                collector_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                let mut last_err: Option<String> = None;
                loop {
                    tokio::select! {
                        biased;
                        _ = wait_for_shutdown(&mut otlp_shutdown) => {
                            // Final flush on shutdown (matching Node's GracefulShutdown OTLP flush).
                            let uptime = started_at.elapsed().as_secs_f64();
                            if let Err(err) = exporter.export_metrics_once(&metrics, uptime).await {
                                tracing::warn!(target: OWN_TELEMETRY_INTERNAL_TARGET, error = %err, "Runner final OTLP metrics flush failed");
                            }
                            if let Some(ref collector) = collector {
                                if let Err(err) = exporter.flush_collector(collector).await {
                                    tracing::warn!(target: OWN_TELEMETRY_INTERNAL_TARGET, error = %err, "Runner final OTLP logs/traces flush failed");
                                }
                            }
                            break;
                        }
                        _ = metrics_ticker.tick() => {
                            let uptime = started_at.elapsed().as_secs_f64();
                            match exporter.export_metrics_once(&metrics, uptime).await {
                                Ok(()) => {
                                    if last_err.take().is_some() {
                                        tracing::info!(target: OWN_TELEMETRY_INTERNAL_TARGET, "Runner OTLP metrics export recovered.");
                                    }
                                }
                                Err(err) => {
                                    if last_err.as_deref() != Some(err.as_str()) {
                                        tracing::warn!(target: OWN_TELEMETRY_INTERNAL_TARGET, error = %err, "Runner OTLP metrics export failed");
                                        last_err = Some(err);
                                    }
                                }
                            }
                        }
                        _ = collector_ticker.tick(), if collector.is_some() => {
                            if let Some(ref collector) = collector {
                                if let Err(err) = exporter.flush_collector(collector).await {
                                    tracing::debug!(target: OWN_TELEMETRY_INTERNAL_TARGET, error = %err, "Runner OTLP logs/traces flush failed");
                                }
                            }
                        }
                    }
                }
            })
        });

        // Establish RunnerIngestClient: immediately for static credentials, or via
        // `/runner-ingest/register-kubernetes-agent` retry loop for deprecated
        // kubernetes-agent Helm charts 14.0.2–14.0.8 (Finding 10).
        let ingest_client = match self.ingest_client {
            Some(client) => client,
            None => {
                let RunnerRegistrationMode::KubernetesAgent {
                    ref cluster_name,
                    ref ingestion_key,
                } = self.registration_mode
                else {
                    return Err(RunnerRuntimeError::Config(
                        RUNNER_ID_NOT_SET_MESSAGE.to_string(),
                    ));
                };
                tracing::warn!(
                    cluster = %cluster_name,
                    "{KUBERNETES_AGENT_REGISTRATION_DEPRECATED_WARNING}"
                );
                let mut reg_failures: u32 = 0;
                let mut last_reg_error: Option<String> = None;
                let registered_client = loop {
                    if *shutdown_rx.borrow() {
                        break None;
                    }
                    let attempt = tokio::select! {
                        biased;
                        _ = wait_for_shutdown(&mut shutdown_rx) => None,
                        res = RunnerIngestClient::register_kubernetes_agent(
                            &self.config.oneuptime_url,
                            cluster_name,
                            ingestion_key,
                            &self.config,
                            None,
                            Some(&self.executor.trust_roots),
                        ) => Some(res),
                    };
                    match attempt {
                        None => break None,
                        Some(Ok(identity)) => {
                            self.executor.set_runner_key(identity.runner_key.clone());
                            standing.note_heartbeat(&RunnerHeartbeatReply {
                                capabilities: identity.capabilities,
                                is_global_runner: Some(false),
                                raised_log_level: None,
                            });
                            *self.metrics.capabilities.write() = standing.capabilities();
                            self.metrics.note_heartbeat_answered();
                            tracing::info!(
                                runner_id = %identity.runner_id,
                                cluster = %cluster_name,
                                binding_state = identity.binding_state.as_deref().unwrap_or("unknown"),
                                "Registered legacy kubernetes-agent Runner with OneUptime"
                            );
                            let client = RunnerIngestClient::trusting(
                                &self.config.oneuptime_url,
                                identity.runner_id,
                                identity.runner_key,
                                &self.executor.trust_roots,
                            )?;
                            break Some(client);
                        }
                        Some(Err(err)) => {
                            reg_failures = reg_failures.saturating_add(1);
                            self.metrics.note_heartbeat_failed(&err.message);
                            if last_reg_error.as_deref() != Some(err.message.as_str()) {
                                tracing::warn!(
                                    cluster = %cluster_name,
                                    status = ?err.status,
                                    reason = ?err.reason,
                                    error = %err.message,
                                    "Legacy kubernetes-agent Runner registration failed; retrying"
                                );
                                last_reg_error = Some(err.message.clone());
                            }
                            let jitter: f64 = rand::thread_rng().gen();
                            let wait = err.retry_after.unwrap_or_else(|| {
                                compute_next_poll_delay_ms(
                                    self.config.poll_interval_ms,
                                    reg_failures,
                                    0,
                                    None,
                                    jitter,
                                )
                            });
                            tokio::select! {
                                biased;
                                _ = wait_for_shutdown(&mut shutdown_rx) => break None,
                                () = tokio::time::sleep(wait) => {}
                            }
                        }
                    }
                };
                match registered_client {
                    Some(client) => client,
                    None => {
                        if let Some(task) = otlp_metrics_task {
                            task.abort();
                        }
                        if let Some(prom_task) = prometheus_task {
                            prom_task.abort();
                        }
                        remove_step_dirs(&self.config.temp_dir);
                        if tokio::time::timeout(
                            Duration::from_millis(METRICS_SERVER_DRAIN_MS),
                            &mut metrics_task,
                        )
                        .await
                        .is_err()
                        {
                            metrics_task.abort();
                        }
                        return Ok(());
                    }
                }
            }
        };

        let concurrency_sem = Arc::new(Semaphore::new(self.config.concurrency));
        let code_fix_sem = Arc::new(Semaphore::new(1));
        let mut hb_interval =
            tokio::time::interval(Duration::from_millis(self.config.heartbeat_interval_ms));
        let mut code_fix_interval = tokio::time::interval(self.code_fix_poll_interval);
        code_fix_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        let poll_sleep = tokio::time::sleep(Duration::ZERO);
        tokio::pin!(poll_sleep);

        let mut last_heartbeat_error: Option<String> = None;
        let mut last_claim_error: Option<String> = None;
        let mut consecutive_claim_failures: u32 = 0;
        let mut consecutive_empty_polls: u32 = 0;

        loop {
            tokio::select! {
                // A stop that has come wins over the intervals' ticks (both ready at once on
                // the first pass), so no job is claimed after it.
                biased;
                _ = wait_for_shutdown(&mut shutdown_rx) => {
                    break;
                }
                _ = hb_interval.tick() => {
                    // What the server says replaces what it said before; an
                    // answer that says nothing of one leaves it (Node's
                    // Heartbeat job). The executor reads the same standing.
                    let mut sandbox_cfg = self.config.sandbox_config();
                    sandbox_cfg.require_isolated_sandbox = standing.is_global_runner();
                    let sandbox_report = RunnerSandboxDriver::new(sandbox_cfg)
                        .capability_report(true);
                    let mut host_info = json!({
                        "sandboxMode": self.config.sandbox_mode,
                        "isKubernetesAgentMode": self.config.is_kubernetes_agent_mode,
                        RUNNER_SANDBOX_HOST_INFO_KEY: sandbox_report,
                    });
                    // A global Runner says how it keeps each project's JavaScript steps apart:
                    // whether a step gets a user of its own and no network, and why not. Decided
                    // once, as soon as the server says this is a global Runner, so the Admin
                    // Dashboard's Global Runners page can say when a step gets less, and what to
                    // change (Node's Heartbeat getHostInfo).
                    if standing.is_global_runner() {
                        if let Some(report) = self.executor.js_evaluator.sandbox_report().await {
                            host_info[crate::js_step_sandbox::GLOBAL_RUNNER_SANDBOX_HOST_INFO_KEY] =
                                report;
                        }
                    }
                    match ingest_client.heartbeat(
                        &self.config.runner_version,
                        host_info,
                        self.config.takes_code_fixes(),
                    ).await {
                        Ok(reply) => {
                            if last_heartbeat_error.take().is_some() {
                                tracing::info!("Runner heartbeat recovered.");
                            }
                            self.metrics.note_heartbeat_answered();
                            standing.note_heartbeat(&reply);
                            Self::follow_raised_log_level(self.raised_logs.as_ref(), &reply);
                            *self.metrics.capabilities.write() = standing.capabilities();
                        }
                        Err(err) => {
                            let reason = err.reason().to_string();
                            self.metrics.note_heartbeat_failed(&reason);
                            if last_heartbeat_error.as_deref() != Some(reason.as_str()) {
                                tracing::warn!(error = %reason, "Runner heartbeat failed");
                                last_heartbeat_error = Some(reason);
                            }
                        }
                    }
                }
                _ = &mut poll_sleep => {
                    let next_delay = {
                        let caps = standing.capabilities();
                        let mut origins = Vec::new();
                        if caps.can_run_runbooks {
                            origins.push(RunnerJobOrigin::Runbook);
                        }
                        if caps.can_run_ai_commands {
                            origins.push(RunnerJobOrigin::AiRemediation);
                            origins.push(RunnerJobOrigin::AiInvestigation);
                        }
                        if origins.is_empty() {
                            consecutive_claim_failures = 0;
                            consecutive_empty_polls = 0;
                            Duration::from_millis(self.config.poll_interval_ms)
                        } else {
                            let step_types = if standing.is_global_runner() {
                                vec![RunbookStepType::JavaScript]
                            } else if self.config.is_kubernetes_agent_mode {
                                vec![RunbookStepType::Kubectl, RunbookStepType::Kubernetes]
                            } else {
                                vec![
                                    RunbookStepType::JavaScript,
                                    RunbookStepType::Bash,
                                    RunbookStepType::Ssh,
                                    RunbookStepType::Kubernetes,
                                    RunbookStepType::Kubectl,
                                    RunbookStepType::McpProxy,
                                ]
                            };

                            let mut claimed_in_tick: usize = 0;
                            let mut had_error = false;
                            let mut last_retry_after: Option<Duration> = None;

                            // Fill ALL available concurrency slots per tick (Node's PollRunbookWork.ts).
                            while let Ok(permit) = concurrency_sem.clone().try_acquire_owned() {
                                if *shutdown_rx.borrow() {
                                    drop(permit);
                                    break;
                                }
                                match ingest_client
                                    .send_claim_for_loop(
                                        &origins,
                                        &step_types,
                                        self.config.cluster_identifier.as_deref(),
                                    )
                                    .await
                                {
                                    Ok(Some(job)) => {
                                        if last_claim_error.take().is_some() {
                                            tracing::info!("Runner claim-next-job recovered.");
                                        }
                                        claimed_in_tick += 1;
                                        let client = ingest_client.clone();
                                        let executor = self.executor.clone();
                                        let metrics = self.metrics.clone();
                                        let otlp = self.otlp_exporter.clone();
                                        let job_hb = Duration::from_millis(
                                            self.config.job_heartbeat_interval_ms,
                                        );
                                        let job_id_str = job.job_id.to_string();
                                        let subtype = step_type_name(job.step_type);
                                        let span = tracing::info_span!(
                                            "runner.job",
                                            job.kind = "runbook",
                                            job.subtype = %subtype,
                                            runner.job.id = %job_id_str,
                                        );
                                        metrics.active_jobs.fetch_add(1, Ordering::Relaxed);
                                        tokio::spawn(
                                            async move {
                                                let _permit = permit;
                                                let start_time = Utc::now();
                                                let (step_ok, step_err, delivered) =
                                                    run_claimed_job_detailed(
                                                        &client, &executor, job, job_hb,
                                                    )
                                                    .await;
                                                let end_time = Utc::now();
                                                metrics.active_jobs.fetch_sub(1, Ordering::Relaxed);
                                                metrics
                                                    .completed_jobs
                                                    .fetch_add(1, Ordering::Relaxed);
                                                let (outcome, err_msg) = match delivered {
                                                    Ok(_) if step_ok => ("success", None),
                                                    Ok(_) => {
                                                        metrics
                                                            .failed_jobs
                                                            .fetch_add(1, Ordering::Relaxed);
                                                        ("failed", step_err)
                                                    }
                                                    Err(err) => {
                                                        metrics
                                                            .failed_jobs
                                                            .fetch_add(1, Ordering::Relaxed);
                                                        tracing::warn!(
                                                            job_id = %job_id_str,
                                                            error = %err,
                                                            "Runner failed to deliver job result"
                                                        );
                                                        ("error", Some(err.to_string()))
                                                    }
                                                };
                                                if let Some(exporter) = otlp {
                                                    if let Err(err) = exporter
                                                        .export_job_span(
                                                            "runbook",
                                                            &subtype,
                                                            &job_id_str,
                                                            outcome,
                                                            err_msg.as_deref(),
                                                            start_time,
                                                            end_time,
                                                        )
                                                        .await
                                                    {
                                                        tracing::debug!(
                                                            target: OWN_TELEMETRY_INTERNAL_TARGET,
                                                            job_id = %job_id_str,
                                                            error = %err,
                                                            "Runner OTLP span export failed"
                                                        );
                                                    }
                                                    let (sev_num, sev_txt, msg) = if outcome == "success" {
                                                        (
                                                            9u8,
                                                            "INFO",
                                                            format!("Runner completed runbook/{subtype} job {job_id_str}"),
                                                        )
                                                    } else {
                                                        (
                                                            17u8,
                                                            "ERROR",
                                                            format!(
                                                                "Runner failed runbook/{subtype} job {job_id_str}: {}",
                                                                err_msg.as_deref().unwrap_or("Runner job failed")
                                                            ),
                                                        )
                                                    };
                                                    let _ = exporter
                                                        .export_log_event(
                                                            sev_num,
                                                            sev_txt,
                                                            &msg,
                                                            &[
                                                                ("job.kind", "runbook"),
                                                                ("job.subtype", subtype.as_str()),
                                                                ("runner.job.id", job_id_str.as_str()),
                                                                ("runner.job.outcome", outcome),
                                                            ],
                                                        )
                                                        .await;
                                                }
                                            }
                                            .instrument(span),
                                        );
                                    }
                                    Ok(None) => {
                                        if last_claim_error.take().is_some() {
                                            tracing::info!("Runner claim-next-job recovered.");
                                        }
                                        drop(permit);
                                        break;
                                    }
                                    Err(failure) => {
                                        drop(permit);
                                        had_error = true;
                                        consecutive_claim_failures =
                                            consecutive_claim_failures.saturating_add(1);
                                        consecutive_empty_polls = 0;
                                        last_retry_after = failure.retry_after;
                                        if last_claim_error.as_deref()
                                            != Some(failure.message.as_str())
                                        {
                                            tracing::warn!(
                                                error = %failure.message,
                                                non_retryable = failure.non_retryable,
                                                retry_after_secs = failure.retry_after.map(|d| d.as_secs()),
                                                "Runner claim-next-job failed"
                                            );
                                            last_claim_error = Some(failure.message);
                                        }
                                        break;
                                    }
                                }
                            }

                            if !had_error {
                                consecutive_claim_failures = 0;
                                last_retry_after = None;
                                if claimed_in_tick > 0 || concurrency_sem.available_permits() == 0 {
                                    consecutive_empty_polls = 0;
                                } else {
                                    consecutive_empty_polls =
                                        consecutive_empty_polls.saturating_add(1);
                                }
                            }

                            let jitter: f64 = rand::thread_rng().gen();
                            compute_next_poll_delay_ms(
                                self.config.poll_interval_ms,
                                consecutive_claim_failures,
                                consecutive_empty_polls,
                                last_retry_after,
                                jitter,
                            )
                        }
                    };
                    poll_sleep
                        .as_mut()
                        .reset(tokio::time::Instant::now() + next_delay);
                }
                _ = code_fix_interval.tick(), if self.code_fix_client.is_some() => {
                    if !standing.capabilities().can_run_code_fix_tasks {
                        continue;
                    }
                    let Ok(permit) = code_fix_sem.clone().try_acquire_owned() else {
                        continue;
                    };
                    if let Some(client) = self.code_fix_client.clone() {
                        let cfg = self.config.clone();
                        let st = standing.clone();
                        let metrics = self.metrics.clone();
                        let otlp = self.otlp_exporter.clone();
                        tokio::spawn(async move {
                            let _permit = permit;
                            let start_time = Utc::now();
                            metrics.active_jobs.fetch_add(1, Ordering::Relaxed);
                            let ran = poll_code_fix_work_once(&client, &cfg, &st).await;
                            let end_time = Utc::now();
                            metrics.active_jobs.fetch_sub(1, Ordering::Relaxed);
                            match ran {
                                Ok(Some(outcome)) => {
                                    metrics.completed_jobs.fetch_add(1, Ordering::Relaxed);
                                    let is_err = outcome.reported_status == "Error";
                                    if is_err {
                                        metrics.failed_jobs.fetch_add(1, Ordering::Relaxed);
                                    }
                                    if let Some(exporter) = otlp {
                                        let subtype = serde_json::to_value(outcome.task_type)
                                            .ok()
                                            .and_then(|v| v.as_str().map(ToOwned::to_owned))
                                            .unwrap_or_else(|| format!("{:?}", outcome.task_type));
                                        let status_label = if is_err { "failed" } else { "success" };
                                        let _ = exporter
                                            .export_job_span(
                                                "code_fix",
                                                &subtype,
                                                &outcome.task_id,
                                                status_label,
                                                outcome.error_message.as_deref(),
                                                start_time,
                                                end_time,
                                            )
                                            .await;
                                    }
                                }
                                Ok(None) => {}
                                Err(err) => {
                                    tracing::warn!(error = %err, "Runner code-fix poll failed");
                                }
                            }
                        });
                    }
                }
            }
        }

        if let Some(mut task) = otlp_metrics_task {
            if tokio::time::timeout(Duration::from_millis(METRICS_SERVER_DRAIN_MS), &mut task)
                .await
                .is_err()
            {
                task.abort();
            }
        }
        if let Some(ref mut prom_task) = prometheus_task {
            if tokio::time::timeout(Duration::from_millis(METRICS_SERVER_DRAIN_MS), prom_task)
                .await
                .is_err()
            {
                if let Some(t) = prometheus_task.take() {
                    t.abort();
                }
            }
        }
        // Every step's secrets go at the stop, a step's still running too.
        remove_step_dirs(&self.config.temp_dir);
        // Clean shutdown sign-off (`/runner-ingest/disconnect`).
        let _ = ingest_client.disconnect().await;
        // The server took no connection after the stop, and closes each one as
        // its answer goes out. One that has not sent a whole request is never
        // answered (axum sets no time for a request's head to come), and would
        // hold the stop for ever: what is left at the drain's end is cut.
        if tokio::time::timeout(
            Duration::from_millis(METRICS_SERVER_DRAIN_MS),
            &mut metrics_task,
        )
        .await
        .is_err()
        {
            metrics_task.abort();
        }
        Ok(())
    }
}

async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow_and_update() {
            return;
        }
        if rx.changed().await.is_err() {
            return;
        }
    }
}
