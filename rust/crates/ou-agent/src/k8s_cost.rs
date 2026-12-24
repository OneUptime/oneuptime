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
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tracing::{debug, warn};
use url::Url;

mod collector;
mod engines;
mod services;

pub use collector::*;
use services::EngineKind;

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
    /// Which engine it is, as far as its Service says so.
    kind: Option<EngineKind>,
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
            kind: None,
            http,
        }
    }

    /// Returns `"Kubecost"` or `"OpenCost"`: as its Service says, or else as the path does that
    /// it answered at. `None` before either is known.
    pub fn engine_kind(&self) -> Option<&'static str> {
        if let Some(kind) = self.kind {
            return Some(kind.name());
        }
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
                    let parsed: EngineAllocationEnvelope = match serde_json::from_str(&body) {
                        Ok(parsed) => parsed,
                        // A web page, say, at a path that is not the API's.
                        Err(e) => {
                            let what = format!("cost engine JSON error for {path}: {e}");
                            last_err = Some(AgentError::Http(what));
                            continue;
                        }
                    };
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

#[cfg(test)]
mod tests;
