//! Native Kubernetes Cost Collector replacing `agents/KubernetesCostAgent`.
//!
//! - OpenCost/Kubecost allocation client probing `/model/allocation`,
//!   `/allocation/compute`, `/allocation`
//! - Exact singular `ramByte{Request,Usage,Limit}Average` -> plural
//!   `ramBytes{Request,Usage,Limit}Average` mapping & `*CostAdjustment` summing
//! - `__idle__` / `__unallocated__` normalization
//! - Prometheus peak working-set RAM join (`max_over_time(container_memory_working_set_bytes...)`)
//! - Deterministic SHA-256[:32] `shipmentId` & `correctionFingerprint` (9 cost fields rounded to `1e-9`)
//! - Batching (default 1000, cap 5000) & gzipped POST to `/telemetry/kubernetes-cost/ingest`

use crate::config::{resolve_ingestion_key, ConfigError};
use crate::framework::{
    build_http_client_with_proxy, build_in_cluster_http_client, parse_retry_after, AgentError,
    AgentResult, Collector, CollectorContext, MAX_RETRY_AFTER_SECS, MIN_RETRY_AFTER_SECS,
};
use crate::health::{
    CostCorrectionsHealth, CostEngineHealth, CostPrometheusHealth, ScrapeTargetGroup,
};
use crate::otlp::{compute_retry_delay, gzip_bytes, is_retryable_status};
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, TimeZone, Utc};
use ou_config::EnvSource;
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tracing::{debug, warn};
use url::Url;

/// Allocation API paths probed in order when `COST_ALLOCATION_PATH` is unset.
pub const CANDIDATE_ALLOCATION_PATHS: &[&str] =
    &["/model/allocation", "/allocation/compute", "/allocation"];

/// Kubecost `/model/allocation` container granularity aggregate query parameter.
pub const CONTAINER_AGGREGATE: &str =
    "cluster,node,namespace,controllerKind,controller,pod,container";

/// Default batch size per ingest POST.
pub const DEFAULT_SHIP_BATCH_SIZE: usize = 1000;

/// Hard server per-request cap for cost allocation rows.
pub const MAX_SHIP_BATCH_SIZE: usize = 5000;

/// Sentinels for non-workload capacity.
const SENTINEL_NAMES: &[&str] = &["__idle__", "__unallocated__"];

const HOUR_MS: i64 = 60 * 60 * 1000;

/// Ages after window close at which Kubecost billing-reconciled hours are re-read.
pub const CORRECTION_READ_AGES_MS: &[i64] = &[36 * HOUR_MS, 47 * HOUR_MS, 96 * HOUR_MS];

/// Default Kubecost hourly retention horizon (49h) for prioritizing urgent re-reads.
pub const KUBECOST_HOURLY_RETENTION_MS: i64 = 49 * HOUR_MS;

/// Grace window past the last read age (6h).
pub const CORRECTION_GRACE_MS: i64 = 6 * HOUR_MS;

/// Maximum correction re-reads per poller tick.
pub const CORRECTION_READS_PER_TICK: usize = 12;

/// Default engine HTTP timeout (120 seconds, matching Node `HttpClient.ts:9`).
pub const COST_ENGINE_HTTP_TIMEOUT: Duration = Duration::from_secs(120);

/// Maximum time to hold an incomplete Kubecost hour before shipping anyway (3 hours).
pub const KUBECOST_INCOMPLETE_MAX_HOLD: Duration = Duration::from_secs(3 * 3600);

/// Configuration for [`K8sCostCollector`].
#[derive(Clone)]
pub struct K8sCostConfig {
    /// Root OneUptime URL (without trailing slash).
    pub oneuptime_url: String,
    /// Telemetry ingestion key (`ONEUPTIME_INGESTION_KEY` or legacy `ONEUPTIME_API_KEY`).
    pub ingestion_key: String,
    /// Cluster name (`CLUSTER_NAME`).
    pub cluster_name: String,
    /// Base URL of OpenCost/Kubecost engine (`COST_ENGINE_URL`, or `"auto"` for cluster discovery).
    pub cost_engine_url: String,
    /// Whether to discover and prefer an existing Kubecost/OpenCost in the cluster (`COST_PREFER_EXISTING_ENGINE`).
    pub prefer_existing_engine: bool,
    /// Optional pricing rate card label (`COST_ENGINE_RATE_CARD`).
    pub rate_card: Option<String>,
    /// Optional explicit allocation path override (`COST_ALLOCATION_PATH`).
    pub cost_allocation_path: Option<String>,
    /// Optional Prometheus base URL (`COST_PROMETHEUS_URL`).
    pub prometheus_url: Option<String>,
    /// Whether `prometheus_url` is the chart's bundled Prometheus (`COST_PROMETHEUS_BUNDLED`).
    pub prometheus_bundled: bool,
    /// Prometheus cAdvisor job label (default `"kubernetes-nodes-cadvisor"`).
    pub cadvisor_job: String,
    /// Allocation window length in seconds (default 3600).
    pub window_seconds: i64,
    /// Poll interval in seconds (default 300).
    pub poll_interval_seconds: u64,
    /// Settle delay after window close in seconds (default 120).
    pub engine_settle_seconds: i64,
    /// Closed windows to look back on startup (default 2).
    pub lookback_windows: i64,
    /// Include `__idle__` allocation rows (default `true`).
    pub include_idle: bool,
    /// Rows per ingest POST (default 1000, clamped `1..=5000`).
    pub ship_batch_size: usize,
    /// Max retries per ingest chunk (default 5).
    pub export_max_retries: u32,
    /// Currency code (default `"USD"`).
    pub currency: String,
    /// Periodic engine re-discovery cadence in seconds (`COST_ENGINE_REDISCOVERY_SECONDS`, default 3600).
    pub rediscovery_seconds: u64,
    /// Consecutive poll failures triggering immediate re-discovery (`COST_ENGINE_FAILURES_BEFORE_REDISCOVERY`, default 3).
    pub failures_before_rediscovery: u32,
    /// Consecutive poll/ship failures before `/healthz` answers 503 (`HEALTH_MAX_POLL_FAILURES`, default 3).
    pub health_max_poll_failures: u32,
    /// Stale closed windows lag before `/healthz` answers 503 (`HEALTH_STALE_WINDOWS`, default 3).
    pub health_stale_windows: u32,
    /// Optional Kubernetes API base URL override (`KUBERNETES_API_URL`).
    pub kubernetes_api_url: Option<String>,
    /// ServiceAccount bearer token path (`KUBERNETES_TOKEN_PATH`).
    pub kubernetes_token_path: String,
    /// ServiceAccount CA bundle path (`KUBERNETES_CA_PATH`).
    pub kubernetes_ca_path: String,
}

impl std::fmt::Debug for K8sCostConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("K8sCostConfig")
            .field("oneuptime_url", &self.oneuptime_url)
            .field("ingestion_key", &"[REDACTED]")
            .field("cluster_name", &self.cluster_name)
            .field("cost_engine_url", &self.cost_engine_url)
            .field("prefer_existing_engine", &self.prefer_existing_engine)
            .field("rate_card", &self.rate_card)
            .field("cost_allocation_path", &self.cost_allocation_path)
            .field("prometheus_url", &self.prometheus_url)
            .field("prometheus_bundled", &self.prometheus_bundled)
            .field("cadvisor_job", &self.cadvisor_job)
            .field("window_seconds", &self.window_seconds)
            .field("poll_interval_seconds", &self.poll_interval_seconds)
            .field("engine_settle_seconds", &self.engine_settle_seconds)
            .field("lookback_windows", &self.lookback_windows)
            .field("include_idle", &self.include_idle)
            .field("ship_batch_size", &self.ship_batch_size)
            .field("export_max_retries", &self.export_max_retries)
            .field("currency", &self.currency)
            .field("rediscovery_seconds", &self.rediscovery_seconds)
            .field(
                "failures_before_rediscovery",
                &self.failures_before_rediscovery,
            )
            .field("health_max_poll_failures", &self.health_max_poll_failures)
            .field("health_stale_windows", &self.health_stale_windows)
            .finish()
    }
}

impl K8sCostConfig {
    /// Loads `K8sCostConfig` from `EnvSource`.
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
        let cost_engine_url = env
            .get_non_empty("COST_ENGINE_URL")
            .ok_or_else(|| ConfigError::MissingRequired("COST_ENGINE_URL".to_string()))?
            .trim_end_matches('/')
            .to_string();
        let prefer_existing_engine = env
            .get_non_empty("COST_PREFER_EXISTING_ENGINE")
            .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1");
        let rate_card = env.get_non_empty("COST_ENGINE_RATE_CARD");
        let cost_allocation_path = env.get_non_empty("COST_ALLOCATION_PATH");
        let prometheus_url = env
            .get_non_empty("COST_PROMETHEUS_URL")
            .map(|u| u.trim_end_matches('/').to_string());
        let prometheus_bundled = env
            .get_non_empty("COST_PROMETHEUS_BUNDLED")
            .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1");
        let cadvisor_job = env
            .get_non_empty("COST_PROMETHEUS_CADVISOR_JOB")
            .unwrap_or_else(|| "kubernetes-nodes-cadvisor".to_string());
        let window_seconds = env
            .get_non_empty("WINDOW_SECONDS")
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(3600);
        let poll_interval_seconds = env
            .get_non_empty("POLL_INTERVAL_SECONDS")
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(300);
        let engine_settle_seconds = env
            .get_non_empty("ENGINE_SETTLE_SECONDS")
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|&v| v >= 0)
            .unwrap_or(120);
        let lookback_windows = env
            .get_non_empty("LOOKBACK_WINDOWS")
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(2);
        let include_idle = env
            .get_non_empty("INCLUDE_IDLE")
            .is_none_or(|v| !v.eq_ignore_ascii_case("false"));
        let ship_batch_size = env
            .get_non_empty("SHIP_BATCH_SIZE")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(DEFAULT_SHIP_BATCH_SIZE)
            .clamp(1, MAX_SHIP_BATCH_SIZE);
        let export_max_retries = env
            .get_non_empty("EXPORT_MAX_RETRIES")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(5);
        let currency = env
            .get_non_empty("COST_CURRENCY")
            .unwrap_or_else(|| "USD".to_string());
        let rediscovery_seconds = env
            .get_non_empty("COST_ENGINE_REDISCOVERY_SECONDS")
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&v| v >= 60)
            .unwrap_or(3600);
        let failures_before_rediscovery = env
            .get_non_empty("COST_ENGINE_FAILURES_BEFORE_REDISCOVERY")
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&v| v >= 1)
            .unwrap_or(3);
        let health_max_poll_failures = env
            .get_non_empty("HEALTH_MAX_POLL_FAILURES")
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&v| v >= 1)
            .unwrap_or(3);
        let health_stale_windows = env
            .get_non_empty("HEALTH_STALE_WINDOWS")
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&v| v >= 1)
            .unwrap_or(3);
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
            cost_engine_url,
            prefer_existing_engine,
            rate_card,
            cost_allocation_path,
            prometheus_url,
            prometheus_bundled,
            cadvisor_job,
            window_seconds,
            poll_interval_seconds,
            engine_settle_seconds,
            lookback_windows,
            include_idle,
            ship_batch_size,
            export_max_retries,
            currency,
            rediscovery_seconds,
            failures_before_rediscovery,
            health_max_poll_failures,
            health_stale_windows,
            kubernetes_api_url,
            kubernetes_token_path,
            kubernetes_ca_path,
        })
    }

    /// Returns `true` when `COST_ENGINE_URL` requests cluster auto-discovery (`"auto"`).
    pub fn is_auto_engine(&self) -> bool {
        self.cost_engine_url.eq_ignore_ascii_case("auto")
    }
}

// ============================================================================
// Wire Types (OpenCost/Kubecost Allocation & OneUptime Ingest Payload)
// ============================================================================

/// Properties sub-object on an OpenCost / Kubecost allocation.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EngineAllocationProperties {
    /// Cluster name.
    pub cluster: Option<String>,
    /// Node name.
    pub node: Option<String>,
    /// Container name.
    pub container: Option<String>,
    /// Controller name.
    pub controller: Option<String>,
    /// Controller kind (`Deployment`, `StatefulSet`, ...).
    #[serde(rename = "controllerKind")]
    pub controller_kind: Option<String>,
    /// Namespace.
    pub namespace: Option<String>,
    /// Pod name.
    pub pod: Option<String>,
    /// Cloud provider ID.
    #[serde(rename = "providerID")]
    pub provider_id: Option<String>,
    /// Kubernetes labels.
    pub labels: Option<BTreeMap<String, String>>,
}

/// Time window block inside an engine allocation.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EngineWindow {
    /// Window start timestamp.
    pub start: Option<String>,
    /// Window end timestamp.
    pub end: Option<String>,
}

/// Raw allocation object returned by OpenCost / Kubecost (with singular `ramByte*` wire names).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineAllocation {
    /// Allocation name (may be `__idle__` or `__unallocated__`).
    pub name: Option<String>,
    /// Workload properties.
    pub properties: Option<EngineAllocationProperties>,
    /// Window bounds.
    pub window: Option<EngineWindow>,
    /// Alternate top-level start.
    pub start: Option<String>,
    /// Alternate top-level end.
    pub end: Option<String>,

    /// CPU core-hours.
    pub cpu_core_hours: Option<f64>,
    /// Average CPU cores requested.
    pub cpu_core_request_average: Option<f64>,
    /// Average CPU cores used.
    pub cpu_core_usage_average: Option<f64>,
    /// Average CPU core limit.
    pub cpu_core_limit_average: Option<f64>,
    /// CPU cost.
    pub cpu_cost: Option<f64>,
    /// CPU billing reconciliation adjustment.
    pub cpu_cost_adjustment: Option<f64>,
    /// GPU hours.
    pub gpu_hours: Option<f64>,
    /// GPU cost.
    pub gpu_cost: Option<f64>,
    /// GPU billing adjustment.
    pub gpu_cost_adjustment: Option<f64>,
    /// RAM byte-hours.
    pub ram_byte_hours: Option<f64>,
    /// Singular `ramByteRequestAverage` wire name on OpenCost/Kubecost.
    pub ram_byte_request_average: Option<f64>,
    /// Singular `ramByteUsageAverage` wire name on OpenCost/Kubecost.
    pub ram_byte_usage_average: Option<f64>,
    /// Singular `ramByteLimitAverage` wire name on OpenCost/Kubecost.
    pub ram_byte_limit_average: Option<f64>,
    /// RAM cost.
    pub ram_cost: Option<f64>,
    /// RAM billing adjustment.
    pub ram_cost_adjustment: Option<f64>,
    /// Persistent volume byte-hours.
    pub pv_byte_hours: Option<f64>,
    /// PV cost.
    pub pv_cost: Option<f64>,
    /// PV billing adjustment.
    pub pv_cost_adjustment: Option<f64>,
    /// Network cost.
    pub network_cost: Option<f64>,
    /// Network billing adjustment.
    pub network_cost_adjustment: Option<f64>,
    /// Load balancer cost.
    pub load_balancer_cost: Option<f64>,
    /// Load balancer billing adjustment.
    pub load_balancer_cost_adjustment: Option<f64>,
    /// Shared cost.
    pub shared_cost: Option<f64>,
    /// External cost.
    pub external_cost: Option<f64>,
    /// Total cost.
    pub total_cost: Option<f64>,
    /// CPU efficiency.
    pub cpu_efficiency: Option<f64>,
    /// RAM efficiency.
    pub ram_efficiency: Option<f64>,
    /// Total efficiency.
    pub total_efficiency: Option<f64>,
}

/// Normalized ingest row sent to OneUptime (`ramBytes*` plural field names).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesCostAllocationIngestRow {
    /// Window start ISO-8601 timestamp.
    pub window_start: String,
    /// Window end ISO-8601 timestamp.
    pub window_end: String,
    /// Namespace (or `__idle__` / `__unallocated__`).
    pub namespace: String,
    /// Controller kind (blank on sentinels).
    pub controller_kind: String,
    /// Controller name (blank on sentinels).
    pub controller_name: String,
    /// Pod name (blank on sentinels).
    pub pod_name: String,
    /// Container name (blank on sentinels).
    pub container_name: String,
    /// Node name (blank on sentinels).
    pub node_name: String,
    /// Cloud provider ID.
    pub provider_id: String,
    /// Kubernetes labels.
    pub labels: BTreeMap<String, String>,

    /// CPU core-hours.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_core_hours: Option<f64>,
    /// Average CPU requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_core_request_average: Option<f64>,
    /// Average CPU used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_core_usage_average: Option<f64>,
    /// Average CPU limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_core_limit_average: Option<f64>,
    /// GPU hours.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_hours: Option<f64>,
    /// RAM byte-hours.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ram_byte_hours: Option<f64>,
    /// Plural `ramBytesRequestAverage`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ram_bytes_request_average: Option<f64>,
    /// Plural `ramBytesUsageAverage`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ram_bytes_usage_average: Option<f64>,
    /// Plural `ramBytesLimitAverage`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ram_bytes_limit_average: Option<f64>,
    /// Peak working-set memory bytes from Prometheus.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ram_bytes_usage_max: Option<f64>,
    /// Persistent volume byte-hours.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pv_byte_hours: Option<f64>,

    /// CPU cost (with adjustment).
    pub cpu_cost: f64,
    /// GPU cost (with adjustment).
    pub gpu_cost: f64,
    /// RAM cost (with adjustment).
    pub ram_cost: f64,
    /// PV cost (with adjustment).
    pub pv_cost: f64,
    /// Network cost (with adjustment).
    pub network_cost: f64,
    /// Load balancer cost (with adjustment).
    pub load_balancer_cost: f64,
    /// Shared cost.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shared_cost: Option<f64>,
    /// External cost.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_cost: Option<f64>,
    /// Total cost.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_cost: Option<f64>,

    /// CPU efficiency.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_efficiency: Option<f64>,
    /// RAM efficiency.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ram_efficiency: Option<f64>,
    /// Total efficiency.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_efficiency: Option<f64>,
}

/// Engine metadata attached to each ingest chunk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesCostEngineInfo {
    /// `"Kubecost"` or `"OpenCost"`.
    pub engine: String,
    /// `<namespace>/<service>` when discovered, else `""`.
    pub service: String,
    /// Whether bundled engine is unused.
    pub bundled_engine_unused: bool,
    /// Pricing source label.
    pub pricing_source: String,
    /// Cloud pricing provider label.
    pub pricing_provider: String,
    /// Memory peaks origin (`"engine"`, `"bundled"`, `"configured"`, or `""`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_peaks_from: Option<String>,
}

/// Batch payload posted to `/telemetry/kubernetes-cost/ingest`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesCostIngestPayload {
    /// Cluster name.
    pub cluster_name: String,
    /// Currency code (e.g., `"USD"`).
    pub currency: String,
    /// Deterministic SHA-256[:32] shipment ID.
    pub shipment_id: String,
    /// Zero-based chunk index within the shipment.
    pub shipment_chunk: usize,
    /// Optional engine info.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_engine: Option<KubernetesCostEngineInfo>,
    /// Set to `true` for billing-reconciled correction shipments.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correction: Option<bool>,
    /// Allocation rows in deterministic order.
    pub allocations: Vec<KubernetesCostAllocationIngestRow>,
}

// ============================================================================
// Pure Mapping, Peak Join, Fingerprinting & Shipment Construction
// ============================================================================

fn identity_field(raw: Option<&str>) -> String {
    match raw {
        Some(v) if !v.is_empty() && !SENTINEL_NAMES.contains(&v) => v.to_string(),
        _ => String::new(),
    }
}

/// Maps one OpenCost/Kubecost allocation into a normalized [`KubernetesCostAllocationIngestRow`].
pub fn map_allocation_to_row(
    allocation: &EngineAllocation,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
) -> KubernetesCostAllocationIngestRow {
    let props = allocation.properties.as_ref();
    let mut namespace = props.and_then(|p| p.namespace.clone()).unwrap_or_default();
    if namespace.is_empty() {
        if let Some(name) = allocation.name.as_deref() {
            if let Some(&sentinel) = SENTINEL_NAMES
                .iter()
                .find(|&&s| name == s || name.contains(s))
            {
                namespace = sentinel.to_string();
            }
        }
    }

    let ws = allocation
        .window
        .as_ref()
        .and_then(|w| w.start.clone())
        .or_else(|| allocation.start.clone())
        .unwrap_or_else(|| window_start.to_rfc3339_opts(SecondsFormat::Millis, true));
    let we = allocation
        .window
        .as_ref()
        .and_then(|w| w.end.clone())
        .or_else(|| allocation.end.clone())
        .unwrap_or_else(|| window_end.to_rfc3339_opts(SecondsFormat::Millis, true));

    KubernetesCostAllocationIngestRow {
        window_start: ws,
        window_end: we,
        namespace,
        controller_kind: identity_field(props.and_then(|p| p.controller_kind.as_deref())),
        controller_name: identity_field(props.and_then(|p| p.controller.as_deref())),
        pod_name: identity_field(props.and_then(|p| p.pod.as_deref())),
        container_name: identity_field(props.and_then(|p| p.container.as_deref())),
        node_name: identity_field(props.and_then(|p| p.node.as_deref())),
        provider_id: props
            .and_then(|p| p.provider_id.clone())
            .unwrap_or_default(),
        labels: props.and_then(|p| p.labels.clone()).unwrap_or_default(),

        cpu_core_hours: allocation.cpu_core_hours,
        cpu_core_request_average: allocation.cpu_core_request_average,
        cpu_core_usage_average: allocation.cpu_core_usage_average,
        cpu_core_limit_average: allocation.cpu_core_limit_average,
        gpu_hours: allocation.gpu_hours,
        ram_byte_hours: allocation.ram_byte_hours,
        // Singular wire name -> plural OneUptime ingest name
        ram_bytes_request_average: allocation.ram_byte_request_average,
        ram_bytes_usage_average: allocation.ram_byte_usage_average,
        ram_bytes_limit_average: allocation.ram_byte_limit_average,
        ram_bytes_usage_max: None,
        pv_byte_hours: allocation.pv_byte_hours,

        cpu_cost: allocation.cpu_cost.unwrap_or(0.0)
            + allocation.cpu_cost_adjustment.unwrap_or(0.0),
        gpu_cost: allocation.gpu_cost.unwrap_or(0.0)
            + allocation.gpu_cost_adjustment.unwrap_or(0.0),
        ram_cost: allocation.ram_cost.unwrap_or(0.0)
            + allocation.ram_cost_adjustment.unwrap_or(0.0),
        pv_cost: allocation.pv_cost.unwrap_or(0.0) + allocation.pv_cost_adjustment.unwrap_or(0.0),
        network_cost: allocation.network_cost.unwrap_or(0.0)
            + allocation.network_cost_adjustment.unwrap_or(0.0),
        load_balancer_cost: allocation.load_balancer_cost.unwrap_or(0.0)
            + allocation.load_balancer_cost_adjustment.unwrap_or(0.0),
        shared_cost: allocation.shared_cost,
        external_cost: allocation.external_cost,
        total_cost: allocation.total_cost,

        cpu_efficiency: allocation.cpu_efficiency,
        ram_efficiency: allocation.ram_efficiency,
        total_efficiency: allocation.total_efficiency,
    }
}

/// Shared NUL-delimited identity key for joining Prometheus peaks onto allocation rows.
pub fn peak_key(namespace: &str, pod_name: &str, container_name: &str) -> String {
    format!("{namespace}\0{pod_name}\0{container_name}")
}

/// Attaches per-container working-set peak RAM bytes onto matching allocation rows.
pub fn attach_memory_peaks(
    rows: &mut [KubernetesCostAllocationIngestRow],
    peaks: &HashMap<String, f64>,
) {
    if peaks.is_empty() {
        return;
    }
    for row in rows {
        if row.namespace.is_empty() || row.pod_name.is_empty() || row.container_name.is_empty() {
            continue;
        }
        let key = peak_key(&row.namespace, &row.pod_name, &row.container_name);
        if let Some(&peak) = peaks.get(&key) {
            row.ram_bytes_usage_max = Some(peak);
        }
    }
}

/// Floors epoch milliseconds to the `window_seconds` grid.
pub fn floor_to_window_ms(now_ms: i64, window_seconds: i64) -> i64 {
    let window_ms = window_seconds.max(1) * 1000;
    now_ms.div_euclid(window_ms) * window_ms
}

/// Builds the exact PromQL query for per-container working-set peak RAM bytes.
pub fn build_memory_peak_promql(
    cadvisor_job: &str,
    cluster_selector: Option<(&str, &str)>,
    window_seconds: i64,
) -> String {
    let mut selectors = vec![
        // A JSON string literal is a valid PromQL double-quoted label value.
        format!("job={}", Value::from(cadvisor_job)),
        r#"container!="""#.to_string(),
        r#"container!="POD""#.to_string(),
    ];
    if let Some((label, val)) = cluster_selector {
        selectors.push(format!("{label}={}", Value::from(val)));
    }
    format!(
        "max by (namespace, pod, container) (max_over_time(container_memory_working_set_bytes{{{}}}[{}s]))",
        selectors.join(","),
        window_seconds.max(1)
    )
}

fn row_identity(row: &KubernetesCostAllocationIngestRow) -> String {
    [
        row.window_start.as_str(),
        row.window_end.as_str(),
        row.namespace.as_str(),
        row.controller_kind.as_str(),
        row.controller_name.as_str(),
        row.pod_name.as_str(),
        row.container_name.as_str(),
    ]
    .join("\0")
}

fn finite_or_zero(v: f64) -> f64 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

fn write_cost_1e9(value: f64) -> String {
    let rounded = (finite_or_zero(value) * 1e9).round() / 1e9;
    // Match JavaScript String(0) vs -0
    if rounded == 0.0 {
        "0".to_string()
    } else {
        format!("{rounded}")
    }
}

/// Collapses rows with duplicate `(window, namespace, controller, pod, container)`
/// identity by summing the 9 cost fields and 4 resource-hour fields.
pub fn collapse_by_identity(
    rows: &[KubernetesCostAllocationIngestRow],
) -> Vec<KubernetesCostAllocationIngestRow> {
    let mut map: BTreeMap<String, KubernetesCostAllocationIngestRow> = BTreeMap::new();
    for row in rows {
        let key = row_identity(row);
        if let Some(existing) = map.get_mut(&key) {
            existing.cpu_cost = finite_or_zero(existing.cpu_cost) + finite_or_zero(row.cpu_cost);
            existing.gpu_cost = finite_or_zero(existing.gpu_cost) + finite_or_zero(row.gpu_cost);
            existing.ram_cost = finite_or_zero(existing.ram_cost) + finite_or_zero(row.ram_cost);
            existing.pv_cost = finite_or_zero(existing.pv_cost) + finite_or_zero(row.pv_cost);
            existing.network_cost =
                finite_or_zero(existing.network_cost) + finite_or_zero(row.network_cost);
            existing.load_balancer_cost = finite_or_zero(existing.load_balancer_cost)
                + finite_or_zero(row.load_balancer_cost);
            existing.shared_cost = Some(
                finite_or_zero(existing.shared_cost.unwrap_or(0.0))
                    + finite_or_zero(row.shared_cost.unwrap_or(0.0)),
            );
            existing.external_cost = Some(
                finite_or_zero(existing.external_cost.unwrap_or(0.0))
                    + finite_or_zero(row.external_cost.unwrap_or(0.0)),
            );
            existing.total_cost = Some(
                finite_or_zero(existing.total_cost.unwrap_or(0.0))
                    + finite_or_zero(row.total_cost.unwrap_or(0.0)),
            );
            existing.cpu_core_hours = Some(
                finite_or_zero(existing.cpu_core_hours.unwrap_or(0.0))
                    + finite_or_zero(row.cpu_core_hours.unwrap_or(0.0)),
            );
            existing.gpu_hours = Some(
                finite_or_zero(existing.gpu_hours.unwrap_or(0.0))
                    + finite_or_zero(row.gpu_hours.unwrap_or(0.0)),
            );
            existing.ram_byte_hours = Some(
                finite_or_zero(existing.ram_byte_hours.unwrap_or(0.0))
                    + finite_or_zero(row.ram_byte_hours.unwrap_or(0.0)),
            );
            existing.pv_byte_hours = Some(
                finite_or_zero(existing.pv_byte_hours.unwrap_or(0.0))
                    + finite_or_zero(row.pv_byte_hours.unwrap_or(0.0)),
            );
        } else {
            map.insert(key, row.clone());
        }
    }
    map.into_values().collect()
}

/// Computes the 32-hex-char SHA-256 `correctionFingerprint` over the 9 cost fields
/// rounded to `1e-9` (order-independent, mirrors `EngineCorrections.ts`).
pub fn correction_fingerprint(rows: &[KubernetesCostAllocationIngestRow]) -> String {
    let mut entries: Vec<String> = collapse_by_identity(rows)
        .into_iter()
        .map(|row| {
            [
                row_identity(&row),
                write_cost_1e9(row.cpu_cost),
                write_cost_1e9(row.gpu_cost),
                write_cost_1e9(row.ram_cost),
                write_cost_1e9(row.pv_cost),
                write_cost_1e9(row.network_cost),
                write_cost_1e9(row.load_balancer_cost),
                write_cost_1e9(row.shared_cost.unwrap_or(0.0)),
                write_cost_1e9(row.external_cost.unwrap_or(0.0)),
                write_cost_1e9(row.total_cost.unwrap_or(0.0)),
            ]
            .join("\0")
        })
        .collect();
    entries.sort();
    let mut hasher = Sha256::new();
    for entry in entries {
        hasher.update(entry.as_bytes());
        hasher.update(b"\n");
    }
    let full = hex::encode(hasher.finalize());
    full[..32].to_string()
}

/// Deterministic shipment containing a 32-hex-char `id` and codepoint-sorted rows.
#[derive(Debug, Clone)]
pub struct CostShipment {
    /// Content hash (`SHA-256[:32]`) shared across all chunks of the window.
    pub id: String,
    /// Rows sorted deterministically by row identity.
    pub rows: Vec<KubernetesCostAllocationIngestRow>,
}

/// Builds a deterministic [`CostShipment`] matching `agents/KubernetesCostAgent/Shipment.ts`.
pub fn build_shipment(
    rows: Vec<KubernetesCostAllocationIngestRow>,
    correction: bool,
) -> CostShipment {
    let mut identified: Vec<(String, KubernetesCostAllocationIngestRow)> =
        rows.into_iter().map(|r| (row_identity(&r), r)).collect();
    identified.sort_by(|a, b| a.0.cmp(&b.0));

    let mut hasher = Sha256::new();
    if correction {
        let sorted_rows: Vec<KubernetesCostAllocationIngestRow> =
            identified.iter().map(|(_, r)| r.clone()).collect();
        let fp = correction_fingerprint(&sorted_rows);
        hasher.update(b"correction\n");
        hasher.update(fp.as_bytes());
        hasher.update(b"\n");
    }
    for (key, _) in &identified {
        hasher.update(key.as_bytes());
        hasher.update(b"\n");
    }
    let full = hex::encode(hasher.finalize());
    CostShipment {
        id: full[..32].to_string(),
        rows: identified.into_iter().map(|(_, r)| r).collect(),
    }
}

// ============================================================================
// Cost Engine Client, Prometheus Client & Cost Shipper
// ============================================================================

fn to_engine_timestamp(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Secs, true)
}

#[derive(Debug, Deserialize)]
struct EngineAllocationEnvelope {
    data: Option<Vec<Option<HashMap<String, EngineAllocation>>>>,
}

/// OpenCost / Kubecost Allocation API client with automatic path detection.
#[derive(Debug)]
pub struct CostEngineClient {
    base_url: String,
    detected_path: Option<String>,
    include_idle: bool,
    http: Client,
}

impl CostEngineClient {
    /// Creates a new `CostEngineClient`.
    pub fn new(
        base_url: impl Into<String>,
        allocation_path: Option<String>,
        include_idle: bool,
        http: Client,
    ) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            detected_path: allocation_path.filter(|s| !s.is_empty()),
            include_idle,
            http,
        }
    }

    /// Returns `"Kubecost"`, `"OpenCost"`, or `None` before detection.
    pub fn engine_kind(&self) -> Option<&'static str> {
        let path = self.detected_path.as_deref()?;
        if path.starts_with("/model/") {
            Some("Kubecost")
        } else {
            Some("OpenCost")
        }
    }

    /// Returns the detected or configured allocation path.
    pub fn detected_path(&self) -> Option<&str> {
        self.detected_path.as_deref()
    }

    /// Fetches container-granularity allocations for one closed window, probing
    /// `/model/allocation`, `/allocation/compute`, `/allocation` until one answers.
    pub async fn fetch_allocations(
        &mut self,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> AgentResult<Vec<EngineAllocation>> {
        let window_param = format!(
            "{},{}",
            to_engine_timestamp(window_start),
            to_engine_timestamp(window_end)
        );
        let paths: Vec<String> = match &self.detected_path {
            Some(p) => vec![p.clone()],
            None => CANDIDATE_ALLOCATION_PATHS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        };

        let mut last_err = None;
        for path in paths {
            let mut url = Url::parse(&format!("{}{path}", self.base_url))
                .map_err(|e| AgentError::Http(format!("invalid cost engine URL: {e}")))?;
            {
                let mut q = url.query_pairs_mut();
                q.append_pair("window", &window_param);
                q.append_pair("accumulate", "true");
                if self.include_idle {
                    q.append_pair("includeIdle", "true");
                }
                if path.starts_with("/model/") {
                    q.append_pair("aggregate", CONTAINER_AGGREGATE);
                }
            }
            match self.http.get(url).send().await {
                Ok(resp) => {
                    let status = resp.status();
                    if status == StatusCode::NOT_FOUND && self.detected_path.is_none() {
                        continue;
                    }
                    let body = resp.text().await.unwrap_or_default();
                    if !status.is_success() {
                        last_err = Some(AgentError::Http(format!(
                            "cost engine HTTP {} for {path}: {}",
                            status.as_u16(),
                            body.chars().take(200).collect::<String>()
                        )));
                        continue;
                    }
                    let parsed: EngineAllocationEnvelope = serde_json::from_str(&body)
                        .map_err(|e| AgentError::Http(format!("cost engine JSON error: {e}")))?;
                    let Some(sets) = parsed.data else {
                        last_err = Some(AgentError::Http(format!(
                            "cost engine response for {path} has no data array"
                        )));
                        continue;
                    };
                    if self.detected_path.is_none() {
                        self.detected_path = Some(path);
                    }
                    let mut out = Vec::new();
                    for set in sets.into_iter().flatten() {
                        out.extend(set.into_values());
                    }
                    return Ok(out);
                }
                Err(err) => {
                    last_err = Some(AgentError::Http(format!(
                        "cost engine request error: {err}"
                    )));
                }
            }
        }
        Err(last_err.unwrap_or_else(|| {
            AgentError::Http(format!(
                "cost engine at {} did not answer any known allocation path",
                self.base_url
            ))
        }))
    }

    /// Queries Kubecost's `/model/clusters/status` (best-effort) for `lastCollectedTime`.
    pub async fn fetch_cluster_last_collected_time(&self) -> Option<DateTime<Utc>> {
        let url = format!("{}/model/clusters/status", self.base_url);
        let resp = self.http.get(&url).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let body: Value = resp.json().await.ok()?;
        parse_kubecost_last_collected(&body)
    }
}

/// Extracts the most recent `lastCollectedTime` from Kubecost `/model/clusters/status`.
pub fn parse_kubecost_last_collected(body: &Value) -> Option<DateTime<Utc>> {
    let mut latest: Option<DateTime<Utc>> = None;
    let mut inspect = |item: &Value| {
        for key in ["lastCollectedTime", "lastUpdated", "end"] {
            if let Some(raw) = item.get(key).and_then(Value::as_str) {
                if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
                    let utc = dt.with_timezone(&Utc);
                    latest = Some(latest.map_or(utc, |prev| prev.max(utc)));
                }
            }
        }
    };
    if let Some(arr) = body.get("data").and_then(Value::as_array) {
        for item in arr {
            inspect(item);
        }
    } else if let Some(obj) = body.get("data").and_then(Value::as_object) {
        for item in obj.values() {
            inspect(item);
        }
    }
    latest
}

// ============================================================================
// CostEngineResolver, EngineCollection, EngineCorrections, EngineMetrics & Health
// ============================================================================

/// Discovered or configured OpenCost/Kubecost engine descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredCostEngine {
    /// Base URL for allocation requests (no trailing slash).
    pub base_url: String,
    /// Engine kind (`"Kubecost"` or `"OpenCost"`).
    pub engine: String,
    /// `<namespace>/<service>` when discovered in-cluster, else `""`.
    pub service: String,
    /// Candidate price-metrics `/metrics` URLs to probe for `/scrape-targets`.
    pub candidate_metrics_urls: Vec<String>,
    /// Whether the chart's bundled OpenCost was bypassed in favor of this existing engine.
    pub bundled_engine_unused: bool,
}

/// Scans a Kubernetes `/api/v1/services` response for existing Kubecost/OpenCost Services,
/// excluding OneUptime's own bundled chart services (`app.kubernetes.io/part-of=oneuptime`).
/// Kubecost candidates are prioritized before OpenCost.
pub fn discover_cost_engine_candidates(services_json: &Value) -> Vec<DiscoveredCostEngine> {
    let Some(items) = services_json.get("items").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut ranked: Vec<(u8, String, String, DiscoveredCostEngine)> = Vec::new();
    for item in items {
        let Some(ns) = item.pointer("/metadata/namespace").and_then(Value::as_str) else {
            continue;
        };
        let Some(name) = item.pointer("/metadata/name").and_then(Value::as_str) else {
            continue;
        };
        let labels = item.pointer("/metadata/labels").and_then(Value::as_object);
        let is_oneuptime = labels
            .and_then(|m| m.get("app.kubernetes.io/part-of"))
            .and_then(Value::as_str)
            .is_some_and(|v| v.eq_ignore_ascii_case("oneuptime"));
        if is_oneuptime {
            continue;
        }
        let app_label = labels
            .and_then(|m| {
                m.get("app.kubernetes.io/name")
                    .or_else(|| m.get("app"))
                    .and_then(Value::as_str)
            })
            .unwrap_or("");
        let combined = format!(
            "{} {}",
            name.to_ascii_lowercase(),
            app_label.to_ascii_lowercase()
        );
        let (priority, engine) = if combined.contains("kubecost")
            || combined.contains("cost-analyzer")
            || combined.contains("cost-model")
        {
            (0u8, "Kubecost")
        } else if combined.contains("opencost") {
            (1u8, "OpenCost")
        } else {
            continue;
        };
        let ports: Vec<u16> = item
            .pointer("/spec/ports")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|p| p.get("port").and_then(Value::as_u64))
                    .filter_map(|p| u16::try_from(p).ok())
                    .collect()
            })
            .unwrap_or_default();
        if ports.is_empty() {
            continue;
        }
        let alloc_port = [9090u16, 9003, 9001, 80]
            .into_iter()
            .find(|p| ports.contains(p))
            .unwrap_or(ports[0]);
        let host = format!("{name}.{ns}.svc.cluster.local");
        let base_url = format!("http://{host}:{alloc_port}");
        let mut metrics_urls = Vec::new();
        for p in [9003u16, 9001, 9090, 80] {
            if ports.contains(&p) {
                metrics_urls.push(format!("http://{host}:{p}/metrics"));
            }
        }
        if metrics_urls.is_empty() {
            metrics_urls.push(format!("http://{host}:{alloc_port}/metrics"));
        }
        ranked.push((
            priority,
            ns.to_string(),
            name.to_string(),
            DiscoveredCostEngine {
                base_url,
                engine: engine.to_string(),
                service: format!("{ns}/{name}"),
                candidate_metrics_urls: metrics_urls,
                bundled_engine_unused: false,
            },
        ));
    }
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    ranked.into_iter().map(|(_, _, _, e)| e).collect()
}

/// Evaluates whether a Kubecost allocation hour is complete enough to ship (`EngineCollection.ts`).
///
/// Kubecost often holds only the first 15–20 minutes of an hour shortly after the hour closes.
/// Holds the window until either `cluster_last_collected >= window_end - 60s`, the maximum
/// allocation `end` reaches `window_end - 60s`, or `max_hold` (3h) has elapsed past `window_end`.
pub fn is_kubecost_window_complete(
    allocs: &[EngineAllocation],
    window_end: DateTime<Utc>,
    cluster_last_collected: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    max_hold: Duration,
) -> bool {
    let max_hold_chrono =
        chrono::Duration::from_std(max_hold).unwrap_or(chrono::Duration::hours(3));
    if now >= window_end + max_hold_chrono {
        return true;
    }
    let threshold = window_end - chrono::Duration::seconds(60);
    if let Some(collected) = cluster_last_collected {
        if collected < threshold {
            return false;
        }
    }
    let mut max_alloc_end: Option<DateTime<Utc>> = None;
    for alloc in allocs {
        let raw_end = alloc
            .window
            .as_ref()
            .and_then(|w| w.end.as_deref())
            .or(alloc.end.as_deref());
        if let Some(raw) = raw_end {
            if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
                let utc = dt.with_timezone(&Utc);
                max_alloc_end = Some(max_alloc_end.map_or(utc, |prev| prev.max(utc)));
            }
        }
    }
    match max_alloc_end {
        Some(end) => end >= threshold,
        None => true,
    }
}

/// Tracks shipped Kubecost windows to re-read at 36h, 47h, and 96h for cloud-bill reconciliation.
#[derive(Debug, Default)]
pub struct CorrectionTracker {
    pending: BTreeMap<i64, PendingCorrectionWindow>,
    windows_corrected: u64,
    last_error: Option<String>,
}

#[derive(Debug, Clone)]
struct PendingCorrectionWindow {
    window_start_ms: i64,
    window_end_ms: i64,
    last_fingerprint: String,
    next_stage: usize,
}

impl CorrectionTracker {
    /// Registers a freshly shipped window for future billing-reconciliation reads.
    pub fn record_shipped(
        &mut self,
        window_start_ms: i64,
        window_end_ms: i64,
        fingerprint: String,
    ) {
        self.pending.insert(
            window_end_ms,
            PendingCorrectionWindow {
                window_start_ms,
                window_end_ms,
                last_fingerprint: fingerprint,
                next_stage: 0,
            },
        );
    }

    /// Returns up to `max_count` due windows `(window_start_ms, window_end_ms)`,
    /// prioritizing windows nearing Kubecost's 49h hourly retention horizon.
    pub fn due_windows(&mut self, now_ms: i64, max_count: usize) -> Vec<(i64, i64)> {
        let last_age = *CORRECTION_READ_AGES_MS.last().unwrap_or(&(96 * HOUR_MS));
        let expire_age = last_age + CORRECTION_GRACE_MS;
        self.pending
            .retain(|_, w| now_ms.saturating_sub(w.window_end_ms) <= expire_age);

        let mut due: Vec<(bool, i64, i64)> = Vec::new();
        for w in self.pending.values() {
            let Some(&read_age) = CORRECTION_READ_AGES_MS.get(w.next_stage) else {
                continue;
            };
            let age = now_ms.saturating_sub(w.window_end_ms);
            if age >= read_age {
                let urgent = age <= KUBECOST_HOURLY_RETENTION_MS
                    && KUBECOST_HOURLY_RETENTION_MS.saturating_sub(age) <= 4 * HOUR_MS;
                due.push((urgent, w.window_start_ms, w.window_end_ms));
            }
        }
        due.sort_by(|a, b| b.0.cmp(&a.0).then(a.2.cmp(&b.2)));
        due.into_iter()
            .take(max_count)
            .map(|(_, ws, we)| (ws, we))
            .collect()
    }

    /// Advances a checked window's reconciliation stage. Returns `true` when the cost
    /// fingerprint changed (requiring a `correction: true` shipment).
    pub fn record_checked(&mut self, window_end_ms: i64, new_fingerprint: String) -> bool {
        let Some(entry) = self.pending.get_mut(&window_end_ms) else {
            return false;
        };
        let changed = entry.last_fingerprint != new_fingerprint;
        if changed {
            entry.last_fingerprint = new_fingerprint;
            self.windows_corrected = self.windows_corrected.saturating_add(1);
        }
        entry.next_stage += 1;
        if entry.next_stage >= CORRECTION_READ_AGES_MS.len() {
            self.pending.remove(&window_end_ms);
        }
        self.last_error = None;
        changed
    }

    /// Records a reconciliation read or ship error.
    pub fn record_error(&mut self, err: String) {
        self.last_error = Some(err);
    }

    /// Returns the `/healthz` `costCorrections` snapshot.
    pub fn health_summary(&self) -> CostCorrectionsHealth {
        CostCorrectionsHealth {
            windows_to_read_again: self.pending.len(),
            windows_corrected: self.windows_corrected,
            last_correction_error: self.last_error.clone(),
        }
    }
}

/// Evaluates whether the cost agent is healthy (`200`) or degraded (`503`), matching
/// `agents/KubernetesCostAgent/Health.ts:26-58,67-141`.
#[allow(clippy::too_many_arguments)]
pub fn assess_cost_health(
    consecutive_poll_failures: u32,
    consecutive_ship_failures: u32,
    max_poll_failures: u32,
    last_shipped_end_ms: Option<i64>,
    latest_closed_end_ms: i64,
    window_ms: i64,
    stale_windows: u32,
    started_at_ms: i64,
    now_ms: i64,
    last_poll_error: Option<&str>,
    last_ship_error: Option<&str>,
) -> (bool, Vec<String>) {
    let mut reasons = Vec::new();
    if consecutive_poll_failures >= max_poll_failures {
        reasons.push(format!(
            "cost engine poll failed {consecutive_poll_failures} consecutive times{}",
            last_poll_error
                .map(|e| format!(": {e}"))
                .unwrap_or_default()
        ));
    }
    if consecutive_ship_failures >= max_poll_failures {
        reasons.push(format!(
            "cost ingest shipment failed {consecutive_ship_failures} consecutive times{}",
            last_ship_error
                .map(|e| format!(": {e}"))
                .unwrap_or_default()
        ));
    }
    let stale_threshold_ms = i64::from(stale_windows.max(1)).saturating_mul(window_ms.max(1000));
    match last_shipped_end_ms {
        Some(shipped_end) => {
            let lag = latest_closed_end_ms.saturating_sub(shipped_end);
            if lag >= stale_threshold_ms {
                reasons.push(format!(
                    "cost windows are stale by {} windows",
                    lag / window_ms.max(1000)
                ));
            }
        }
        None => {
            if now_ms.saturating_sub(started_at_ms) >= stale_threshold_ms {
                reasons
                    .push("no cost allocation window has been shipped since startup".to_string());
            }
        }
    }
    (reasons.is_empty(), reasons)
}

/// Builds a Prometheus `http_sd` [`ScrapeTargetGroup`] from a discovered metrics URL
/// (`http://host:port/metrics`).
pub fn scrape_target_from_metrics_url(
    metrics_url: &str,
    engine: &str,
) -> Option<ScrapeTargetGroup> {
    let parsed = Url::parse(metrics_url).ok()?;
    let host = parsed.host_str()?;
    let port = parsed.port_or_known_default()?;
    let mut labels = BTreeMap::new();
    labels.insert("__metrics_path__".to_string(), parsed.path().to_string());
    labels.insert("__scheme__".to_string(), parsed.scheme().to_string());
    labels.insert("cost_engine".to_string(), engine.to_ascii_lowercase());
    Some(ScrapeTargetGroup {
        targets: vec![format!("{host}:{port}")],
        labels,
    })
}

async fn probe_engine_metrics_url(http: &Client, candidates: &[String]) -> Result<String, String> {
    let mut tried = Vec::new();
    for url in candidates {
        match http.get(url).send().await {
            Ok(resp) if resp.status().is_success() => {
                let text = resp.text().await.unwrap_or_default();
                if text.contains("node_cpu_hourly_cost")
                    || text.contains("node_ram_hourly_cost")
                    || text.contains("pv_hourly_cost")
                    || text.contains("kubecost_")
                {
                    return Ok(url.clone());
                }
                tried.push(format!("{url} (no cost price metrics)"));
            }
            Ok(resp) => tried.push(format!("{url} (HTTP {})", resp.status().as_u16())),
            Err(err) => tried.push(format!("{url} ({err})")),
        }
    }
    Err(if tried.is_empty() {
        "no candidate metrics URLs".to_string()
    } else {
        tried.join("; ")
    })
}

fn build_k8s_discovery_client(ca_path: &str) -> AgentResult<Client> {
    let cluster_ca = fs::read(ca_path).unwrap_or_default();
    let builder = reqwest::Certificate::from_pem_bundle(&cluster_ca)
        .unwrap_or_default()
        .into_iter()
        .fold(
            Client::builder()
                .timeout(Duration::from_secs(15))
                .no_proxy(),
            reqwest::ClientBuilder::add_root_certificate,
        );
    builder
        .build()
        .map_err(|e| AgentError::Http(format!("k8s discovery client build failed: {e}")))
}

async fn discover_existing_engine_from_k8s(
    k8s_http: &Client,
    engine_http: &Client,
    api_base: &str,
    bearer: Option<&str>,
    cfg: &K8sCostConfig,
) -> Option<DiscoveredCostEngine> {
    let mut req = k8s_http.get(format!("{api_base}/api/v1/services"));
    if let Some(tok) = bearer {
        req = req.bearer_auth(tok);
    }
    let services_val: Value = req.send().await.ok()?.json().await.ok()?;
    let candidates = discover_cost_engine_candidates(&services_val);
    let now = Utc::now();
    let probe_end = Utc
        .timestamp_millis_opt(floor_to_window_ms(
            now.timestamp_millis(),
            cfg.window_seconds,
        ))
        .single()
        .unwrap_or(now);
    let probe_start = probe_end - chrono::Duration::seconds(cfg.window_seconds);

    for mut cand in candidates {
        let mut probe_client = CostEngineClient::new(
            cand.base_url.clone(),
            cfg.cost_allocation_path.clone(),
            cfg.include_idle,
            engine_http.clone(),
        );
        if probe_client
            .fetch_allocations(probe_start, probe_end)
            .await
            .is_ok()
        {
            if let Some(kind) = probe_client.engine_kind() {
                cand.engine = kind.to_string();
            }
            cand.bundled_engine_unused = !cfg.is_auto_engine() && cfg.prefer_existing_engine;
            return Some(cand);
        }
    }
    None
}

/// Fetches per-container peak working-set RAM bytes from Prometheus `/api/v1/query`.
/// Never fails the cost pipeline: returns an empty map on unreachable/erroring Prometheus.
pub async fn fetch_prometheus_memory_peaks(
    http: &Client,
    prometheus_url: &str,
    cadvisor_job: &str,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
) -> HashMap<String, f64> {
    let window_secs = (window_end.timestamp() - window_start.timestamp()).max(1);
    let promql = build_memory_peak_promql(cadvisor_job, None, window_secs);
    let Ok(mut url) = Url::parse(&format!(
        "{}/api/v1/query",
        prometheus_url.trim_end_matches('/')
    )) else {
        return HashMap::new();
    };
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("query", &promql);
        q.append_pair("time", &window_end.timestamp().to_string());
    }
    let Ok(resp) = http.get(url).send().await else {
        return HashMap::new();
    };
    if !resp.status().is_success() {
        return HashMap::new();
    }
    let Ok(parsed) = resp.json::<Value>().await else {
        return HashMap::new();
    };
    if parsed.get("status").and_then(Value::as_str) != Some("success") {
        return HashMap::new();
    }
    let mut peaks = HashMap::new();
    if let Some(results) = parsed.pointer("/data/result").and_then(Value::as_array) {
        for sample in results {
            let val = sample
                .pointer("/value/1")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<f64>().ok());
            let Some(v) = val else {
                continue;
            };
            if !v.is_finite() || v < 0.0 {
                continue;
            }
            let ns = sample
                .pointer("/metric/namespace")
                .and_then(Value::as_str)
                .unwrap_or("");
            let pod = sample
                .pointer("/metric/pod")
                .and_then(Value::as_str)
                .unwrap_or("");
            let container = sample
                .pointer("/metric/container")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !ns.is_empty() && !pod.is_empty() && !container.is_empty() {
                peaks.insert(peak_key(ns, pod, container), v);
            }
        }
    }
    peaks
}

/// Ships chunked gzipped cost allocation payloads to `POST <url>/telemetry/kubernetes-cost/ingest`.
pub struct CostShipper {
    endpoint: String,
    cluster_name: String,
    currency: String,
    token: String,
    batch_size: usize,
    max_retries: u32,
    http: Client,
    base_retry_delay: Duration,
}

impl std::fmt::Debug for CostShipper {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CostShipper")
            .field("endpoint", &self.endpoint)
            .field("cluster_name", &self.cluster_name)
            .field("currency", &self.currency)
            .field("token", &"[REDACTED]")
            .field("batch_size", &self.batch_size)
            .field("max_retries", &self.max_retries)
            .field("base_retry_delay", &self.base_retry_delay)
            .finish_non_exhaustive()
    }
}

impl CostShipper {
    /// Creates a new `CostShipper`.
    pub fn new(
        oneuptime_url: impl Into<String>,
        cluster_name: impl Into<String>,
        currency: impl Into<String>,
        token: impl Into<String>,
        batch_size: usize,
        max_retries: u32,
        http: Client,
    ) -> Self {
        Self {
            endpoint: format!(
                "{}/telemetry/kubernetes-cost/ingest",
                oneuptime_url.into().trim_end_matches('/')
            ),
            cluster_name: cluster_name.into(),
            currency: currency.into(),
            token: token.into(),
            batch_size: batch_size.clamp(1, MAX_SHIP_BATCH_SIZE),
            max_retries,
            http,
            base_retry_delay: Duration::from_millis(500),
        }
    }

    /// Overrides the base retry delay (for fast tests).
    pub fn with_base_retry_delay(mut self, delay: Duration) -> Self {
        self.base_retry_delay = delay;
        self
    }

    /// Builds a deterministic shipment, chunks it into `<= 5000`-row batches,
    /// and gzip-POSTs each chunk with `x-oneuptime-token`.
    pub async fn ship(
        &self,
        rows: Vec<KubernetesCostAllocationIngestRow>,
        cost_engine: Option<KubernetesCostEngineInfo>,
        correction: bool,
    ) -> AgentResult<String> {
        let shipment = build_shipment(rows, correction);
        for (idx, chunk) in shipment.rows.chunks(self.batch_size).enumerate() {
            let payload = KubernetesCostIngestPayload {
                cluster_name: self.cluster_name.clone(),
                currency: self.currency.clone(),
                shipment_id: shipment.id.clone(),
                shipment_chunk: idx,
                cost_engine: cost_engine.clone(),
                correction: if correction { Some(true) } else { None },
                allocations: chunk.to_vec(),
            };
            self.post_chunk(&payload).await?;
        }
        Ok(shipment.id)
    }

    async fn post_chunk(&self, payload: &KubernetesCostIngestPayload) -> AgentResult<()> {
        let raw = serde_json::to_vec(payload)?;
        let gzipped = gzip_bytes(&raw)?;
        // Every branch returns once `attempt` reaches `max_retries`, so the loop always ends.
        let mut attempt = 0u32;
        loop {
            match self
                .http
                .post(&self.endpoint)
                .header("Content-Type", "application/json")
                .header("Content-Encoding", "gzip")
                .header("x-oneuptime-token", &self.token)
                .body(gzipped.clone())
                .send()
                .await
            {
                Ok(resp) => {
                    let status = resp.status();
                    if status.is_success() {
                        let (rows, chunk) = (payload.allocations.len(), payload.shipment_chunk);
                        debug!(rows, chunk, "shipped k8s cost batch");
                        return Ok(());
                    }
                    let ra = parse_retry_after(
                        resp.headers()
                            .get("retry-after")
                            .and_then(|v| v.to_str().ok()),
                        Utc::now(),
                        MIN_RETRY_AFTER_SECS,
                        MAX_RETRY_AFTER_SECS,
                    );
                    let body = resp.text().await.unwrap_or_default();
                    let snippet: String = body.chars().take(200).collect();
                    if !is_retryable_status(status) {
                        return Err(AgentError::Http(format!(
                            "cost ingest rejected with permanent HTTP {}: {snippet}",
                            status.as_u16()
                        )));
                    }
                    if attempt >= self.max_retries {
                        return Err(AgentError::Http(format!(
                            "cost ingest failed HTTP {} after retries: {snippet}",
                            status.as_u16()
                        )));
                    }
                    let delay = compute_retry_delay(
                        attempt,
                        ra,
                        self.base_retry_delay,
                        Duration::from_secs(30),
                    );
                    tokio::time::sleep(delay).await;
                }
                Err(err) => {
                    if attempt >= self.max_retries {
                        return Err(AgentError::Http(format!(
                            "cost ingest transport error: {err}"
                        )));
                    }
                    let delay = compute_retry_delay(
                        attempt,
                        None,
                        self.base_retry_delay,
                        Duration::from_secs(30),
                    );
                    tokio::time::sleep(delay).await;
                }
            }
            attempt += 1;
        }
    }
}

/// Native Kubernetes Cost Collector (`--collector=k8s-cost`).
#[derive(Debug)]
pub struct K8sCostCollector {
    poll_interval_override: Option<Duration>,
}

impl Default for K8sCostCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl K8sCostCollector {
    /// Creates a `K8sCostCollector`.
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
}

#[async_trait]
impl Collector for K8sCostCollector {
    fn name(&self) -> &'static str {
        "k8s-cost"
    }

    async fn run(
        &self,
        ctx: CollectorContext,
        mut shutdown: watch::Receiver<bool>,
    ) -> AgentResult<()> {
        let cfg = K8sCostConfig::from_env(&ctx.env)?;
        let engine_http = build_in_cluster_http_client(COST_ENGINE_HTTP_TIMEOUT, false)?;
        let ship_http = build_http_client_with_proxy(
            ctx.config.http_proxy.as_deref(),
            ctx.config.https_proxy.as_deref(),
            ctx.config.no_proxy.as_deref(),
            Duration::from_secs(60),
            true,
        )?;
        let k8s_api_base = cfg.kubernetes_api_url.clone().or_else(|| {
            let host = ctx.env.get_non_empty("KUBERNETES_SERVICE_HOST")?;
            let port = ctx.env.get_non_empty("KUBERNETES_SERVICE_PORT")?;
            let formatted = if host.contains(':') && !host.starts_with('[') {
                format!("[{host}]")
            } else {
                host
            };
            Some(format!("https://{formatted}:{port}"))
        });
        let k8s_http = build_k8s_discovery_client(&cfg.kubernetes_ca_path).ok();

        let mut active_engine: Option<DiscoveredCostEngine> = None;
        let mut engine: Option<CostEngineClient> = None;
        let mut last_discovery_at: Option<Instant> = None;
        let rediscovery_interval = Duration::from_secs(cfg.rediscovery_seconds);

        let shipper = CostShipper::new(
            cfg.oneuptime_url.clone(),
            cfg.cluster_name.clone(),
            cfg.currency.clone(),
            cfg.ingestion_key.clone(),
            cfg.ship_batch_size,
            cfg.export_max_retries,
            ship_http,
        );

        let prom_origin = if cfg.prometheus_url.is_some() {
            if cfg.prometheus_bundled {
                Some(CostPrometheusHealth {
                    origin: "bundled".to_string(),
                    note: None,
                })
            } else {
                Some(CostPrometheusHealth {
                    origin: "configured".to_string(),
                    note: None,
                })
            }
        } else {
            None
        };
        ctx.health
            .set_cost_prometheus(cfg.prometheus_url.clone(), prom_origin, None);

        let interval = self
            .poll_interval_override
            .unwrap_or(Duration::from_secs(cfg.poll_interval_seconds));
        let mut tick = tokio::time::interval(interval);
        let started_at_ms = Utc::now().timestamp_millis();
        let mut last_shipped_end_ms: Option<i64> = None;
        let mut windows_completed = 0u64;
        let mut consecutive_poll_failures = 0u32;
        let mut consecutive_ship_failures = 0u32;
        let mut last_poll_error: Option<String> = None;
        let mut last_ship_error: Option<String> = None;
        let mut corrections = CorrectionTracker::default();

        loop {
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break;
                    }
                }
                _ = tick.tick() => {
                    let now_ms = Utc::now().timestamp_millis();
                    let latest_closed_end_ms = floor_to_window_ms(
                        now_ms - cfg.engine_settle_seconds * 1000,
                        cfg.window_seconds,
                    );
                    let window_ms = cfg.window_seconds * 1000;

                    let needs_discovery = engine.is_none()
                        || ((cfg.is_auto_engine() || cfg.prefer_existing_engine)
                            && (last_discovery_at.is_none_or(|t| t.elapsed() >= rediscovery_interval)
                                || consecutive_poll_failures >= cfg.failures_before_rediscovery));

                    if needs_discovery {
                        last_discovery_at = Some(Instant::now());
                        let mut discovered = None;
                        if cfg.is_auto_engine() || cfg.prefer_existing_engine {
                            if let (Some(api_base), Some(khttp)) = (k8s_api_base.as_deref(), k8s_http.as_ref()) {
                                let bearer = fs::read_to_string(&cfg.kubernetes_token_path)
                                    .ok()
                                    .map(|s| s.trim().to_string())
                                    .filter(|s| !s.is_empty());
                                discovered = discover_existing_engine_from_k8s(
                                    khttp,
                                    &engine_http,
                                    api_base,
                                    bearer.as_deref(),
                                    &cfg,
                                )
                                .await;
                            }
                        }
                        if discovered.is_none() && !cfg.is_auto_engine() {
                            let base = cfg.cost_engine_url.clone();
                            discovered = Some(DiscoveredCostEngine {
                                candidate_metrics_urls: vec![format!("{base}/metrics")],
                                base_url: base,
                                engine: "OpenCost".to_string(),
                                service: String::new(),
                                bundled_engine_unused: false,
                            });
                        }
                        if let Some(found) = discovered {
                            let metrics_res = probe_engine_metrics_url(
                                &engine_http,
                                &found.candidate_metrics_urls,
                            )
                            .await;
                            match metrics_res {
                                Ok(metrics_url) => {
                                    ctx.health.set_cost_engine_metrics(Some(metrics_url.clone()), None);
                                    if let Some(group) = scrape_target_from_metrics_url(&metrics_url, &found.engine) {
                                        ctx.health.set_scrape_targets(vec![group]);
                                    }
                                }
                                Err(err) => {
                                    ctx.health.set_cost_engine_metrics(None, Some(err));
                                    ctx.health.set_scrape_targets(Vec::new());
                                }
                            }
                            let client = CostEngineClient::new(
                                found.base_url.clone(),
                                cfg.cost_allocation_path.clone(),
                                cfg.include_idle,
                                engine_http.clone(),
                            );
                            ctx.health.set_cost_engine(
                                Some(found.base_url.clone()),
                                Some(CostEngineHealth {
                                    engine: found.engine.clone(),
                                    service: found.service.clone(),
                                    bundled_engine_unused: found.bundled_engine_unused,
                                    pricing_source: cfg
                                        .rate_card
                                        .clone()
                                        .unwrap_or_else(|| "unknown".to_string()),
                                    pricing_provider: String::new(),
                                }),
                            );
                            active_engine = Some(found);
                            engine = Some(client);
                        } else {
                            consecutive_poll_failures = consecutive_poll_failures.saturating_add(1);
                            let err_msg = "no OpenCost or Kubecost service found in cluster for COST_ENGINE_URL=auto".to_string();
                            last_poll_error = Some(err_msg.clone());
                            ctx.health.set_cost_engine(None, None);
                            ctx.health.set_cost_status(Some(err_msg), last_ship_error.clone(), windows_completed);
                            let (healthy, reasons) = assess_cost_health(
                                consecutive_poll_failures,
                                consecutive_ship_failures,
                                cfg.health_max_poll_failures,
                                last_shipped_end_ms,
                                latest_closed_end_ms,
                                window_ms,
                                cfg.health_stale_windows,
                                started_at_ms,
                                now_ms,
                                last_poll_error.as_deref(),
                                last_ship_error.as_deref(),
                            );
                            ctx.health.set_health(healthy, reasons);
                            continue;
                        }
                    }

                    let Some(eng_client) = engine.as_mut() else {
                        continue;
                    };

                    let mut next_end_ms = match last_shipped_end_ms {
                        Some(prev) => prev + window_ms,
                        None => latest_closed_end_ms - (cfg.lookback_windows - 1) * window_ms,
                    };
                    while next_end_ms <= latest_closed_end_ms {
                        let start_ms = next_end_ms - window_ms;
                        let Some(ws) = Utc.timestamp_millis_opt(start_ms).single() else {
                            break;
                        };
                        let Some(we) = Utc.timestamp_millis_opt(next_end_ms).single() else {
                            break;
                        };
                        match eng_client.fetch_allocations(ws, we).await {
                            Ok(allocs) => {
                                consecutive_poll_failures = 0;
                                last_poll_error = None;
                                let is_kubecost = eng_client.engine_kind() == Some("Kubecost");
                                if is_kubecost {
                                    let collected = eng_client.fetch_cluster_last_collected_time().await;
                                    if !is_kubecost_window_complete(
                                        &allocs,
                                        we,
                                        collected,
                                        Utc::now(),
                                        KUBECOST_INCOMPLETE_MAX_HOLD,
                                    ) {
                                        debug!(window_end = %we, "holding incomplete Kubecost window until full hour is collected");
                                        break;
                                    }
                                }
                                let mut rows: Vec<KubernetesCostAllocationIngestRow> = allocs
                                    .iter()
                                    .map(|a| map_allocation_to_row(a, ws, we))
                                    .collect();
                                if let Some(prom_url) = &cfg.prometheus_url {
                                    let peaks = fetch_prometheus_memory_peaks(
                                        &engine_http,
                                        prom_url,
                                        &cfg.cadvisor_job,
                                        ws,
                                        we,
                                    )
                                    .await;
                                    attach_memory_peaks(&mut rows, &peaks);
                                }
                                let disc = active_engine.as_ref();
                                let engine_info = eng_client.engine_kind().map(|kind| {
                                    KubernetesCostEngineInfo {
                                        engine: kind.to_string(),
                                        service: disc.map_or_else(String::new, |d| d.service.clone()),
                                        bundled_engine_unused: disc.is_some_and(|d| d.bundled_engine_unused),
                                        pricing_source: cfg
                                            .rate_card
                                            .clone()
                                            .unwrap_or_else(|| "unknown".to_string()),
                                        pricing_provider: String::new(),
                                        memory_peaks_from: Some(if cfg.prometheus_url.is_some() {
                                            if cfg.prometheus_bundled {
                                                "bundled".to_string()
                                            } else {
                                                "configured".to_string()
                                            }
                                        } else {
                                            String::new()
                                        }),
                                    }
                                });
                                if let Some(info) = &engine_info {
                                    ctx.health.set_cost_engine(
                                        disc.map(|d| d.base_url.clone()),
                                        Some(CostEngineHealth {
                                            engine: info.engine.clone(),
                                            service: info.service.clone(),
                                            bundled_engine_unused: info.bundled_engine_unused,
                                            pricing_source: info.pricing_source.clone(),
                                            pricing_provider: info.pricing_provider.clone(),
                                        }),
                                    );
                                }
                                let fp = correction_fingerprint(&rows);
                                if !rows.is_empty() {
                                    if let Err(err) = shipper.ship(rows, engine_info, false).await {
                                        consecutive_ship_failures = consecutive_ship_failures.saturating_add(1);
                                        last_ship_error = Some(err.to_string());
                                        ctx.health.set_cost_status(
                                            None,
                                            last_ship_error.clone(),
                                            windows_completed,
                                        );
                                        warn!(error = %err, "failed to ship k8s cost window");
                                        break;
                                    }
                                    consecutive_ship_failures = 0;
                                    last_ship_error = None;
                                }
                                if is_kubecost {
                                    corrections.record_shipped(start_ms, next_end_ms, fp);
                                }
                                last_shipped_end_ms = Some(next_end_ms);
                                windows_completed += 1;
                                ctx.health.set_cost_status(None, None, windows_completed);
                                next_end_ms += window_ms;
                            }
                            Err(err) => {
                                consecutive_poll_failures = consecutive_poll_failures.saturating_add(1);
                                last_poll_error = Some(err.to_string());
                                ctx.health.set_cost_status(
                                    last_poll_error.clone(),
                                    last_ship_error.clone(),
                                    windows_completed,
                                );
                                warn!(error = %err, "cost engine poll failed");
                                break;
                            }
                        }
                    }

                    // Re-read Kubecost windows at 36h / 47h / 96h for cloud billing reconciliation.
                    if eng_client.engine_kind() == Some("Kubecost") {
                        let due = corrections.due_windows(now_ms, CORRECTION_READS_PER_TICK);
                        for (c_start_ms, c_end_ms) in due {
                            let (Some(ws), Some(we)) = (
                                Utc.timestamp_millis_opt(c_start_ms).single(),
                                Utc.timestamp_millis_opt(c_end_ms).single(),
                            ) else {
                                continue;
                            };
                            match eng_client.fetch_allocations(ws, we).await {
                                Ok(allocs) => {
                                    let rows: Vec<KubernetesCostAllocationIngestRow> = allocs
                                        .iter()
                                        .map(|a| map_allocation_to_row(a, ws, we))
                                        .collect();
                                    let new_fp = correction_fingerprint(&rows);
                                    if corrections.record_checked(c_end_ms, new_fp) && !rows.is_empty() {
                                        let disc = active_engine.as_ref();
                                        let engine_info = Some(KubernetesCostEngineInfo {
                                            engine: "Kubecost".to_string(),
                                            service: disc.map_or_else(String::new, |d| d.service.clone()),
                                            bundled_engine_unused: disc.is_some_and(|d| d.bundled_engine_unused),
                                            pricing_source: cfg
                                                .rate_card
                                                .clone()
                                                .unwrap_or_else(|| "unknown".to_string()),
                                            pricing_provider: String::new(),
                                            memory_peaks_from: None,
                                        });
                                        if let Err(err) = shipper.ship(rows, engine_info, true).await {
                                            corrections.record_error(err.to_string());
                                            warn!(error = %err, "failed to ship Kubecost correction window");
                                        }
                                    }
                                }
                                Err(err) => {
                                    corrections.record_error(err.to_string());
                                }
                            }
                        }
                        ctx.health.set_cost_corrections(Some(corrections.health_summary()));
                    }

                    let (healthy, reasons) = assess_cost_health(
                        consecutive_poll_failures,
                        consecutive_ship_failures,
                        cfg.health_max_poll_failures,
                        last_shipped_end_ms,
                        latest_closed_end_ms,
                        window_ms,
                        cfg.health_stale_windows,
                        started_at_ms,
                        now_ms,
                        last_poll_error.as_deref(),
                        last_ship_error.as_deref(),
                    );
                    ctx.health.set_health(healthy, reasons);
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
    use crate::test_support::joined;
    use axum::routing::{get, post};
    use axum::Router;
    use flate2::read::GzDecoder;
    use parking_lot::Mutex;
    use serde_json::json;
    use std::future::IntoFuture;
    use std::io::Read;
    use std::net::SocketAddr;
    use std::sync::Arc;
    use std::time::Instant;
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Serves `app` on an ephemeral loopback port for the rest of the test.
    async fn serve(app: Router) -> Result<SocketAddr, Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(axum::serve(listener, app).into_future());
        Ok(addr)
    }

    fn utc(raw: &str) -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
        Ok(DateTime::parse_from_rfc3339(raw)?.with_timezone(&Utc))
    }

    #[test]
    fn allocation_rows_prefer_engine_windows_and_only_name_sentinel_namespaces() -> TestResult {
        let (ws, we) = (utc("2026-01-01T00:00:00Z")?, utc("2026-01-01T01:00:00Z")?);
        let windowed = EngineAllocation {
            name: Some("web-1".to_string()),
            window: Some(EngineWindow {
                start: Some("2026-06-01T10:00:00Z".to_string()),
                end: Some("2026-06-01T11:00:00Z".to_string()),
            }),
            ..EngineAllocation::default()
        };
        let row = map_allocation_to_row(&windowed, ws, we);
        assert_eq!(
            row.namespace, "",
            "a plain allocation name is not a namespace"
        );
        assert_eq!(row.window_start, "2026-06-01T10:00:00Z");
        assert_eq!(row.window_end, "2026-06-01T11:00:00Z");

        let nameless = map_allocation_to_row(&EngineAllocation::default(), ws, we);
        assert_eq!(nameless.namespace, "");
        assert_eq!(nameless.window_start, "2026-01-01T00:00:00.000Z");
        assert_eq!(nameless.window_end, "2026-01-01T01:00:00.000Z");
        Ok(())
    }

    #[test]
    fn memory_peaks_only_land_on_rows_with_a_matching_identity() {
        let row = KubernetesCostAllocationIngestRow {
            namespace: "prod".to_string(),
            pod_name: "api-1".to_string(),
            container_name: "web".to_string(),
            ..KubernetesCostAllocationIngestRow::default()
        };
        let mut rows = vec![row];
        attach_memory_peaks(&mut rows, &HashMap::new());
        assert_eq!(rows[0].ram_bytes_usage_max, None);
        attach_memory_peaks(
            &mut rows,
            &HashMap::from([(peak_key("prod", "api-2", "web"), 7.0)]),
        );
        assert_eq!(rows[0].ram_bytes_usage_max, None);
    }

    #[test]
    fn memory_peak_promql_quotes_label_values_as_json_strings() {
        let q = build_memory_peak_promql("cad\"visor", Some(("cluster", "eu\\1")), 0);
        assert_eq!(
            q,
            r#"max by (namespace, pod, container) (max_over_time(container_memory_working_set_bytes{job="cad\"visor",container!="",container!="POD",cluster="eu\\1"}[1s]))"#
        );
    }

    #[tokio::test]
    async fn collector_ships_on_its_first_tick_and_reports_no_peak_source_without_prometheus(
    ) -> TestResult {
        let shipped = Arc::new(Mutex::new(Vec::<KubernetesCostIngestPayload>::new()));
        let sink = shipped.clone();
        let app = Router::new()
            .route(
                "/allocation",
                get(|| async {
                    axum::Json(json!({
                        "code": 200,
                        "data": [{"prod/api/web": {
                            "name": "prod/api/web",
                            "properties": {"namespace": "prod", "pod": "api-1", "container": "web"},
                            "cpuCost": 1.0
                        }}]
                    }))
                }),
            )
            .route(
                "/telemetry/kubernetes-cost/ingest",
                post(move |body: axum::body::Bytes| {
                    let sink = sink.clone();
                    async move {
                        let mut text = String::new();
                        let _ = GzDecoder::new(&body[..]).read_to_string(&mut text);
                        let parsed = serde_json::from_str::<KubernetesCostIngestPayload>(&text);
                        sink.lock().extend(parsed.ok());
                        StatusCode::OK
                    }
                }),
            );
        let base_url = format!("http://{}", serve(app).await?);
        let env = Arc::new(EnvSource::from_pairs([
            ("ONEUPTIME_URL", base_url.as_str()),
            ("ONEUPTIME_INGESTION_KEY", "cost-token"),
            ("CLUSTER_NAME", "eks-prod"),
            ("COST_ENGINE_URL", base_url.as_str()),
            ("COST_ALLOCATION_PATH", "/allocation"),
            ("LOOKBACK_WINDOWS", "1"),
        ]));
        let ctx = CollectorContext {
            config: Arc::new(AgentRuntimeConfig::from_env(
                vec![CollectorKind::K8sCost],
                &env,
            )?),
            env,
            otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(
                &base_url,
                "cost-token",
            ))?),
            health: Arc::new(HealthState::new("test")),
            http: build_http_client(None, Duration::from_secs(5), true)?,
        };
        // No interval override: the configured poll interval's first tick fires at once.
        let (tx, rx) = watch::channel(false);
        let handle = tokio::spawn(async move { K8sCostCollector::new().run(ctx, rx).await });
        for _ in 0..100 {
            if !shipped.lock().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tx.send(true)?;
        joined(handle).await??;

        let first = shipped.lock().first().cloned().ok_or("no shipment")?;
        let engine = first.cost_engine.ok_or("engine info")?;
        assert_eq!(engine.engine, "OpenCost");
        assert_eq!(engine.memory_peaks_from.as_deref(), Some(""));
        assert_eq!(first.allocations.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn engine_and_prometheus_clients_handle_bad_urls_bodies_and_transport_errors(
    ) -> TestResult {
        let app = Router::new()
            .route("/garbage/allocation", get(|| async { "not json" }))
            .route("/prom-text/api/v1/query", get(|| async { "plain text" }))
            .route(
                "/prom-empty/api/v1/query",
                get(|| async { axum::Json(json!({"status": "success", "data": {}})) }),
            );
        let base = format!("http://{}", serve(app).await?);
        let http = build_http_client(None, Duration::from_secs(5), true)?;
        let (ws, we) = (utc("2026-01-01T00:00:00Z")?, utc("2026-01-01T01:00:00Z")?);

        let mut bad_url = CostEngineClient::new("not a url", None, false, http.clone());
        let err = bad_url
            .fetch_allocations(ws, we)
            .await
            .err()
            .ok_or("expected a URL error")?;
        assert!(err.to_string().contains("invalid cost engine URL"), "{err}");
        let mut garbage = CostEngineClient::new(
            format!("{base}/garbage"),
            Some("/allocation".to_string()),
            false,
            http.clone(),
        );
        let err = garbage
            .fetch_allocations(ws, we)
            .await
            .err()
            .ok_or("expected a JSON error")?;
        assert!(err.to_string().contains("cost engine JSON error"), "{err}");
        let mut unreachable =
            CostEngineClient::new("http://127.0.0.1:1", None, false, http.clone());
        let err = unreachable
            .fetch_allocations(ws, we)
            .await
            .err()
            .ok_or("expected a transport error")?;
        assert!(
            err.to_string().contains("cost engine request error"),
            "{err}"
        );

        for prom in ["prom-text", "prom-empty"] {
            let peaks =
                fetch_prometheus_memory_peaks(&http, &format!("{base}/{prom}"), "c", ws, we).await;
            assert!(peaks.is_empty(), "{prom}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn shipper_ignores_an_unparseable_retry_after_and_uses_its_own_backoff() -> TestResult {
        let calls = Arc::new(Mutex::new(0u32));
        let counter = calls.clone();
        let app = Router::new().route(
            "/telemetry/kubernetes-cost/ingest",
            post(move || {
                let counter = counter.clone();
                async move {
                    let mut n = counter.lock();
                    *n += 1;
                    if *n == 1 {
                        (
                            StatusCode::SERVICE_UNAVAILABLE,
                            [("retry-after", "soon")],
                            "busy",
                        )
                    } else {
                        (StatusCode::OK, [("retry-after", "0")], "ok")
                    }
                }
            }),
        );
        let base = format!("http://{}", serve(app).await?);
        let http = build_http_client(None, Duration::from_secs(5), true)?;
        let shipper = CostShipper::new(base, "c", "USD", "k", 10, 2, http)
            .with_base_retry_delay(Duration::from_millis(1));
        let row = KubernetesCostAllocationIngestRow {
            namespace: "prod".to_string(),
            ..KubernetesCostAllocationIngestRow::default()
        };
        let started = Instant::now();
        shipper.ship(vec![row], None, false).await?;
        assert_eq!(*calls.lock(), 2);
        // A honoured Retry-After never waits less than a second.
        assert!(started.elapsed() < Duration::from_secs(1));
        Ok(())
    }

    #[test]
    fn allocation_mapping_sentinels_peak_join_and_fingerprints_are_exact(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let ws = DateTime::parse_from_rfc3339("2026-06-01T10:00:00Z")?.with_timezone(&Utc);
        let we = DateTime::parse_from_rfc3339("2026-06-01T11:00:00Z")?.with_timezone(&Utc);

        let alloc = EngineAllocation {
            name: Some("prod/api/web".to_string()),
            properties: Some(EngineAllocationProperties {
                namespace: Some("prod".to_string()),
                controller_kind: Some("deployment".to_string()),
                controller: Some("api".to_string()),
                pod: Some("api-1".to_string()),
                container: Some("web".to_string()),
                node: Some("node-1".to_string()),
                ..EngineAllocationProperties::default()
            }),
            ram_byte_request_average: Some(256_000_000.0),
            ram_byte_usage_average: Some(128_000_000.0),
            ram_byte_limit_average: Some(512_000_000.0),
            cpu_cost: Some(1.5),
            cpu_cost_adjustment: Some(-0.25),
            ram_cost: Some(0.5),
            total_cost: Some(1.75),
            ..EngineAllocation::default()
        };
        let idle = EngineAllocation {
            name: Some("__idle__".to_string()),
            properties: Some(EngineAllocationProperties {
                pod: Some("__idle__".to_string()),
                container: Some("__idle__".to_string()),
                ..EngineAllocationProperties::default()
            }),
            cpu_cost: Some(0.4),
            total_cost: Some(0.4),
            ..EngineAllocation::default()
        };

        let mut rows = vec![
            map_allocation_to_row(&alloc, ws, we),
            map_allocation_to_row(&idle, ws, we),
        ];
        assert_eq!(rows[0].ram_bytes_request_average, Some(256_000_000.0));
        assert_eq!(rows[0].ram_bytes_usage_average, Some(128_000_000.0));
        assert_eq!(rows[0].ram_bytes_limit_average, Some(512_000_000.0));
        assert!((rows[0].cpu_cost - 1.25).abs() < 1e-9);
        assert_eq!(rows[1].namespace, "__idle__");
        assert_eq!(rows[1].pod_name, "");
        assert_eq!(rows[1].container_name, "");

        let peaks = HashMap::from([(peak_key("prod", "api-1", "web"), 300_000_000.0)]);
        attach_memory_peaks(&mut rows, &peaks);
        assert_eq!(rows[0].ram_bytes_usage_max, Some(300_000_000.0));
        assert_eq!(rows[1].ram_bytes_usage_max, None);

        // Order-independent shipmentId & correctionFingerprint
        let mut reversed = rows.clone();
        reversed.reverse();
        let s1 = build_shipment(rows.clone(), false);
        let s2 = build_shipment(reversed.clone(), false);
        assert_eq!(s1.id.len(), 32);
        assert_eq!(s1.id, s2.id);

        let fp1 = correction_fingerprint(&rows);
        let fp2 = correction_fingerprint(&reversed);
        assert_eq!(fp1.len(), 32);
        assert_eq!(fp1, fp2);

        // Tiny float noise below 1e-9 yields identical correctionFingerprint
        let mut noisy = rows.clone();
        noisy[0].cpu_cost += 1e-12;
        assert_eq!(correction_fingerprint(&noisy), fp1);

        // Correction shipment has a different ID from the initial shipment
        let sc = build_shipment(rows, true);
        assert_ne!(sc.id, s1.id);

        // PromQL query format
        let q =
            build_memory_peak_promql("kubernetes-nodes-cadvisor", Some(("cluster", "c1")), 3600);
        assert!(q.contains("max_over_time(container_memory_working_set_bytes{"));
        assert!(q.contains(r#"container!="POD""#));
        assert!(q.contains("[3600s]"));
        assert_eq!(floor_to_window_ms(3_650_000, 3600), 3_600_000);
        Ok(())
    }

    #[tokio::test]
    async fn cost_engine_probing_prometheus_join_and_gzipped_shipper_work(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let shipped = Arc::new(Mutex::new(Vec::<KubernetesCostIngestPayload>::new()));
        let shipped_clone = shipped.clone();
        let tokens = Arc::new(Mutex::new(Vec::<String>::new()));
        let tokens_clone = tokens.clone();

        let app = Router::new()
            // /model/allocation returns 404 -> falls through to /allocation/compute (OpenCost)
            .route("/model/allocation", get(|| async { StatusCode::NOT_FOUND }))
            .route(
                "/allocation/compute",
                get(|| async {
                    axum::Json(json!({
                        "code": 200,
                        "data": [{
                            "prod/api/web": {
                                "name": "prod/api/web",
                                "properties": {"namespace": "prod", "controllerKind": "deployment", "controller": "api", "pod": "api-1", "container": "web", "node": "n1"},
                                "ramByteRequestAverage": 1000.0,
                                "ramByteUsageAverage": 500.0,
                                "ramByteLimitAverage": 2000.0,
                                "cpuCost": 1.0,
                                "ramCost": 0.5,
                                "totalCost": 1.5
                            },
                            "__idle__": {
                                "name": "__idle__",
                                "cpuCost": 0.2,
                                "totalCost": 0.2
                            }
                        }]
                    }))
                }),
            )
            .route(
                "/api/v1/query",
                get(|| async {
                    axum::Json(json!({
                        "status": "success",
                        "data": {
                            "resultType": "vector",
                            "result": [{
                                "metric": {"namespace": "prod", "pod": "api-1", "container": "web"},
                                "value": [1700000000, "999999"]
                            }]
                        }
                    }))
                }),
            )
            .route(
                "/telemetry/kubernetes-cost/ingest",
                post(move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
                    let sink = shipped_clone.clone();
                    let tokens = tokens_clone.clone();
                    async move {
                        let token = headers
                            .get("x-oneuptime-token")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_string();
                        tokens.lock().push(token);
                        let mut dec = GzDecoder::new(&body[..]);
                        let mut text = String::new();
                        let _ = dec.read_to_string(&mut text);
                        let parsed = serde_json::from_str::<KubernetesCostIngestPayload>(&text);
                        sink.lock().extend(parsed.ok());
                        StatusCode::OK
                    }
                }),
            );

        let base_url = format!("http://{}", serve(app).await?);

        let mut env = EnvSource::new();
        env.set("ONEUPTIME_URL", &base_url);
        env.set("ONEUPTIME_INGESTION_KEY", "cost-token");
        env.set("CLUSTER_NAME", "eks-prod");
        env.set("COST_ENGINE_URL", &base_url);
        env.set("COST_PROMETHEUS_URL", &base_url);
        env.set("LOOKBACK_WINDOWS", "1");
        env.set("SHIP_BATCH_SIZE", "1");
        let env = Arc::new(env);
        let rt_cfg = Arc::new(AgentRuntimeConfig::from_env(
            vec![CollectorKind::K8sCost],
            &env,
        )?);
        let ctx = CollectorContext {
            config: rt_cfg,
            env,
            otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(
                &base_url,
                "cost-token",
            ))?),
            health: Arc::new(HealthState::new("test")),
            http: build_http_client(None, Duration::from_secs(5), true)?,
        };

        let col = K8sCostCollector::new().with_interval(Duration::from_millis(40));
        let (tx, rx) = watch::channel(false);
        let handle = tokio::spawn(async move { col.run(ctx, rx).await });
        for _ in 0..40 {
            if shipped.lock().len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let _ = tx.send(true);
        joined(handle).await??;

        assert!(tokens.lock().iter().all(|t| t == "cost-token"));
        let payloads = shipped.lock();
        assert!(payloads.len() >= 2);
        // SHIP_BATCH_SIZE=1 split the 2 rows across chunk 0 and chunk 1 with the same shipmentId
        assert_eq!(payloads[0].shipment_id, payloads[1].shipment_id);
        assert_eq!(payloads[0].shipment_chunk, 0);
        assert_eq!(payloads[1].shipment_chunk, 1);
        assert_eq!(
            payloads[0].cost_engine.as_ref().map(|e| e.engine.as_str()),
            Some("OpenCost")
        );
        let has_peak = payloads.iter().any(|p| {
            p.allocations
                .iter()
                .any(|r| r.ram_bytes_usage_max == Some(999_999.0))
        });
        assert!(has_peak);
        Ok(())
    }

    #[tokio::test]
    async fn config_collapse_engine_errors_prometheus_errors_and_shipper_retries(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // K8sCostConfig missing required env vars and full overrides
        assert!(K8sCostConfig::from_env(&EnvSource::new()).is_err());
        assert!(
            K8sCostConfig::from_env(&EnvSource::from_pairs([("ONEUPTIME_URL", "http://a")]))
                .is_err()
        );
        assert!(K8sCostConfig::from_env(&EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://a"),
            ("ONEUPTIME_INGESTION_KEY", "k"),
        ]))
        .is_err());
        assert!(K8sCostConfig::from_env(&EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://a"),
            ("ONEUPTIME_INGESTION_KEY", "k"),
            ("CLUSTER_NAME", "c"),
        ]))
        .is_err());

        let full_cfg = K8sCostConfig::from_env(&EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://one/"),
            ("ONEUPTIME_INGESTION_KEY", "k"),
            ("CLUSTER_NAME", "c1"),
            ("COST_ENGINE_URL", "http://oc:9003/"),
            ("COST_ALLOCATION_PATH", "/model/allocation"),
            ("COST_PROMETHEUS_URL", "http://prom:9090/"),
            ("COST_PROMETHEUS_CADVISOR_JOB", "cadvisor"),
            ("WINDOW_SECONDS", "1800"),
            ("POLL_INTERVAL_SECONDS", "60"),
            ("ENGINE_SETTLE_SECONDS", "30"),
            ("LOOKBACK_WINDOWS", "3"),
            ("INCLUDE_IDLE", "false"),
            ("SHIP_BATCH_SIZE", "9999"),
            ("EXPORT_MAX_RETRIES", "2"),
            ("COST_CURRENCY", "EUR"),
        ]))?;
        assert_eq!(full_cfg.window_seconds, 1800);
        assert_eq!(full_cfg.poll_interval_seconds, 60);
        assert_eq!(full_cfg.engine_settle_seconds, 30);
        assert_eq!(full_cfg.lookback_windows, 3);
        assert!(!full_cfg.include_idle);
        assert_eq!(full_cfg.ship_batch_size, MAX_SHIP_BATCH_SIZE);
        assert_eq!(full_cfg.export_max_retries, 2);
        assert_eq!(full_cfg.currency, "EUR");
        assert_eq!(K8sCostCollector::default().name(), "k8s-cost");

        // collapse_by_identity sums duplicate rows including non-finite handling
        let base_row = KubernetesCostAllocationIngestRow {
            window_start: "2026-01-01T00:00:00Z".to_string(),
            window_end: "2026-01-01T01:00:00Z".to_string(),
            namespace: "prod".to_string(),
            controller_kind: "Deployment".to_string(),
            controller_name: "api".to_string(),
            pod_name: "api-1".to_string(),
            container_name: "app".to_string(),
            node_name: "node-1".to_string(),
            cpu_cost: 1.5,
            gpu_cost: 0.5,
            ram_cost: 2.0,
            pv_cost: 0.25,
            network_cost: 0.1,
            load_balancer_cost: 0.2,
            shared_cost: Some(0.3),
            external_cost: Some(0.4),
            total_cost: Some(5.25),
            cpu_core_hours: Some(1.0),
            gpu_hours: Some(0.5),
            ram_byte_hours: Some(1024.0),
            pv_byte_hours: Some(2048.0),
            ..KubernetesCostAllocationIngestRow::default()
        };
        let mut dup = base_row.clone();
        dup.cpu_cost = f64::NAN;
        let collapsed = collapse_by_identity(&[base_row.clone(), dup]);
        assert_eq!(collapsed.len(), 1);
        assert!((collapsed[0].cpu_cost - 1.5).abs() < 1e-9);
        assert!((collapsed[0].ram_cost - 4.0).abs() < 1e-9);
        assert_eq!(collapsed[0].total_cost, Some(10.5));
        assert_eq!(write_cost_1e9(-0.0), "0");
        assert_eq!(write_cost_1e9(f64::INFINITY), "0");

        // Mock server exercising Kubecost path, error statuses, Prometheus errors, and CostShipper retry/fail paths
        let retry_count = Arc::new(Mutex::new(0u32));
        let retry_clone = Arc::clone(&retry_count);
        let app = Router::new()
            .route(
                "/model/allocation",
                get(|| async {
                    axum::Json(json!({
                        "code": 200,
                        "data": [{"a": {"name": "prod/api-1/app", "cpuCost": 1.0, "ramCost": 0.5}}]
                    }))
                }),
            )
            .route("/bad-500/model/allocation", get(|| async { StatusCode::INTERNAL_SERVER_ERROR }))
            .route("/bad-500/allocation/compute", get(|| async { StatusCode::INTERNAL_SERVER_ERROR }))
            .route("/bad-500/allocation", get(|| async { StatusCode::INTERNAL_SERVER_ERROR }))
            .route("/no-data/allocation", get(|| async { axum::Json(json!({"code": 200})) }))
            .route("/prom-err/api/v1/query", get(|| async { StatusCode::INTERNAL_SERVER_ERROR }))
            .route("/prom-fail/api/v1/query", get(|| async { axum::Json(json!({"status": "error"})) }))
            .route(
                "/prom-neg/api/v1/query",
                get(|| async {
                    axum::Json(json!({
                        "status": "success",
                        "data": {
                            "result": [
                                {"metric": {"namespace": "p", "pod": "p1", "container": "c1"}, "value": [1, "-5"]},
                                {"metric": {"namespace": "p", "pod": "p1", "container": "c2"}, "value": [1, "not-num"]},
                                {"metric": {"namespace": "p"}, "value": [1, "5"]}
                            ]
                        }
                    }))
                }),
            )
            .route(
                "/perm-400/telemetry/kubernetes-cost/ingest",
                post(|| async { (StatusCode::BAD_REQUEST, "bad payload") }),
            )
            .route(
                "/always-503/telemetry/kubernetes-cost/ingest",
                post(|| async { (StatusCode::SERVICE_UNAVAILABLE, "overloaded") }),
            )
            .route(
                "/flaky/telemetry/kubernetes-cost/ingest",
                post(move || {
                    let c = Arc::clone(&retry_clone);
                    async move {
                        let mut g = c.lock();
                        *g += 1;
                        if *g == 1 {
                            (StatusCode::SERVICE_UNAVAILABLE, "retry me")
                        } else {
                            (StatusCode::OK, "ok")
                        }
                    }
                }),
            );

        let base = format!("http://{}", serve(app).await?);
        let http = build_http_client(None, Duration::from_secs(5), true)?;
        let ws = DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")?.with_timezone(&Utc);
        let we = DateTime::parse_from_rfc3339("2026-01-01T01:00:00Z")?.with_timezone(&Utc);

        // Kubecost detection
        let mut kc = CostEngineClient::new(&base, None, false, http.clone());
        assert_eq!(kc.engine_kind(), None);
        assert_eq!(kc.detected_path(), None);
        let allocs = kc.fetch_allocations(ws, we).await?;
        assert_eq!(allocs.len(), 1);
        assert_eq!(kc.engine_kind(), Some("Kubecost"));
        assert_eq!(kc.detected_path(), Some("/model/allocation"));
        // Later windows go straight to the detected path.
        assert_eq!(kc.fetch_allocations(ws, we).await?.len(), 1);
        assert_eq!(kc.detected_path(), Some("/model/allocation"));

        // CostEngineClient error paths (500, no data, all-404)
        let mut err500 = CostEngineClient::new(format!("{base}/bad-500"), None, true, http.clone());
        assert!(err500.fetch_allocations(ws, we).await.is_err());
        let mut no_data = CostEngineClient::new(
            format!("{base}/no-data"),
            Some("/allocation".to_string()),
            true,
            http.clone(),
        );
        assert!(no_data.fetch_allocations(ws, we).await.is_err());
        let mut all404 =
            CostEngineClient::new(format!("{base}/missing-root"), None, true, http.clone());
        assert!(all404.fetch_allocations(ws, we).await.is_err());

        // Prometheus error/edge paths never panic and return empty maps
        assert!(
            fetch_prometheus_memory_peaks(&http, "not a url", "c", ws, we)
                .await
                .is_empty()
        );
        assert!(
            fetch_prometheus_memory_peaks(&http, &format!("{base}/prom-err"), "c", ws, we)
                .await
                .is_empty()
        );
        assert!(
            fetch_prometheus_memory_peaks(&http, &format!("{base}/prom-fail"), "c", ws, we)
                .await
                .is_empty()
        );
        assert!(
            fetch_prometheus_memory_peaks(&http, &format!("{base}/prom-neg"), "c", ws, we)
                .await
                .is_empty()
        );
        assert!(
            fetch_prometheus_memory_peaks(&http, "http://127.0.0.1:1", "c", ws, we)
                .await
                .is_empty()
        );

        // CostShipper permanent 400, retry-and-succeed, retries-exhausted 503, transport failure
        let perm = CostShipper::new(
            format!("{base}/perm-400"),
            "c",
            "USD",
            "k",
            10,
            1,
            http.clone(),
        )
        .with_base_retry_delay(Duration::from_millis(1));
        assert!(perm.ship(vec![base_row.clone()], None, true).await.is_err());

        let flaky = CostShipper::new(
            format!("{base}/flaky"),
            "c",
            "USD",
            "k",
            10,
            2,
            http.clone(),
        )
        .with_base_retry_delay(Duration::from_millis(1));
        assert!(flaky.ship(vec![base_row.clone()], None, true).await.is_ok());

        let exhausted = CostShipper::new(
            format!("{base}/always-503"),
            "c",
            "USD",
            "k",
            10,
            1,
            http.clone(),
        )
        .with_base_retry_delay(Duration::from_millis(1));
        assert!(exhausted
            .ship(vec![base_row.clone()], None, false)
            .await
            .is_err());

        let transport = CostShipper::new("http://127.0.0.1:1", "c", "USD", "k", 10, 1, http)
            .with_base_retry_delay(Duration::from_millis(1));
        assert!(transport.ship(vec![base_row], None, false).await.is_err());
        Ok(())
    }

    #[test]
    fn k8s_cost_secrets_are_redacted_in_debug() -> Result<(), Box<dyn std::error::Error>> {
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "https://oneuptime.example.com"),
            ("ONEUPTIME_INGESTION_KEY", "k8s-cost-secret-key-999"),
            ("CLUSTER_NAME", "prod-cluster"),
            ("COST_ENGINE_URL", "http://opencost.svc:9003"),
        ]);
        let cfg = K8sCostConfig::from_env(&env)?;
        let cfg_dbg = format!("{cfg:?}");
        assert!(cfg_dbg.contains("[REDACTED]"));
        assert!(!cfg_dbg.contains("k8s-cost-secret-key-999"));

        let http = build_http_client(None, Duration::from_secs(5), true)?;
        let shipper = CostShipper::new(
            "https://oneuptime.example.com",
            "prod-cluster",
            "USD",
            "shipper-secret-tok-888",
            100,
            3,
            http,
        );
        let shipper_dbg = format!("{shipper:?}");
        assert!(shipper_dbg.contains("[REDACTED]"));
        assert!(!shipper_dbg.contains("shipper-secret-tok-888"));
        Ok(())
    }

    #[test]
    fn issue_14471_cost_discovery_window_hold_corrections_and_503_health() -> TestResult {
        // 1. Auto/preferExisting/rateCard/health settings are parsed from env.
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "https://oneuptime.example"),
            ("ONEUPTIME_INGESTION_KEY", "k"),
            ("CLUSTER_NAME", "prod"),
            ("COST_ENGINE_URL", "auto"),
            ("COST_PREFER_EXISTING_ENGINE", "true"),
            ("COST_ENGINE_RATE_CARD", "aws-cur"),
            ("COST_PROMETHEUS_BUNDLED", "true"),
            ("COST_ENGINE_REDISCOVERY_SECONDS", "1800"),
            ("COST_ENGINE_FAILURES_BEFORE_REDISCOVERY", "2"),
            ("HEALTH_MAX_POLL_FAILURES", "4"),
            ("HEALTH_STALE_WINDOWS", "5"),
        ]);
        let cfg = K8sCostConfig::from_env(&env)?;
        assert!(cfg.is_auto_engine());
        assert!(cfg.prefer_existing_engine);
        assert_eq!(cfg.rate_card.as_deref(), Some("aws-cur"));
        assert!(cfg.prometheus_bundled);
        assert_eq!(cfg.rediscovery_seconds, 1800);
        assert_eq!(cfg.failures_before_rediscovery, 2);
        assert_eq!(cfg.health_max_poll_failures, 4);
        assert_eq!(cfg.health_stale_windows, 5);

        // 2. Service discovery ignores OneUptime bundled OpenCost and ranks Kubecost before OpenCost.
        let services = json!({
            "items": [
                {
                    "metadata": {
                        "namespace": "oneuptime",
                        "name": "oneuptime-opencost",
                        "labels": { "app.kubernetes.io/part-of": "oneuptime", "app": "opencost" }
                    },
                    "spec": { "ports": [{ "port": 9003 }] }
                },
                {
                    "metadata": {
                        "namespace": "opencost",
                        "name": "opencost",
                        "labels": { "app.kubernetes.io/name": "opencost" }
                    },
                    "spec": { "ports": [{ "port": 9003 }] }
                },
                {
                    "metadata": {
                        "namespace": "kubecost",
                        "name": "kubecost-cost-analyzer",
                        "labels": { "app.kubernetes.io/name": "cost-analyzer" }
                    },
                    "spec": { "ports": [{ "port": 9090 }, { "port": 9003 }] }
                }
            ]
        });
        let found = discover_cost_engine_candidates(&services);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].engine, "Kubecost");
        assert_eq!(found[0].service, "kubecost/kubecost-cost-analyzer");
        assert_eq!(
            found[0].base_url,
            "http://kubecost-cost-analyzer.kubecost.svc.cluster.local:9090"
        );
        assert_eq!(found[1].engine, "OpenCost");
        assert_eq!(found[1].service, "opencost/opencost");

        // 3. Scrape target group is built cleanly for /scrape-targets.
        let target = scrape_target_from_metrics_url(
            "http://kubecost-cost-analyzer.kubecost.svc.cluster.local:9003/metrics",
            "Kubecost",
        )
        .ok_or("target group builds")?;
        assert_eq!(
            target.targets,
            vec!["kubecost-cost-analyzer.kubecost.svc.cluster.local:9003"]
        );
        assert_eq!(
            target.labels.get("__metrics_path__").map(String::as_str),
            Some("/metrics")
        );

        // 4. Kubecost incomplete hour is held until full (or 3h hold cap).
        let we = utc("2026-06-01T12:00:00Z")?;
        let partial_alloc = vec![EngineAllocation {
            name: Some("api".to_string()),
            window: Some(EngineWindow {
                start: Some("2026-06-01T11:00:00Z".to_string()),
                end: Some("2026-06-01T11:20:00Z".to_string()),
            }),
            ..EngineAllocation::default()
        }];
        assert!(!is_kubecost_window_complete(
            &partial_alloc,
            we,
            None,
            utc("2026-06-01T12:05:00Z")?,
            KUBECOST_INCOMPLETE_MAX_HOLD,
        ));
        // Released after 3h cap even if still partial.
        assert!(is_kubecost_window_complete(
            &partial_alloc,
            we,
            None,
            utc("2026-06-01T15:05:00Z")?,
            KUBECOST_INCOMPLETE_MAX_HOLD,
        ));
        let full_alloc = vec![EngineAllocation {
            name: Some("api".to_string()),
            window: Some(EngineWindow {
                start: Some("2026-06-01T11:00:00Z".to_string()),
                end: Some("2026-06-01T12:00:00Z".to_string()),
            }),
            ..EngineAllocation::default()
        }];
        assert!(is_kubecost_window_complete(
            &full_alloc,
            we,
            Some(utc("2026-06-01T12:01:00Z")?),
            utc("2026-06-01T12:05:00Z")?,
            KUBECOST_INCOMPLETE_MAX_HOLD,
        ));

        // 5. CorrectionTracker schedules 36h / 47h / 96h re-reads and counts changed windows.
        let mut tracker = CorrectionTracker::default();
        let w_end = utc("2026-06-01T12:00:00Z")?.timestamp_millis();
        let w_start = w_end - HOUR_MS;
        tracker.record_shipped(w_start, w_end, "fp-initial".to_string());
        assert!(tracker.due_windows(w_end + 10 * HOUR_MS, 12).is_empty());
        assert_eq!(tracker.due_windows(w_end + 36 * HOUR_MS, 12).len(), 1);
        assert!(tracker.record_checked(w_end, "fp-reconciled".to_string()));
        assert_eq!(tracker.health_summary().windows_corrected, 1);
        assert_eq!(tracker.health_summary().windows_to_read_again, 1);

        // 6. Real 503 health assessment triggers on repeated poll failures or stale windows.
        let (ok, reasons) = assess_cost_health(
            3,
            0,
            3,
            Some(w_end),
            w_end,
            HOUR_MS,
            3,
            w_end - HOUR_MS,
            w_end,
            Some("engine down"),
            None,
        );
        assert!(!ok);
        assert!(reasons.iter().any(|r| r.contains("3 consecutive times")));

        let (ok_stale, stale_reasons) = assess_cost_health(
            0,
            0,
            3,
            Some(w_end - 4 * HOUR_MS),
            w_end,
            HOUR_MS,
            3,
            w_end - 5 * HOUR_MS,
            w_end,
            None,
            None,
        );
        assert!(!ok_stale);
        assert!(stale_reasons.iter().any(|r| r.contains("stale")));
        Ok(())
    }
}
