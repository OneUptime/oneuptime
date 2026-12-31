//! Probe runtime configuration parsed from `ou_config::EnvSource`, matching
//! `packages/Probe/Config.ts` defaults and shipped-secret refusal rules.

use crate::interface_addresses::read_host_addresses_setting;
use crate::monitors::dns_domain::resolv_conf_nameservers;
use crate::outbound_proxy::ProbeProxy;
use crate::packet_capture::{read_packet_capture_settings, PacketCaptureSettings};
use crate::private_network::{self, PrivateNetworkPolicy};
use crate::receivers::flow_address_namer::{
    parse_dns_servers, FlowNameSettings, DEFAULT_LOOKUPS_PER_MINUTE, MAX_LOOKUPS_PER_MINUTE,
};
use crate::trusted_ca::TrustedCas;
use ou_config::{ConfigError, ConfigWarning, EnvSource};
use ou_http_kit::program_user_agent;
use ou_runtime::own_telemetry::{
    describe_signals_exported_without_a_header, describe_unreadable_otlp_headers,
    exports_otlp_signal, read_bounded_ms, read_k8s_service_account_namespace, read_otlp_headers,
    read_prometheus_port, resolve_otlp_signal_headers, service_resource_attributes,
    OtlpResourceAttribute, OtlpSignal, TracesSampler, NOT_SERVED_WITH_TELEMETRY_OFF,
    OTLP_ENDPOINT_SETTING, OTLP_HEADERS_SETTING, OTLP_SIGNALS, PROMETHEUS_PORT_SETTING,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use url::Url;

/// Default maximum OIDs packed into a single SNMP GET PDU (`PROBE_SNMP_GET_CHUNK_SIZE`).
pub const DEFAULT_SNMP_GET_CHUNK_SIZE: usize = 20;

/// Placeholder fallback string shipped in the repository.
pub const SHIPPED_SECRET_FALLBACK: &str = "secret";
/// Substring marking unreplaced `config.example.env` placeholder secrets.
pub const SHIPPED_SECRET_PLACEHOLDER_MARK: &str = "please-change-this-to-random-value";

/// The shortest default whole-check deadline (`MONITOR_CHECK_TIMEOUT_BASELINE_IN_MS`).
pub const MONITOR_CHECK_TIMEOUT_BASELINE_MS: u64 = 15 * 60 * 1000;

/// The time a synthetic check's browser worker is allowed to start in
/// (`SYNTHETIC_MONITOR_WORKER_STARTUP_ALLOWANCE_IN_MS`).
pub const SYNTHETIC_WORKER_STARTUP_ALLOWANCE_MS: u64 = 120_000;

/// The longest deadline the TS probe's timers could hold (`MAX_NODE_TIMER_DELAY_IN_MS`).
pub const MAX_TIMER_DELAY_MS: u64 = 2_147_483_647;

/// The longest a synthetic script may run (`MAX_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS`): what a
/// timer holds, less the worker's time to start.
pub const MAX_SYNTHETIC_SCRIPT_TIMEOUT_MS: i64 = 2_147_483_647 - 120_000;

/// Returns `true` if `value` is empty or matches a secret value shipped in the
/// OneUptime repository (`"secret"` or containing `"please-change-this-to-random-value"`).
pub fn is_shipped_secret_value(value: Option<&str>) -> bool {
    let Some(raw) = value else {
        return true;
    };
    let trimmed = raw.trim();
    trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case(SHIPPED_SECRET_FALLBACK)
        || trimmed
            .to_ascii_lowercase()
            .contains(SHIPPED_SECRET_PLACEHOLDER_MARK)
}

/// The secret in the file `key` names, as `SecretFiles` reads a `NAME_FILE`: trimmed, and an
/// error when the file cannot be read or holds nothing.
fn read_secret_file(key: &str, file: &str) -> Result<String, ConfigError> {
    let content = std::fs::read_to_string(file).map_err(|error| ConfigError::FileRead {
        path: file.to_string(),
        reason: error.to_string(),
    })?;
    let secret = content.trim();
    if secret.is_empty() {
        return Err(ConfigError::InvalidValue {
            key: key.to_string(),
            reason: format!("secret file '{file}' is empty"),
        });
    }
    Ok(secret.to_string())
}

/// Autoscaler managing a Helm-deployed probe (`ProbeAutoscaler` in `ProbeDeployment.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProbeAutoscaler {
    /// Fixed Deployment `replicaCount`.
    None,
    /// KEDA `ScaledObject`.
    Keda,
    /// Kubernetes `HorizontalPodAutoscaler`.
    Hpa,
}

/// How the OneUptime Helm chart runs this probe (`ProbeHelmDeployment` in `ProbeDeployment.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeHelmDeployment {
    /// Helm values path (`probes.<name>`).
    pub values_path: String,
    /// Configured autoscaler (`none`, `keda`, `hpa`).
    pub autoscaler: ProbeAutoscaler,
    /// Maximum replicas when autoscaling (`1..=10000`), or `None`.
    pub max_replicas: Option<u32>,
}

/// Complete validated probe configuration matching `packages/Probe/Config.ts`.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct ProbeConfig {
    /// Base OneUptime URL (`ONEUPTIME_URL` or `PROBE_INGEST_URL` stripped of `/probe-ingest`).
    pub oneuptime_base_url: String,
    /// Full Probe Ingest base URL (guaranteed to end in `/probe-ingest`).
    pub probe_ingest_url: String,
    /// Pre-configured Probe ID (`PROBE_ID`), if not auto-registering as global probe.
    pub probe_id: Option<String>,
    /// Shared probe secret key (`PROBE_KEY`).
    pub probe_key: String,
    /// Optional global probe auto-registration key (`REGISTER_PROBE_KEY`).
    pub register_probe_key: Option<String>,
    /// Optional probe name for registration (`PROBE_NAME`).
    pub probe_name: Option<String>,
    /// Optional probe description for registration (`PROBE_DESCRIPTION`).
    pub probe_description: Option<String>,
    /// Probe host name (`HOSTNAME`, default `"localhost"`).
    pub hostname: String,
    /// Control HTTP server bind host (`BIND_HOST`, default `"0.0.0.0"`).
    pub bind_host: String,
    /// Control HTTP server port (`PORT`, default `3874`).
    pub port: u16,
    /// Optional incoming-request/heartbeat ingress port (`PROBE_INGRESS_PORT`).
    pub ingress_port: Option<u16>,
    /// Number of monitor polling workers (`PROBE_MONITORING_WORKERS`, default `10`).
    pub monitoring_workers: usize,
    /// Monitors claimed per fetch (`PROBE_MONITOR_FETCH_LIMIT`, default `50`).
    pub monitor_fetch_limit: usize,
    /// Batch size for `/probe/response/ingest-batch` (`PROBE_INGEST_BATCH_SIZE`, default `50`).
    pub ingest_batch_size: usize,
    /// Periodic batch flush interval in ms (`PROBE_INGEST_FLUSH_INTERVAL_MS`, default `300`).
    pub ingest_flush_interval_ms: u64,
    /// Bounded response queue size (`PROBE_INGEST_MAX_QUEUE_SIZE`, default `2000`).
    pub ingest_max_queue_size: usize,
    /// Concurrent network device polls (`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, default `25`).
    pub network_device_poll_concurrency: usize,
    /// Concurrent synthetic browser checks (`PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY`, default `4`).
    pub synthetic_max_concurrency: usize,
    /// Bounded synthetic waiter queue (`PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE`). When it is not
    /// set, four for each check that runs at once.
    pub synthetic_max_queue_size: Option<usize>,
    /// Synthetic monitor script timeout in ms (`PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS`, default `60_000`).
    pub synthetic_script_timeout_ms: u64,
    /// The most screenshot bytes one synthetic check keeps, over every browser and screen size
    /// it runs (`PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK`, default 8 MiB, at most
    /// 24 MiB): each run is given its share of what the runs before it left.
    pub synthetic_max_screenshot_bytes_per_check: u64,
    /// Custom code script timeout in ms (`PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS`, default `60_000`).
    pub custom_code_script_timeout_ms: u64,
    /// Control-plane HTTP timeout in ms (`PROBE_API_REQUEST_TIMEOUT_IN_MS`, default `45_000`).
    pub api_request_timeout_ms: u64,
    /// Threshold in ms above which control-plane requests log a slow-request warning
    /// (`PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS`, default `10_000`, min `100`, `#14226`).
    pub api_slow_request_threshold_ms: u64,
    /// Whether recent WARN/ERROR logs, disconnections, and startup settings are sent in `/alive`
    /// (`PROBE_SEND_RECENT_LOGS`, default `true`, `#14223`).
    pub send_recent_logs: bool,
    /// Whether SSL checks verify certificate revocation via OCSP/CRL
    /// (`PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED`, default `true`).
    pub certificate_revocation_check_enabled: bool,
    /// Memory, in megabytes, the certificate revocation check keeps CRLs in
    /// (`PROBE_CRL_CACHE_MAX_MB`, default `64`, at least `1`).
    pub crl_cache_max_mb: u64,
    /// Operator-configured host IP addresses for containerized probes without host networking
    /// (`PROBE_HOST_IP_ADDRESSES`, `#10633`, `#14222`).
    pub host_ip_addresses: Vec<String>,
    /// Docker Compose `config.env` prefix (`PROBE_CONFIG_ENV_PREFIX`, matching `^GLOBAL_PROBE_[1-9][0-9]{0,2}$`, `#14224`).
    pub config_env_prefix: Option<String>,
    /// Helm chart deployment metadata (`PROBE_DEPLOYED_BY=helm`, `PROBE_HELM_VALUES_PATH`,
    /// `PROBE_AUTOSCALER`, `PROBE_AUTOSCALER_MAX_REPLICAS`, `#12962`, `#14224`).
    pub helm_deployment: Option<ProbeHelmDeployment>,
    /// Network device ingest batch size (`PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE`, default `25`).
    pub network_device_ingest_batch_size: usize,
    /// Network device ingest flush interval in ms (`PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS`, default `500`).
    pub network_device_ingest_flush_interval_ms: u64,
    /// Network device ingest max queue size (`PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE`, default `1000`).
    pub network_device_ingest_max_queue_size: usize,
    /// Hard wall-clock deadline for one network discovery sweep in ms
    /// (`PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS`, default `5_400_000` = 90 minutes, min `1000`).
    pub discovery_scan_timeout_ms: u64,
    /// Independent network discovery scans allowed to run concurrently on this probe
    /// (`PROBE_DISCOVERY_MAX_CONCURRENT_SCANS`, default `4`, range `1..=16`).
    pub discovery_max_concurrent_scans: usize,
    /// Minimum interval between incremental discovery progress uploads in ms
    /// (`PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS`, default `30_000`, min `5_000`).
    pub discovery_progress_interval_ms: u64,
    /// Explicit host-probe worker concurrency override within one discovery sweep
    /// (`PROBE_DISCOVERY_SCAN_CONCURRENCY`, default `0` = auto-sized, range `0..=1024`).
    pub discovery_scan_concurrency: usize,
    /// Optional fixed wall-clock budget for post-sweep reverse DNS lookups in ms
    /// (`PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS`, default `0` = auto-sized, override `1_000..=1_200_000`).
    pub discovery_reverse_dns_budget_ms: u64,
    /// Optional host cap override for post-sweep NetBIOS NBSTAT lookups
    /// (`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`, default `0` = default 2000, override `1..=4_000`).
    pub discovery_netbios_max_hosts: usize,
    /// Packet captures started from the dashboard: whether whoever runs the probe turned them
    /// on (`PROBE_PACKET_CAPTURE_ENABLED`), and its lower maximums
    /// (`PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS`, `PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB`),
    /// read as Node's `readPacketCaptureSettings` reads them.
    pub packet_capture: PacketCaptureSettings,
    /// The longest a monitor's whole check may take: one that has not ended by then has failed
    /// (`PROBE_MONITOR_CHECK_TIMEOUT_IN_MS`, 1 s to [`MAX_TIMER_DELAY_MS`]). The default is 15
    /// minutes, or the synthetic script timeout plus [`SYNTHETIC_WORKER_STARTUP_ALLOWANCE_MS`]
    /// plus the API request timeout when that is longer, as in the TS probe's `Config.ts`.
    pub monitor_check_timeout_ms: u64,
    /// Default monitor check retry limit (`PROBE_MONITOR_RETRY_LIMIT`, default `3`).
    pub monitor_retry_limit: u32,
    /// Whether HTTP/CustomCode/Synthetic monitors may reach RFC 1918/private IPs
    /// (`PROBE_ALLOW_PRIVATE_NETWORK_MONITORS`, default `false`; forced `false` on multi-tenant global probes).
    pub allow_private_network_monitors: bool,
    /// Why it is so, for the probe's log.
    pub(crate) private_network: PrivateNetworkPolicy,
    /// Whether the probe runs on OneUptime's cloud (`BILLING_ENABLED`): there a failed check
    /// first asks well-known sites whether the probe itself is online.
    pub billing_enabled: bool,
    /// Whether a self-hosted probe that reached the internet and lost it holds the failed
    /// checks of public addresses until it is back (`PROBE_HOLD_RESULTS_WHEN_OFFLINE`,
    /// default `true`), so their monitors keep their status.
    pub hold_results_when_offline: bool,
    /// Whether the probe asks sites on the internet whether it is online itself
    /// (`PROBE_INTERNET_ACCESS_CHECK_ENABLED`, default `true`). Off, for a network kept off
    /// the internet, it contacts none of them and reports every failed check as it is.
    pub internet_access_check_enabled: bool,
    /// Maximum concurrent traceroute executions (`PROBE_MAX_CONCURRENT_TRACEROUTES`, default `8`).
    pub max_concurrent_traceroutes: usize,
    /// Timeout for forwarding incoming requests (`PROBE_INGRESS_FORWARD_TIMEOUT_MS`, default `10_000`).
    pub ingress_forward_timeout_ms: u64,
    /// Retry limit for forwarding incoming requests (`PROBE_INGRESS_FORWARD_RETRY_LIMIT`, default `3`).
    pub ingress_forward_retry_limit: u32,
    /// Enable SNMP trap receiver (`PROBE_SNMP_TRAP_RECEIVER_ENABLED`, default `true`).
    pub snmp_trap_receiver_enabled: bool,
    /// Maximum OIDs per SNMP GET PDU (`PROBE_SNMP_GET_CHUNK_SIZE`, default `20`, min `1`).
    pub snmp_get_chunk_size: usize,
    /// UDP port for SNMP trap receiver (`PROBE_SNMP_TRAP_RECEIVER_PORT`, default `162`).
    pub snmp_trap_receiver_port: u16,
    /// Rate limit for SNMP traps per minute (`PROBE_SNMP_TRAP_RATE_LIMIT_PER_MINUTE`, default `300`).
    pub snmp_trap_rate_limit_per_minute: u32,
    /// Optional explicit hex SNMPv3 engine ID (`PROBE_SNMP_ENGINE_ID`).
    pub snmp_engine_id: Option<String>,
    /// Enable Syslog receiver (`PROBE_SYSLOG_RECEIVER_ENABLED`, default `true`).
    pub syslog_receiver_enabled: bool,
    /// UDP/TCP port for Syslog receiver (`PROBE_SYSLOG_RECEIVER_PORT`, default `5140`).
    pub syslog_receiver_port: u16,
    /// Rate limit for Syslog messages per minute (`PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE`, default `600`,
    /// `DEFAULT_SYSLOG_RATE_LIMIT_PER_MINUTE` of `SyslogReceiverDefaults.ts`).
    pub syslog_rate_limit_per_minute: u32,
    /// Enable NetFlow/IPFIX/sFlow collector (`PROBE_NETFLOW_RECEIVER_ENABLED`, default `true`).
    pub netflow_receiver_enabled: bool,
    /// UDP port for NetFlow (`PROBE_NETFLOW_RECEIVER_PORT`, default `2055`, `0` disables).
    pub netflow_receiver_port: u16,
    /// UDP port for IPFIX (`PROBE_IPFIX_RECEIVER_PORT`, default `4739`, `0` disables).
    pub ipfix_receiver_port: u16,
    /// UDP port for sFlow (`PROBE_SFLOW_RECEIVER_PORT`, default `6343`, `0` disables).
    pub sflow_receiver_port: u16,
    /// Rate limit for flow datagrams per minute (`PROBE_NETFLOW_RATE_LIMIT_PER_MINUTE`, default `6000`).
    pub netflow_rate_limit_per_minute: u32,
    /// How the flows' addresses are looked up in DNS (`PROBE_FLOW_NAME_LOOKUP_ENABLED`,
    /// `PROBE_FLOW_NAME_LOOKUPS_PER_MINUTE`, `PROBE_FLOW_NAME_DNS_SERVERS`).
    pub flow_names: FlowNameSettings,
    /// Optional `oneuptime-browser-runner` sidecar endpoint (`PROBE_BROWSER_RUNNER_URL`),
    /// supporting `http://...` or `unix:///path/to.sock`.
    pub browser_runner_url: Option<String>,
    /// The key the browser runner wants with each check (`PROBE_BROWSER_RUNNER_KEY`).
    pub browser_runner_key: Option<String>,
    /// The file that key is in when it is not set (`PROBE_BROWSER_RUNNER_KEY_FILE`), read for
    /// each check: a runner beside the probe writes a key of its own there when it starts.
    pub browser_runner_key_file: Option<String>,
    /// Reported probe build version (`APP_VERSION` or crate version).
    pub probe_version: String,
    /// Whether structured JSON logs are enabled (`LOG_FORMAT=json`).
    pub json_logs: bool,
    /// Disables probe self-telemetry exports (`DISABLE_TELEMETRY`, default `false`).
    pub disable_telemetry: bool,
    /// Optional OTLP HTTP exporter endpoint (`OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT`).
    pub otlp_endpoint: Option<String>,
    /// Optional OTLP HTTP exporter headers (`OPENTELEMETRY_EXPORTER_OTLP_HEADERS`, parsed via
    /// `ou_runtime::own_telemetry::read_otlp_headers`).
    #[serde(skip)]
    pub otlp_headers: BTreeMap<String, String>,
    /// Resolved OTLP headers for `/v1/traces` (`OPENTELEMETRY_EXPORTER_OTLP_HEADERS` over
    /// `OTEL_EXPORTER_OTLP_TRACES_HEADERS` over `OTEL_EXPORTER_OTLP_HEADERS`).
    #[serde(skip)]
    pub otlp_traces_headers: BTreeMap<String, String>,
    /// Resolved OTLP headers for `/v1/metrics`.
    #[serde(skip)]
    pub otlp_metrics_headers: BTreeMap<String, String>,
    /// Resolved OTLP headers for `/v1/logs`.
    #[serde(skip)]
    pub otlp_logs_headers: BTreeMap<String, String>,
    /// True when `OPENTELEMETRY_EXPORTER_OTLP_HEADERS=none` (explicitly export without headers).
    pub otlp_without_headers: bool,
    /// Periodic metrics export interval in ms (`OTEL_METRIC_EXPORT_INTERVAL`, default `60_000`).
    pub otlp_metric_export_interval_ms: u64,
    /// Per-request metrics/telemetry export timeout in ms (`OTEL_METRIC_EXPORT_TIMEOUT`, default `30_000`, capped at interval).
    pub otlp_metric_export_timeout_ms: u64,
    /// Optional OTLP metrics temporality preference (`OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE`).
    pub otlp_metrics_temporality: Option<String>,
    /// Optional OTLP traces sample ratio (`OPENTELEMETRY_TRACES_SAMPLE_RATIO`, `0.0..=1.0`).
    pub otlp_traces_sample_ratio: Option<f64>,
    /// Optional OTLP ingest traces sample ratio (`OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO`, `0.0..=1.0`).
    pub otlp_ingest_traces_sample_ratio: Option<f64>,
    /// The sampler that decides in place of the two (`OTEL_TRACES_SAMPLER`).
    #[serde(default)]
    pub otlp_traces_sampler: Option<TracesSampler>,
    /// Optional dedicated Prometheus scrape port (`OPENTELEMETRY_PROMETHEUS_PORT`).
    pub prometheus_port: Option<u16>,
    /// Bind host for the optional dedicated Prometheus scrape listener (`OTEL_EXPORTER_PROMETHEUS_HOST`, default `bind_host`).
    pub prometheus_host: String,
    /// OpenTelemetry resource attributes (service + Kubernetes/host identity).
    #[serde(skip)]
    pub telemetry_resource: Vec<OtlpResourceAttribute>,
    /// The certificate authorities of your own in the file `NODE_EXTRA_CA_CERTS` names,
    /// trusted beside the public ones in every TLS connection the probe makes.
    #[serde(skip)]
    pub trusted_cas: TrustedCas,
    /// The proxies the probe's requests go through (`HTTP_PROXY_URL`, `HTTPS_PROXY_URL`) and
    /// the hosts they skip (`NO_PROXY`), as the Node probe read them.
    #[serde(skip)]
    pub proxy: ProbeProxy,
    /// Non-fatal configuration warnings collected while parsing.
    pub warnings: Vec<ConfigWarning>,
}

impl std::fmt::Debug for ProbeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fn header_names(headers: &BTreeMap<String, String>) -> Vec<&str> {
            headers.keys().map(String::as_str).collect()
        }
        f.debug_struct("ProbeConfig")
            .field("oneuptime_base_url", &self.oneuptime_base_url)
            .field("probe_ingest_url", &self.probe_ingest_url)
            .field("probe_id", &self.probe_id)
            .field("probe_key", &"[REDACTED]")
            .field(
                "register_probe_key",
                &self.register_probe_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("probe_name", &self.probe_name)
            .field("hostname", &self.hostname)
            .field("bind_host", &self.bind_host)
            .field("port", &self.port)
            .field("probe_version", &self.probe_version)
            .field(
                "browser_runner_key",
                &self.browser_runner_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("otlp_headers_keys", &header_names(&self.otlp_headers))
            .field(
                "otlp_traces_headers_keys",
                &header_names(&self.otlp_traces_headers),
            )
            .field(
                "otlp_metrics_headers_keys",
                &header_names(&self.otlp_metrics_headers),
            )
            .field(
                "otlp_logs_headers_keys",
                &header_names(&self.otlp_logs_headers),
            )
            .field("warnings", &self.warnings)
            .finish_non_exhaustive()
    }
}

struct MonitoringSettings {
    monitoring_workers: usize,
    monitor_fetch_limit: usize,
    ingest_batch_size: usize,
    ingest_flush_interval_ms: u64,
    ingest_max_queue_size: usize,
    network_device_poll_concurrency: usize,
    synthetic_max_concurrency: usize,
    synthetic_max_queue_size: Option<usize>,
    synthetic_script_timeout_ms: u64,
    synthetic_max_screenshot_bytes_per_check: u64,
    custom_code_script_timeout_ms: u64,
    api_request_timeout_ms: u64,
    api_slow_request_threshold_ms: u64,
    send_recent_logs: bool,
    certificate_revocation_check_enabled: bool,
    crl_cache_max_mb: u64,
    host_ip_addresses: Vec<String>,
    config_env_prefix: Option<String>,
    helm_deployment: Option<ProbeHelmDeployment>,
}

fn parse_monitoring_settings(
    env: &EnvSource,
    warnings: &mut Vec<ConfigWarning>,
) -> MonitoringSettings {
    let monitoring_workers =
        usize::try_from(env.parse_int("PROBE_MONITORING_WORKERS", 10, Some(1), None, warnings))
            .unwrap_or(10);

    let monitor_fetch_limit =
        usize::try_from(env.parse_int("PROBE_MONITOR_FETCH_LIMIT", 50, Some(1), None, warnings))
            .unwrap_or(50);

    let ingest_batch_size =
        usize::try_from(env.parse_int("PROBE_INGEST_BATCH_SIZE", 50, Some(1), Some(200), warnings))
            .unwrap_or(50);

    let ingest_flush_interval_ms = u64::try_from(env.parse_int(
        "PROBE_INGEST_FLUSH_INTERVAL_MS",
        300,
        Some(0),
        Some(10_000),
        warnings,
    ))
    .unwrap_or(300);

    let ingest_max_queue_size = usize::try_from(env.parse_int(
        "PROBE_INGEST_MAX_QUEUE_SIZE",
        2000,
        Some(1),
        Some(50_000),
        warnings,
    ))
    .unwrap_or(2000);

    let network_device_poll_concurrency = usize::try_from(env.parse_int(
        "PROBE_NETWORK_DEVICE_POLL_CONCURRENCY",
        25,
        Some(1),
        None,
        warnings,
    ))
    .unwrap_or(25);

    let synthetic_max_concurrency = usize::try_from(env.parse_int(
        "PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY",
        4,
        Some(1),
        None,
        warnings,
    ))
    .unwrap_or(4);

    let default_synthetic_queue = i64::try_from(synthetic_max_concurrency.saturating_mul(4))
        .unwrap_or(16)
        .max(4);
    let queue_key = "PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE";
    let queue_size = env.parse_int(queue_key, default_synthetic_queue, Some(1), None, warnings);
    let synthetic_max_queue_size = env
        .get_non_empty(queue_key)
        .and_then(|_| usize::try_from(queue_size).ok());

    // At most what a timer holds less the worker's time to start, as the TS probe's
    // MAX_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS has it.
    let synthetic_script_timeout_ms = u64::try_from(env.parse_int(
        "PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS",
        60_000,
        Some(1),
        Some(MAX_SYNTHETIC_SCRIPT_TIMEOUT_MS),
        warnings,
    ))
    .unwrap_or(60_000);

    let synthetic_max_screenshot_bytes_per_check = u64::try_from(env.parse_int(
        "PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK",
        8 * 1024 * 1024,
        Some(0),
        Some(24 * 1024 * 1024),
        warnings,
    ))
    .unwrap_or(8 * 1024 * 1024);

    let custom_code_script_timeout_ms = u64::try_from(env.parse_int(
        "PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS",
        60_000,
        Some(1),
        None,
        warnings,
    ))
    .unwrap_or(60_000);

    let api_request_timeout_ms = u64::try_from(env.parse_int(
        "PROBE_API_REQUEST_TIMEOUT_IN_MS",
        45_000,
        Some(1_000),
        None,
        warnings,
    ))
    .unwrap_or(45_000);

    let api_slow_request_threshold_ms = u64::try_from(env.parse_int(
        "PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS",
        10_000,
        Some(100),
        None,
        warnings,
    ))
    .unwrap_or(10_000);

    let send_recent_logs = env.parse_switch("PROBE_SEND_RECENT_LOGS", true, false, warnings);
    let certificate_revocation_check_enabled = env.parse_switch(
        "PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED",
        true,
        false,
        warnings,
    );
    let crl_cache_max_mb =
        u64::try_from(env.parse_int("PROBE_CRL_CACHE_MAX_MB", 64, Some(1), None, warnings))
            .unwrap_or(crate::monitors::revocation::cache::DEFAULT_CRL_CACHE_MAX_MB);

    let parsed_host_ips =
        read_host_addresses_setting(env.get_non_empty("PROBE_HOST_IP_ADDRESSES").as_deref());
    if !parsed_host_ips.invalid.is_empty() {
        warnings.push(ConfigWarning {
            key: "PROBE_HOST_IP_ADDRESSES".to_string(),
            message: format!(
                "ignored invalid or local host IP entries: {}",
                parsed_host_ips.invalid.join(", ")
            ),
        });
    }
    let host_ip_addresses = parsed_host_ips.addresses;

    // Settings Node's probe read that this probe does not: said once at start, so an
    // operator who set one knows it has no effect (#14472, finding 13).
    for (key, message) in SETTINGS_THIS_PROBE_IGNORES {
        if env.get_non_empty(key).is_some() {
            warnings.push(ConfigWarning {
                key: (*key).to_string(),
                message: (*message).to_string(),
            });
        }
    }

    let config_env_prefix = env
        .get_non_empty("PROBE_CONFIG_ENV_PREFIX")
        .filter(|prefix| is_valid_config_env_prefix(prefix));
    let helm_deployment = parse_helm_deployment(env);

    MonitoringSettings {
        monitoring_workers,
        monitor_fetch_limit,
        ingest_batch_size,
        ingest_flush_interval_ms,
        ingest_max_queue_size,
        network_device_poll_concurrency,
        synthetic_max_concurrency,
        synthetic_max_queue_size,
        synthetic_script_timeout_ms,
        synthetic_max_screenshot_bytes_per_check,
        custom_code_script_timeout_ms,
        api_request_timeout_ms,
        api_slow_request_threshold_ms,
        send_recent_logs,
        certificate_revocation_check_enabled,
        crl_cache_max_mb,
        host_ip_addresses,
        config_env_prefix,
        helm_deployment,
    }
}

struct DiscoveryAndNetworkBatchSettings {
    network_device_ingest_batch_size: usize,
    network_device_ingest_flush_interval_ms: u64,
    network_device_ingest_max_queue_size: usize,
    discovery_scan_timeout_ms: u64,
    discovery_max_concurrent_scans: usize,
    discovery_progress_interval_ms: u64,
    discovery_scan_concurrency: usize,
    discovery_reverse_dns_budget_ms: u64,
    discovery_netbios_max_hosts: usize,
}

fn parse_discovery_and_network_batch_settings(
    env: &EnvSource,
    warnings: &mut Vec<ConfigWarning>,
) -> DiscoveryAndNetworkBatchSettings {
    let network_device_ingest_batch_size = usize::try_from(env.parse_int(
        "PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE",
        25,
        Some(1),
        Some(100),
        warnings,
    ))
    .unwrap_or(25);

    let network_device_ingest_flush_interval_ms = u64::try_from(env.parse_int(
        "PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS",
        500,
        Some(0),
        Some(10_000),
        warnings,
    ))
    .unwrap_or(500);

    let network_device_ingest_max_queue_size = usize::try_from(env.parse_int(
        "PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE",
        1000,
        Some(1),
        Some(20_000),
        warnings,
    ))
    .unwrap_or(1000);

    let discovery_scan_timeout_ms = u64::try_from(env.parse_int(
        "PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS",
        90 * 60 * 1_000,
        Some(1_000),
        Some(i64::try_from(MAX_TIMER_DELAY_MS).unwrap_or(i64::MAX)),
        warnings,
    ))
    .unwrap_or(90 * 60 * 1_000);

    let discovery_max_concurrent_scans = usize::try_from(env.parse_int(
        "PROBE_DISCOVERY_MAX_CONCURRENT_SCANS",
        4,
        Some(1),
        Some(16),
        warnings,
    ))
    .unwrap_or(4);

    let discovery_progress_interval_ms = u64::try_from(env.parse_int(
        "PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS",
        30_000,
        Some(5_000),
        Some(i64::try_from(MAX_TIMER_DELAY_MS).unwrap_or(i64::MAX)),
        warnings,
    ))
    .unwrap_or(30_000);

    let discovery_scan_concurrency = usize::try_from(env.parse_int(
        "PROBE_DISCOVERY_SCAN_CONCURRENCY",
        0,
        Some(0),
        Some(1_024),
        warnings,
    ))
    .unwrap_or(0);

    let discovery_reverse_dns_budget_ms = u64::try_from(env.parse_int(
        "PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS",
        0,
        Some(1_000),
        Some(20 * 60 * 1_000),
        warnings,
    ))
    .unwrap_or(0);

    let discovery_netbios_max_hosts = usize::try_from(env.parse_int(
        "PROBE_DISCOVERY_NETBIOS_MAX_HOSTS",
        0,
        Some(1),
        Some(4_000),
        warnings,
    ))
    .unwrap_or(0);

    DiscoveryAndNetworkBatchSettings {
        network_device_ingest_batch_size,
        network_device_ingest_flush_interval_ms,
        network_device_ingest_max_queue_size,
        discovery_scan_timeout_ms,
        discovery_max_concurrent_scans,
        discovery_progress_interval_ms,
        discovery_scan_concurrency,
        discovery_reverse_dns_budget_ms,
        discovery_netbios_max_hosts,
    }
}

struct PassiveReceiverSettings {
    snmp_trap_receiver_enabled: bool,
    snmp_trap_receiver_port: u16,
    snmp_trap_rate_limit_per_minute: u32,
    syslog_receiver_enabled: bool,
    syslog_receiver_port: u16,
    syslog_rate_limit_per_minute: u32,
    netflow_receiver_enabled: bool,
    netflow_receiver_port: u16,
    ipfix_receiver_port: u16,
    sflow_receiver_port: u16,
    netflow_rate_limit_per_minute: u32,
    flow_names: FlowNameSettings,
    snmp_get_chunk_size: usize,
}

fn parse_passive_receiver_settings(
    env: &EnvSource,
    is_hosted_global_probe: bool,
    warnings: &mut Vec<ConfigWarning>,
) -> PassiveReceiverSettings {
    let snmp_trap_receiver_enabled =
        env.parse_switch("PROBE_SNMP_TRAP_RECEIVER_ENABLED", true, false, warnings);
    let snmp_trap_receiver_port = env.parse_port("PROBE_SNMP_TRAP_RECEIVER_PORT", 162, warnings);
    let snmp_trap_rate_limit_per_minute = u32::try_from(env.parse_int(
        "PROBE_SNMP_TRAP_RATE_LIMIT_PER_MINUTE",
        300,
        Some(1),
        None,
        warnings,
    ))
    .unwrap_or(300);

    let syslog_receiver_enabled =
        env.parse_switch("PROBE_SYSLOG_RECEIVER_ENABLED", true, false, warnings);
    let syslog_receiver_port = env.parse_port("PROBE_SYSLOG_RECEIVER_PORT", 5140, warnings);
    let syslog_rate_limit_per_minute = u32::try_from(env.parse_int(
        "PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE",
        600,
        Some(1),
        None,
        warnings,
    ))
    .unwrap_or(600);

    let netflow_receiver_enabled =
        env.parse_switch("PROBE_NETFLOW_RECEIVER_ENABLED", true, false, warnings);
    let netflow_receiver_port = u16::try_from(env.parse_int(
        "PROBE_NETFLOW_RECEIVER_PORT",
        2055,
        Some(0),
        Some(65535),
        warnings,
    ))
    .unwrap_or(2055);
    let ipfix_receiver_port = u16::try_from(env.parse_int(
        "PROBE_IPFIX_RECEIVER_PORT",
        4739,
        Some(0),
        Some(65535),
        warnings,
    ))
    .unwrap_or(4739);
    let sflow_receiver_port = u16::try_from(env.parse_int(
        "PROBE_SFLOW_RECEIVER_PORT",
        6343,
        Some(0),
        Some(65535),
        warnings,
    ))
    .unwrap_or(6343);
    let netflow_rate_limit_per_minute = u32::try_from(env.parse_int(
        "PROBE_NETFLOW_RATE_LIMIT_PER_MINUTE",
        6000,
        Some(1),
        None,
        warnings,
    ))
    .unwrap_or(6000);

    let lookups_per_minute = u32::try_from(env.parse_int(
        "PROBE_FLOW_NAME_LOOKUPS_PER_MINUTE",
        i64::from(DEFAULT_LOOKUPS_PER_MINUTE),
        Some(0),
        Some(i64::from(MAX_LOOKUPS_PER_MINUTE)),
        warnings,
    ))
    .unwrap_or(DEFAULT_LOOKUPS_PER_MINUTE);
    let (servers, not_servers) = env
        .get_non_empty("PROBE_FLOW_NAME_DNS_SERVERS")
        .map(|servers| parse_dns_servers(&servers))
        .unwrap_or_default();
    if !not_servers.is_empty() {
        warnings.push(ConfigWarning {
            key: "PROBE_FLOW_NAME_DNS_SERVERS".to_string(),
            message: format!(
                "PROBE_FLOW_NAME_DNS_SERVERS: not a DNS server address, left out: {}. Write each as an IP address, with a port if it is not 53 (10.0.0.53:5353, [fd00::53]:53).",
                not_servers.join(", ")
            ),
        });
    }
    let flow_names = FlowNameSettings {
        is_enabled: env.parse_switch("PROBE_FLOW_NAME_LOOKUP_ENABLED", true, false, warnings),
        // A global probe of a hosted instance, which every sign-up shares, asks about
        // public addresses only. A self-hosted instance's own runs in its operator's
        // network, and asks like a project's probe.
        looks_up_private_addresses: !is_hosted_global_probe,
        lookups_per_minute,
        servers,
    };

    let snmp_get_chunk_size = usize::try_from(env.parse_int(
        "PROBE_SNMP_GET_CHUNK_SIZE",
        DEFAULT_SNMP_GET_CHUNK_SIZE as i64,
        Some(1),
        None,
        warnings,
    ))
    .unwrap_or(DEFAULT_SNMP_GET_CHUNK_SIZE);

    PassiveReceiverSettings {
        snmp_trap_receiver_enabled,
        snmp_trap_receiver_port,
        snmp_trap_rate_limit_per_minute,
        syslog_receiver_enabled,
        syslog_receiver_port,
        syslog_rate_limit_per_minute,
        netflow_receiver_enabled,
        netflow_receiver_port,
        ipfix_receiver_port,
        sflow_receiver_port,
        netflow_rate_limit_per_minute,
        flow_names,
        snmp_get_chunk_size,
    }
}

struct SelfTelemetrySettings {
    disable_telemetry: bool,
    otlp_endpoint: Option<String>,
    otlp_headers: BTreeMap<String, String>,
    otlp_traces_headers: BTreeMap<String, String>,
    otlp_metrics_headers: BTreeMap<String, String>,
    otlp_logs_headers: BTreeMap<String, String>,
    otlp_without_headers: bool,
    otlp_metric_export_interval_ms: u64,
    otlp_metric_export_timeout_ms: u64,
    otlp_metrics_temporality: Option<String>,
    otlp_traces_sample_ratio: Option<f64>,
    otlp_ingest_traces_sample_ratio: Option<f64>,
    otlp_traces_sampler: Option<TracesSampler>,
    prometheus_port: Option<u16>,
    prometheus_host: String,
    telemetry_resource: Vec<OtlpResourceAttribute>,
}

fn parse_self_telemetry_settings(
    env: &EnvSource,
    hostname: &str,
    bind_host: &str,
    probe_version: &str,
    warnings: &mut Vec<ConfigWarning>,
) -> SelfTelemetrySettings {
    let disable_telemetry = env.parse_switch("DISABLE_TELEMETRY", false, false, warnings);
    let otlp_endpoint = env
        .get_non_empty(OTLP_ENDPOINT_SETTING)
        .map(|s| s.trim_end_matches('/').to_string());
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
            warnings.push(ConfigWarning {
                key: OTLP_HEADERS_SETTING.to_string(),
                message: problem,
            });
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
                warnings.push(ConfigWarning {
                    key: OTLP_HEADERS_SETTING.to_string(),
                    message: problem,
                });
            }
        }
    }
    let otlp_headers = headers_read.headers;
    let otlp_metric_export_interval = read_bounded_ms(
        env.get("OTEL_METRIC_EXPORT_INTERVAL"),
        60_000,
        1_000,
        600_000,
    );
    let otlp_metric_export_timeout = read_bounded_ms(
        env.get("OTEL_METRIC_EXPORT_TIMEOUT"),
        30_000,
        1_000,
        300_000,
    )
    .min(otlp_metric_export_interval);
    let otlp_metrics_temporality =
        env.get_non_empty("OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE");
    let otlp_traces_sample_ratio =
        parse_optional_ratio(env, "OPENTELEMETRY_TRACES_SAMPLE_RATIO", warnings);
    let otlp_ingest_traces_sample_ratio =
        parse_optional_ratio(env, "OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO", warnings);
    let otlp_traces_sampler = TracesSampler::from_env(env, warnings);
    let prometheus_port = match read_prometheus_port(env.get(PROMETHEUS_PORT_SETTING)) {
        Ok(Some(port)) => {
            if disable_telemetry {
                warnings.push(ConfigWarning {
                    key: PROMETHEUS_PORT_SETTING.to_string(),
                    message: NOT_SERVED_WITH_TELEMETRY_OFF.to_string(),
                });
            }
            Some(port)
        }
        Ok(None) => None,
        Err(problem) => {
            warnings.push(ConfigWarning {
                key: PROMETHEUS_PORT_SETTING.to_string(),
                message: problem,
            });
            None
        }
    };
    let prometheus_host = env
        .get_non_empty("OTEL_EXPORTER_PROMETHEUS_HOST")
        .unwrap_or_else(|| bind_host.to_string());
    let deployment_env = env
        .get_non_empty("NODE_ENV")
        .or_else(|| env.get_non_empty("ENVIRONMENT"));
    let telemetry_resource = service_resource_attributes(
        crate::self_telemetry::PROBE_TELEMETRY_SERVICE_NAME,
        probe_version,
        deployment_env.as_deref(),
        hostname,
        &|key| env.get(key).map(ToString::to_string),
        &read_k8s_service_account_namespace,
    );

    SelfTelemetrySettings {
        disable_telemetry,
        otlp_endpoint,
        otlp_headers,
        otlp_traces_headers,
        otlp_metrics_headers,
        otlp_logs_headers,
        otlp_without_headers,
        otlp_metric_export_interval_ms: u64::try_from(otlp_metric_export_interval.as_millis())
            .unwrap_or(60_000),
        otlp_metric_export_timeout_ms: u64::try_from(otlp_metric_export_timeout.as_millis())
            .unwrap_or(30_000),
        otlp_metrics_temporality,
        otlp_traces_sample_ratio,
        otlp_ingest_traces_sample_ratio,
        otlp_traces_sampler,
        prometheus_port,
        prometheus_host,
        telemetry_resource,
    }
}

/// What the probe calls itself to OneUptime.
pub(crate) fn probe_user_agent(probe_version: &str) -> String {
    program_user_agent("OneUptime-Probe", probe_version)
}

/// What a probe is told that does not know where OneUptime is. The docs quote its first words, and
/// those of a missing key and ID (Custom Probes, The probe stops right after it starts).
const NO_SERVER_ADDRESS: &str = "Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set, so this probe does not know which OneUptime server to report to. Set ONEUPTIME_URL to the server's address, such as https://oneuptime.com, then start the probe again.";
/// What a probe without its ID or its key is told to do.
const COPY_ID_AND_KEY: &str = "Open the probe under Monitors > Settings > Probes, copy its Probe ID and Probe Key, and set them as PROBE_ID and PROBE_KEY where the probe runs, then start the probe again.";

fn not_set(key: &str, reason: String) -> ConfigError {
    ConfigError::InvalidValue {
        key: key.to_string(),
        reason,
    }
}

impl ProbeConfig {
    /// Starts a client for the probe's requests to OneUptime: they go through its proxy, trust
    /// its certificate authorities, and say what sends them.
    pub(crate) fn client_for_oneuptime(&self) -> reqwest::ClientBuilder {
        self.proxy
            .for_oneuptime(self.trusted_cas.trusted_by(reqwest::Client::builder()))
            .user_agent(probe_user_agent(&self.probe_version))
    }

    /// Parses `ProbeConfig` from `env` with an optional CLI `--port` override.
    pub fn from_env(env: &EnvSource, port_override: Option<u16>) -> Result<Self, ConfigError> {
        let mut warnings = Vec::new();

        let raw_url = env
            .get_non_empty("ONEUPTIME_URL")
            .or_else(|| env.get_non_empty("PROBE_INGEST_URL"))
            .ok_or_else(|| not_set("ONEUPTIME_URL", NO_SERVER_ADDRESS.to_string()))?;

        let (oneuptime_base_url, probe_ingest_url) = normalize_ingest_urls(&raw_url)?;

        // PROBE_KEY_FILE, as SecretFiles reads a NAME_FILE: the file wins over PROBE_KEY, and
        // one that cannot be read or is empty stops the probe.
        let probe_key = match env.get_non_empty("PROBE_KEY_FILE") {
            Some(file) => read_secret_file("PROBE_KEY_FILE", &file)?,
            None => env.get_non_empty("PROBE_KEY").ok_or_else(|| {
                let why = "PROBE_KEY is not set, so this probe cannot sign in to OneUptime.";
                not_set("PROBE_KEY", format!("{why} {COPY_ID_AND_KEY}"))
            })?,
        };

        let probe_id = env.get_non_empty("PROBE_ID");
        let register_probe_key = env.get_non_empty("REGISTER_PROBE_KEY");

        let port = match port_override {
            Some(0) => {
                return Err(ConfigError::InvalidValue {
                    key: "PORT".to_string(),
                    reason: "port must be between 1 and 65535".to_string(),
                });
            }
            Some(p) => p,
            None => env.parse_port("PORT", 3874, &mut warnings),
        };

        let ingress_port = match env.get_non_empty("PROBE_INGRESS_PORT") {
            Some(_) => {
                let raw =
                    env.parse_int("PROBE_INGRESS_PORT", 0, Some(0), Some(65535), &mut warnings);
                if raw > 0 {
                    u16::try_from(raw).ok()
                } else {
                    None
                }
            }
            None => None,
        };

        let monitoring = parse_monitoring_settings(env, &mut warnings);
        let discovery = parse_discovery_and_network_batch_settings(env, &mut warnings);
        let packet_capture = read_packet_capture_settings(env);

        let default_check_timeout_ms = (monitoring.synthetic_script_timeout_ms
            + SYNTHETIC_WORKER_STARTUP_ALLOWANCE_MS)
            .saturating_add(monitoring.api_request_timeout_ms)
            .clamp(MONITOR_CHECK_TIMEOUT_BASELINE_MS, MAX_TIMER_DELAY_MS);
        let monitor_check_timeout_ms = u64::try_from(env.parse_int(
            "PROBE_MONITOR_CHECK_TIMEOUT_IN_MS",
            i64::try_from(default_check_timeout_ms).unwrap_or(i64::MAX),
            Some(1_000),
            Some(i64::try_from(MAX_TIMER_DELAY_MS).unwrap_or(i64::MAX)),
            &mut warnings,
        ))
        .unwrap_or(default_check_timeout_ms);

        let monitor_retry_limit = u32::try_from(env.parse_int(
            "PROBE_MONITOR_RETRY_LIMIT",
            3,
            Some(0),
            Some(20),
            &mut warnings,
        ))
        .unwrap_or(3);

        let billing_enabled = env.parse_switch("BILLING_ENABLED", false, true, &mut warnings);
        let hold_results_when_offline = env.parse_switch(
            "PROBE_HOLD_RESULTS_WHEN_OFFLINE",
            true,
            false,
            &mut warnings,
        );
        let internet_access_check_enabled = env.parse_switch(
            "PROBE_INTERNET_ACCESS_CHECK_ENABLED",
            true,
            false,
            &mut warnings,
        );
        let is_hosted_global_probe = register_probe_key.is_some() && billing_enabled;
        let private_network = PrivateNetworkPolicy::new(
            env.get(private_network::SETTING),
            register_probe_key.is_some(),
            billing_enabled,
        );

        let max_concurrent_traceroutes = usize::try_from(env.parse_int(
            "PROBE_MAX_CONCURRENT_TRACEROUTES",
            8,
            Some(1),
            Some(64),
            &mut warnings,
        ))
        .unwrap_or(8);

        let ingress_forward_timeout_ms = u64::try_from(env.parse_int(
            "PROBE_INGRESS_FORWARD_TIMEOUT_MS",
            10_000,
            Some(1_000),
            None,
            &mut warnings,
        ))
        .unwrap_or(10_000);

        let ingress_forward_retry_limit = u32::try_from(env.parse_int(
            "PROBE_INGRESS_FORWARD_RETRY_LIMIT",
            3,
            Some(0),
            Some(10),
            &mut warnings,
        ))
        .unwrap_or(3);

        let passive = parse_passive_receiver_settings(env, is_hosted_global_probe, &mut warnings);

        let hostname = env
            .get_non_empty("HOSTNAME")
            .unwrap_or_else(|| "localhost".to_string());
        let bind_host = env
            .get_non_empty("BIND_HOST")
            .unwrap_or_else(|| "0.0.0.0".to_string());
        let probe_version = env
            .get_non_empty("APP_VERSION")
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());

        let telemetry = parse_self_telemetry_settings(
            env,
            &hostname,
            &bind_host,
            &probe_version,
            &mut warnings,
        );

        let log_format = env.parse_enum("LOG_FORMAT", &["text", "json"], "text", &mut warnings);
        let trusted_cas = TrustedCas::from_env(env, &mut warnings);
        let proxy = ProbeProxy::from_env(env, &mut warnings)?;

        Ok(Self {
            oneuptime_base_url,
            probe_ingest_url,
            probe_id,
            probe_key,
            register_probe_key,
            probe_name: env.get_non_empty("PROBE_NAME"),
            probe_description: env.get_non_empty("PROBE_DESCRIPTION"),
            hostname,
            bind_host,
            port,
            ingress_port,
            monitoring_workers: monitoring.monitoring_workers,
            monitor_fetch_limit: monitoring.monitor_fetch_limit,
            ingest_batch_size: monitoring.ingest_batch_size,
            ingest_flush_interval_ms: monitoring.ingest_flush_interval_ms,
            ingest_max_queue_size: monitoring.ingest_max_queue_size,
            network_device_poll_concurrency: monitoring.network_device_poll_concurrency,
            synthetic_max_concurrency: monitoring.synthetic_max_concurrency,
            synthetic_max_queue_size: monitoring.synthetic_max_queue_size,
            synthetic_script_timeout_ms: monitoring.synthetic_script_timeout_ms,
            synthetic_max_screenshot_bytes_per_check: monitoring
                .synthetic_max_screenshot_bytes_per_check,
            custom_code_script_timeout_ms: monitoring.custom_code_script_timeout_ms,
            api_request_timeout_ms: monitoring.api_request_timeout_ms,
            api_slow_request_threshold_ms: monitoring.api_slow_request_threshold_ms,
            send_recent_logs: monitoring.send_recent_logs,
            certificate_revocation_check_enabled: monitoring.certificate_revocation_check_enabled,
            crl_cache_max_mb: monitoring.crl_cache_max_mb,
            host_ip_addresses: monitoring.host_ip_addresses,
            config_env_prefix: monitoring.config_env_prefix,
            helm_deployment: monitoring.helm_deployment,
            network_device_ingest_batch_size: discovery.network_device_ingest_batch_size,
            network_device_ingest_flush_interval_ms: discovery
                .network_device_ingest_flush_interval_ms,
            network_device_ingest_max_queue_size: discovery.network_device_ingest_max_queue_size,
            discovery_scan_timeout_ms: discovery.discovery_scan_timeout_ms,
            discovery_max_concurrent_scans: discovery.discovery_max_concurrent_scans,
            discovery_progress_interval_ms: discovery.discovery_progress_interval_ms,
            discovery_scan_concurrency: discovery.discovery_scan_concurrency,
            discovery_reverse_dns_budget_ms: discovery.discovery_reverse_dns_budget_ms,
            discovery_netbios_max_hosts: discovery.discovery_netbios_max_hosts,
            packet_capture,
            monitor_check_timeout_ms,
            monitor_retry_limit,
            allow_private_network_monitors: private_network.is_allowed,
            private_network,
            billing_enabled,
            hold_results_when_offline,
            internet_access_check_enabled,
            max_concurrent_traceroutes,
            ingress_forward_timeout_ms,
            ingress_forward_retry_limit,
            snmp_trap_receiver_enabled: passive.snmp_trap_receiver_enabled,
            snmp_get_chunk_size: passive.snmp_get_chunk_size,
            snmp_trap_receiver_port: passive.snmp_trap_receiver_port,
            snmp_trap_rate_limit_per_minute: passive.snmp_trap_rate_limit_per_minute,
            snmp_engine_id: env.get_non_empty("PROBE_SNMP_ENGINE_ID"),
            syslog_receiver_enabled: passive.syslog_receiver_enabled,
            syslog_receiver_port: passive.syslog_receiver_port,
            syslog_rate_limit_per_minute: passive.syslog_rate_limit_per_minute,
            netflow_receiver_enabled: passive.netflow_receiver_enabled,
            netflow_receiver_port: passive.netflow_receiver_port,
            ipfix_receiver_port: passive.ipfix_receiver_port,
            sflow_receiver_port: passive.sflow_receiver_port,
            netflow_rate_limit_per_minute: passive.netflow_rate_limit_per_minute,
            flow_names: passive.flow_names,
            browser_runner_url: env.get_non_empty("PROBE_BROWSER_RUNNER_URL"),
            browser_runner_key: env.get_non_empty("PROBE_BROWSER_RUNNER_KEY"),
            browser_runner_key_file: env.get_non_empty("PROBE_BROWSER_RUNNER_KEY_FILE"),
            probe_version,
            json_logs: log_format == "json",
            disable_telemetry: telemetry.disable_telemetry,
            otlp_endpoint: telemetry.otlp_endpoint,
            otlp_headers: telemetry.otlp_headers,
            otlp_traces_headers: telemetry.otlp_traces_headers,
            otlp_metrics_headers: telemetry.otlp_metrics_headers,
            otlp_logs_headers: telemetry.otlp_logs_headers,
            otlp_without_headers: telemetry.otlp_without_headers,
            otlp_metric_export_interval_ms: telemetry.otlp_metric_export_interval_ms,
            otlp_metric_export_timeout_ms: telemetry.otlp_metric_export_timeout_ms,
            otlp_metrics_temporality: telemetry.otlp_metrics_temporality,
            otlp_traces_sample_ratio: telemetry.otlp_traces_sample_ratio,
            otlp_ingest_traces_sample_ratio: telemetry.otlp_ingest_traces_sample_ratio,
            otlp_traces_sampler: telemetry.otlp_traces_sampler,
            prometheus_port: telemetry.prometheus_port,
            prometheus_host: telemetry.prometheus_host,
            telemetry_resource: telemetry.telemetry_resource,
            trusted_cas,
            proxy,
            warnings,
        })
    }

    /// Rejects shipped placeholder secrets (`"secret"`, `"please-change-this-to-random-value"`)
    /// before the probe sends any control-plane request.
    pub fn validate_secrets(&self) -> Result<(), ConfigError> {
        if let Some(ref reg_key) = self.register_probe_key {
            if is_shipped_secret_value(Some(reg_key)) {
                return Err(ConfigError::InvalidValue {
                    key: "REGISTER_PROBE_KEY".to_string(),
                    reason: "REGISTER_PROBE_KEY is still a shipped placeholder secret; set a strong random value".to_string(),
                });
            }
        }
        if is_shipped_secret_value(Some(&self.probe_key)) {
            return Err(ConfigError::InvalidValue {
                key: "PROBE_KEY".to_string(),
                reason:
                    "PROBE_KEY is still a shipped placeholder secret; set a strong random value"
                        .to_string(),
            });
        }
        if self.register_probe_key.is_none() && self.probe_id.is_none() {
            let why = "PROBE_ID is not set, so OneUptime cannot tell which probe this is.";
            let global = "A global probe sets REGISTER_PROBE_KEY instead.";
            return Err(not_set(
                "PROBE_ID",
                format!("{why} {COPY_ID_AND_KEY} {global}"),
            ));
        }
        Ok(())
    }

    /// Returns the total concurrent lightweight monitor check ceiling.
    pub fn max_concurrent_monitor_checks(&self) -> usize {
        self.monitoring_workers
            .saturating_mul(self.monitor_fetch_limit)
            .max(1)
    }

    /// Returns an actionable warning if classic monitor batching is inverted
    /// (`monitoring_workers > 10 && monitor_fetch_limit < 10`), matching `Config.ts`.
    pub fn inverted_monitor_batching_warning(&self) -> Option<String> {
        if self.monitoring_workers > 10 && self.monitor_fetch_limit < 10 {
            let total = self.monitoring_workers * self.monitor_fetch_limit;
            let rec_limit = self.monitor_fetch_limit.max(50);
            let rec_workers = total.div_ceil(rec_limit).clamp(1, 10);
            Some(format!(
                "Inverted monitor batching detected: PROBE_MONITORING_WORKERS={} (> 10) with PROBE_MONITOR_FETCH_LIMIT={} (< 10). Increase PROBE_MONITOR_FETCH_LIMIT (e.g. {rec_limit}) and reduce PROBE_MONITORING_WORKERS (e.g. {rec_workers}).",
                self.monitoring_workers, self.monitor_fetch_limit
            ))
        } else {
            None
        }
    }

    /// Returns `true` when this probe is registered as a global probe via `REGISTER_PROBE_KEY`.
    pub fn is_global_probe(&self) -> bool {
        self.register_probe_key.is_some()
    }

    /// Whether projects that do not trust each other may share this probe: one that registered
    /// itself with `REGISTER_PROBE_KEY`, which every project can select, or any probe of a hosted
    /// instance (`BILLING_ENABLED`), as a probe made global in the Admin Dashboard does not know
    /// that it is.
    pub fn is_shared_probe(&self) -> bool {
        self.register_probe_key.is_some() || self.billing_enabled
    }

    /// Returns `true` when this probe runs on a billing-enabled multi-tenant cloud
    /// instance, failing closed even if registered manually without `REGISTER_PROBE_KEY`.
    pub fn is_multi_tenant_global_probe(&self) -> bool {
        self.billing_enabled
    }

    /// Returns the refusal hint appended when a monitor targets a private network
    /// address while `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` is false, matching
    /// `PrivateNetworkMonitorPolicy.getRefusalHint` byte-for-byte.
    pub fn private_network_refusal_hint(&self) -> &'static str {
        private_network_refusal_hint(self.register_probe_key.is_some(), self.billing_enabled)
    }

    /// Returns a safe, secret-free startup settings JSON object for `recentProblems.startupSettings`.
    pub fn startup_settings_json(&self) -> Value {
        json!({
            "probeIngestUrl": self.probe_ingest_url,
            "hostname": self.hostname,
            "probeVersion": self.probe_version,
            "monitoringWorkers": self.monitoring_workers,
            "monitorFetchLimit": self.monitor_fetch_limit,
            "ingestBatchSize": self.ingest_batch_size,
            "ingestFlushIntervalMs": self.ingest_flush_interval_ms,
            "networkDevicePollConcurrency": self.network_device_poll_concurrency,
            "syntheticMaxConcurrency": self.synthetic_max_concurrency,
            "apiRequestTimeoutMs": self.api_request_timeout_ms,
            "apiSlowRequestThresholdMs": self.api_slow_request_threshold_ms,
            "allowPrivateNetworkMonitors": self.allow_private_network_monitors,
            "holdResultsWhenOffline": self.hold_results_when_offline,
            "internetAccessCheckEnabled": self.internet_access_check_enabled,
            "sendRecentLogs": self.send_recent_logs,
            "configEnvPrefix": self.config_env_prefix,
            "helmDeployment": self.helm_deployment,
            "packetCaptureEnabled": self.packet_capture.is_enabled,
            "proxyConfigured": self.proxy.is_configured(),
            "proxy": self.proxy.settings_json(),
            "dnsServers": dns_servers_of_this_machine(),
            "ownCaCertificates": self.trusted_cas.len(),
            "platform": format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
            "snmpGetChunkSize": self.snmp_get_chunk_size,
            "discoveryScanTimeoutMs": self.discovery_scan_timeout_ms,
            "discoveryMaxConcurrentScans": self.discovery_max_concurrent_scans,
            "discoveryProgressIntervalMs": self.discovery_progress_interval_ms,
            "discoveryScanConcurrency": self.discovery_scan_concurrency,
            "discoveryReverseDnsBudgetMs": self.discovery_reverse_dns_budget_ms,
            "discoveryNetbiosMaxHosts": self.discovery_netbios_max_hosts,
            "disableTelemetry": self.disable_telemetry,
            "otlpEndpointConfigured": self.otlp_endpoint.is_some(),
            "prometheusPort": self.prometheus_port,
        })
    }

    /// Returns the distinct non-zero UDP ports the flow collector should bind.
    pub fn netflow_listening_ports(&self) -> Vec<u16> {
        let mut ports = Vec::new();
        for p in [
            self.netflow_receiver_port,
            self.ipfix_receiver_port,
            self.sflow_receiver_port,
        ] {
            if p > 0 && !ports.contains(&p) {
                ports.push(p);
            }
        }
        ports
    }
}

/// The DNS servers that `/etc/resolv.conf` lists. Empty where there is no such file.
fn dns_servers_of_this_machine() -> Vec<String> {
    let listed = std::fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
    let servers = resolv_conf_nameservers(&listed);
    servers.iter().map(ToString::to_string).collect()
}

/// Computes the exact refusal hint for a blocked private-network address matching
/// `PrivateNetworkMonitorPolicy.getRefusalHint` across all three probe modes:
/// 1. Hosted multi-tenant global probe (`REGISTER_PROBE_KEY` set + billing enabled),
/// 2. Self-hosted auto-registered global probe (`REGISTER_PROBE_KEY` set, billing off),
/// 3. Custom/private probe (`REGISTER_PROBE_KEY` unset).
pub const fn private_network_refusal_hint(
    is_auto_registered_global_probe: bool,
    billing_enabled: bool,
) -> &'static str {
    if is_auto_registered_global_probe && billing_enabled {
        " Global probes cannot monitor private network addresses. Deploy and select a private probe for this target."
    } else if is_auto_registered_global_probe {
        " Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it (probes.<name>.allowPrivateNetworkMonitors in the Helm chart). This is a global probe, so that allows it for every project on this instance; otherwise, select a private probe deployed on that network."
    } else {
        " Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it."
    }
}

/// Settings Node's probe read that this probe does not, and what to tell an operator who
/// set one.
const SETTINGS_THIS_PROBE_IGNORES: &[(&str, &str)] = &[
    (
        "SQL_SERVER_ODBC_DRIVER",
        "SQL_SERVER_ODBC_DRIVER is set, but this probe connects to SQL Server without ODBC and ignores it.",
    ),
];

fn parse_optional_ratio(
    env: &EnvSource,
    key: &str,
    warnings: &mut Vec<ConfigWarning>,
) -> Option<f64> {
    let raw = env.get_non_empty(key)?;
    match raw.trim().parse::<f64>() {
        Ok(v) if v.is_finite() => Some(v.clamp(0.0, 1.0)),
        _ => {
            warnings.push(ConfigWarning {
                key: key.to_string(),
                message: format!("invalid ratio '{raw}' for {key}, ignoring"),
            });
            None
        }
    }
}

fn is_valid_config_env_prefix(prefix: &str) -> bool {
    let Some(suffix) = prefix.trim().strip_prefix("GLOBAL_PROBE_") else {
        return false;
    };
    !suffix.is_empty()
        && suffix.len() <= 3
        && !suffix.starts_with('0')
        && suffix.bytes().all(|b| b.is_ascii_digit())
}

fn is_valid_helm_values_path(path: &str) -> bool {
    let Some(name) = path.strip_prefix("probes.") else {
        return false;
    };
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && name.len() <= 63
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn parse_helm_deployment(env: &EnvSource) -> Option<ProbeHelmDeployment> {
    if env.get_non_empty("PROBE_DEPLOYED_BY").as_deref() != Some("helm") {
        return None;
    }
    let values_path = env.get_non_empty("PROBE_HELM_VALUES_PATH")?;
    if !is_valid_helm_values_path(&values_path) {
        return None;
    }
    let autoscaler = match env.get_non_empty("PROBE_AUTOSCALER").as_deref() {
        Some("none") => ProbeAutoscaler::None,
        Some("keda") => ProbeAutoscaler::Keda,
        Some("hpa") => ProbeAutoscaler::Hpa,
        _ => return None,
    };
    let max_replicas = if autoscaler == ProbeAutoscaler::None {
        None
    } else {
        env.get_non_empty("PROBE_AUTOSCALER_MAX_REPLICAS")
            .and_then(|raw| raw.parse::<u32>().ok())
            .filter(|&count| (1..=10_000).contains(&count))
    };
    Some(ProbeHelmDeployment {
        values_path,
        autoscaler,
        max_replicas,
    })
}

fn normalize_ingest_urls(raw: &str) -> Result<(String, String), ConfigError> {
    let parsed = Url::parse(raw.trim()).map_err(|err| ConfigError::InvalidValue {
        key: "ONEUPTIME_URL".to_string(),
        reason: format!("invalid URL '{raw}': {err}"),
    })?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(ConfigError::InvalidValue {
            key: "ONEUPTIME_URL".to_string(),
            reason: format!("URL must use http or https with a host: '{raw}'"),
        });
    }
    let trimmed = parsed.as_str().trim_end_matches('/');
    if let Some(base) = trimmed.strip_suffix("/probe-ingest") {
        Ok((base.to_string(), trimmed.to_string()))
    } else {
        Ok((trimmed.to_string(), format!("{trimmed}/probe-ingest")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// REGRESSION (#14472, finding 13): a setting Node's probe read and this one ignores
    /// said nothing; it is warned about at start, and only when it is set.
    #[test]
    fn settings_this_probe_ignores_are_warned_about_when_set(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let base = [
            ("ONEUPTIME_URL", "https://oneuptime.example.com/"),
            ("PROBE_ID", "11111111-2222-3333-4444-555555555555"),
            ("PROBE_KEY", "a-long-random-production-probe-key-12345"),
        ];
        let warned = |set: Option<(&'static str, &'static str)>| {
            let env = EnvSource::from_pairs(base.into_iter().chain(set));
            let is_odbc = |warning: &ConfigWarning| warning.key == "SQL_SERVER_ODBC_DRIVER";
            Ok::<_, ConfigError>(
                ProbeConfig::from_env(&env, None)?
                    .warnings
                    .iter()
                    .any(is_odbc),
            )
        };
        assert!(!warned(None)?);
        assert!(warned(Some((
            "SQL_SERVER_ODBC_DRIVER",
            "ODBC Driver 18 for SQL Server"
        )))?);
        Ok(())
    }

    /// #14538: the flows' addresses are looked up in DNS as the TS probe's settings say.
    #[test]
    fn the_flows_addresses_are_looked_up_as_the_probe_is_set(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let with = |set: &[(&'static str, &'static str)]| {
            let env = EnvSource::from_pairs(
                [
                    ("ONEUPTIME_URL", "https://oneuptime.example.com/"),
                    ("PROBE_ID", "11111111-2222-3333-4444-555555555555"),
                    ("PROBE_KEY", "a-long-random-production-probe-key-12345"),
                ]
                .into_iter()
                .chain(set.iter().copied()),
            );
            ProbeConfig::from_env(&env, None)
        };
        let unset = FlowNameSettings {
            is_enabled: true,
            looks_up_private_addresses: true,
            lookups_per_minute: 300,
            servers: Vec::new(),
        };
        assert_eq!(with(&[])?.flow_names, unset);

        let set = with(&[
            ("PROBE_FLOW_NAME_LOOKUP_ENABLED", "false"),
            ("PROBE_FLOW_NAME_LOOKUPS_PER_MINUTE", "60"),
            (
                "PROBE_FLOW_NAME_DNS_SERVERS",
                "10.0.0.53, dns.corp.example, [fd00::53]:5353",
            ),
        ])?;
        assert_eq!(
            set.flow_names,
            FlowNameSettings {
                is_enabled: false,
                looks_up_private_addresses: true,
                lookups_per_minute: 60,
                servers: vec!["10.0.0.53:53".parse()?, "[fd00::53]:5353".parse()?],
            }
        );
        let warnings: Vec<&str> = set
            .warnings
            .iter()
            .filter(|warning| warning.key.starts_with("PROBE_FLOW_NAME"))
            .map(|warning| warning.message.as_str())
            .collect();
        assert_eq!(
            warnings,
            ["PROBE_FLOW_NAME_DNS_SERVERS: not a DNS server address, left out: dns.corp.example. Write each as an IP address, with a port if it is not 53 (10.0.0.53:5353, [fd00::53]:53)."]
        );

        // A global probe asks about private addresses on a self-hosted instance, whose own
        // network it runs in, and never on a hosted one, which every sign-up shares.
        let global = ("REGISTER_PROBE_KEY", "a-long-random-register-probe-key-123");
        assert!(with(&[global])?.flow_names.looks_up_private_addresses);
        let hosted = [global, ("BILLING_ENABLED", "true")];
        assert!(!with(&hosted)?.flow_names.looks_up_private_addresses);
        Ok(())
    }

    /// #14534: the CRLs are held to `PROBE_CRL_CACHE_MAX_MB`, 64 unless it is set, and at
    /// least 1, as the TS probe held them.
    #[test]
    fn the_crls_are_held_to_probe_crl_cache_max_mb() -> Result<(), Box<dyn std::error::Error>> {
        let base = [
            ("ONEUPTIME_URL", "https://oneuptime.example.com/"),
            ("PROBE_ID", "11111111-2222-3333-4444-555555555555"),
            ("PROBE_KEY", "a-long-random-production-probe-key-12345"),
        ];
        let read = |value: Option<&'static str>| {
            let env = EnvSource::from_pairs(
                base.into_iter()
                    .chain(value.map(|value| ("PROBE_CRL_CACHE_MAX_MB", value))),
            );
            ProbeConfig::from_env(&env, None)
        };
        let unset = read(None)?;
        assert_eq!(unset.crl_cache_max_mb, 64);
        assert!(!unset
            .warnings
            .iter()
            .any(|w| w.key == "PROBE_CRL_CACHE_MAX_MB"));
        assert_eq!(read(Some("256"))?.crl_cache_max_mb, 256);
        let too_small = read(Some("0"))?;
        assert_eq!(too_small.crl_cache_max_mb, 64);
        assert!(too_small
            .warnings
            .iter()
            .any(|w| w.key == "PROBE_CRL_CACHE_MAX_MB"));
        Ok(())
    }

    #[test]
    fn defaults_match_probe_config_ts() -> Result<(), Box<dyn std::error::Error>> {
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "https://oneuptime.example.com/"),
            ("PROBE_ID", "11111111-2222-3333-4444-555555555555"),
            ("PROBE_KEY", "a-long-random-production-probe-key-12345"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        cfg.validate_secrets()?;

        assert_eq!(cfg.oneuptime_base_url, "https://oneuptime.example.com");
        assert_eq!(
            cfg.probe_ingest_url,
            "https://oneuptime.example.com/probe-ingest"
        );
        assert_eq!(cfg.port, 3874);
        assert_eq!(cfg.monitoring_workers, 10);
        assert_eq!(cfg.monitor_fetch_limit, 50);
        assert_eq!(cfg.ingest_batch_size, 50);
        assert_eq!(cfg.ingest_flush_interval_ms, 300);
        assert_eq!(cfg.ingest_max_queue_size, 2000);
        assert_eq!(cfg.network_device_poll_concurrency, 25);
        assert_eq!(cfg.synthetic_max_concurrency, 4);
        assert_eq!(cfg.synthetic_max_queue_size, None);
        assert_eq!(cfg.synthetic_script_timeout_ms, 60_000);
        assert_eq!(
            cfg.synthetic_max_screenshot_bytes_per_check,
            8 * 1024 * 1024
        );
        assert!(!cfg.allow_private_network_monitors);
        assert_eq!(cfg.ingress_port, None);
        assert_eq!(cfg.snmp_trap_receiver_port, 162);
        assert_eq!(cfg.syslog_receiver_port, 5140);
        assert_eq!(cfg.netflow_listening_ports(), vec![2055, 4739, 6343]);
        assert_eq!(cfg.max_concurrent_monitor_checks(), 500);
        assert!(cfg.inverted_monitor_batching_warning().is_none());
        assert_eq!(cfg.monitor_check_timeout_ms, 900_000);
        assert_eq!(cfg.monitor_retry_limit, 3);
        assert!(!cfg.billing_enabled);
        assert!(cfg.hold_results_when_offline);
        assert!(cfg.internet_access_check_enabled);
        Ok(())
    }

    #[test]
    fn the_probe_key_is_read_from_probe_key_file_when_it_names_one(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("probe-key");
        std::fs::write(&file, "  a-long-random-key-from-a-file-123  \n")?;
        let file = file.display().to_string();
        let empty = dir.path().join("empty");
        std::fs::write(&empty, " \n")?;
        let empty = empty.display().to_string();
        let missing = dir.path().join("missing").display().to_string();
        let with = |extra: &[(&str, &str)]| {
            let mut pairs = vec![("ONEUPTIME_URL", "https://oneuptime.example.com/")];
            pairs.extend_from_slice(extra);
            ProbeConfig::from_env(&EnvSource::from_pairs(pairs), None)
        };
        // The file wins over PROBE_KEY, trimmed, as SecretFiles reads a NAME_FILE.
        let cfg = with(&[("PROBE_KEY", "the-variable"), ("PROBE_KEY_FILE", &file)])?;
        assert_eq!(cfg.probe_key, "a-long-random-key-from-a-file-123");
        // A file that cannot be read, or holds nothing, stops the probe.
        assert!(matches!(
            with(&[("PROBE_KEY", "the-variable"), ("PROBE_KEY_FILE", &missing)]),
            Err(ConfigError::FileRead { path, .. }) if path == missing
        ));
        assert!(matches!(
            with(&[("PROBE_KEY_FILE", &empty)]),
            Err(ConfigError::InvalidValue { key, reason })
                if key == "PROBE_KEY_FILE" && reason == format!("secret file '{empty}' is empty")
        ));
        // Without it, PROBE_KEY.
        let cfg = with(&[("PROBE_KEY", "the-variable")])?;
        assert_eq!(cfg.probe_key, "the-variable");
        assert_eq!(cfg.browser_runner_key, None);
        assert_eq!(cfg.browser_runner_key_file, None);
        // The browser runner's key, and the file it is in.
        let cfg = with(&[
            ("PROBE_KEY", "the-variable"),
            ("PROBE_BROWSER_RUNNER_KEY", " runner-key "),
            (
                "PROBE_BROWSER_RUNNER_KEY_FILE",
                "/run/oneuptime-browser-runner/key",
            ),
        ])?;
        assert_eq!(cfg.browser_runner_key.as_deref(), Some("runner-key"));
        assert_eq!(
            cfg.browser_runner_key_file.as_deref(),
            Some("/run/oneuptime-browser-runner/key")
        );
        Ok(())
    }

    #[test]
    fn the_probe_reads_its_proxy_as_the_node_probe_did() -> Result<(), Box<dyn std::error::Error>> {
        let with = |extra: &[(&'static str, &'static str)]| {
            let mut pairs = vec![
                ("ONEUPTIME_URL", "https://oneuptime.example.com/"),
                ("PROBE_KEY", "a-long-random-production-probe-key-12345"),
            ];
            pairs.extend_from_slice(extra);
            ProbeConfig::from_env(&EnvSource::from_pairs(pairs), None)
        };
        let cfg = with(&[
            ("HTTPS_PROXY_URL", "http://proxy.internal:3128"),
            ("NO_PROXY", "oneuptime.example.com,a*b"),
        ])?;
        assert!(cfg.proxy.is_configured());
        let oneuptime = Url::parse("https://oneuptime.example.com/api/probe")?;
        assert_eq!(
            cfg.proxy.bypass_entry(&oneuptime),
            Some("oneuptime.example.com")
        );
        assert!(cfg
            .warnings
            .iter()
            .any(|warning| warning.key == "NO_PROXY" && warning.message.contains("\"a*b\"")));
        // Without one, none.
        assert!(!with(&[])?.proxy.is_configured());
        // A proxy setting of another scheme names a proxy, as on the Node probe; one that is
        // no URL at all stops the probe, as it stopped the Node probe.
        assert!(with(&[("HTTP_PROXY_URL", "proxy.internal:3128")])?
            .proxy
            .is_configured());
        assert!(matches!(
            with(&[("HTTP_PROXY_URL", "10.0.0.1:3128")]),
            Err(ConfigError::InvalidValue { key, .. }) if key == "HTTP_PROXY_URL"
        ));
        Ok(())
    }

    #[test]
    fn the_check_deadline_outlasts_the_longest_synthetic_check(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let base = [
            ("ONEUPTIME_URL", "https://oneuptime.example.com/"),
            ("PROBE_ID", "11111111-2222-3333-4444-555555555555"),
            ("PROBE_KEY", "a-long-random-production-probe-key-12345"),
        ];
        let with = |extra: &[(&'static str, &'static str)]| {
            let mut pairs = base.to_vec();
            pairs.extend_from_slice(extra);
            ProbeConfig::from_env(&EnvSource::from_pairs(pairs), None)
        };
        // The script's 300 s, the worker's 120 s to start and the API's 600 s to answer.
        let long = with(&[
            ("PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS", "300000"),
            ("PROBE_API_REQUEST_TIMEOUT_IN_MS", "600000"),
            ("BILLING_ENABLED", "true"),
        ])?;
        assert_eq!(long.monitor_check_timeout_ms, 1_020_000);
        assert!(long.billing_enabled);
        let reporting = with(&[("PROBE_HOLD_RESULTS_WHEN_OFFLINE", "false")])?;
        assert!(!reporting.hold_results_when_offline);
        assert!(reporting.internet_access_check_enabled);
        // An API timeout past what a timer holds leaves the deadline at the most it can be.
        let huge = with(&[("PROBE_API_REQUEST_TIMEOUT_IN_MS", "9000000000")])?;
        assert_eq!(huge.monitor_check_timeout_ms, MAX_TIMER_DELAY_MS);
        let set = with(&[("PROBE_MONITOR_CHECK_TIMEOUT_IN_MS", "1000")])?;
        assert_eq!(set.monitor_check_timeout_ms, 1_000);
        let too_long = with(&[("PROBE_MONITOR_CHECK_TIMEOUT_IN_MS", "2147483648")])?;
        assert_eq!(too_long.monitor_check_timeout_ms, 900_000);
        // A script may run longer than five minutes, up to what a timer holds less the
        // worker's time to start, as on the TS probe.
        let hour = with(&[("PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS", "3600000")])?;
        assert_eq!(hour.synthetic_script_timeout_ms, 3_600_000);
        assert_eq!(hour.monitor_check_timeout_ms, 3_765_000);
        let longest = with(&[("PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS", "2147363647")])?;
        assert_eq!(longest.synthetic_script_timeout_ms, 2_147_363_647);
        assert_eq!(longest.monitor_check_timeout_ms, MAX_TIMER_DELAY_MS);
        let past = with(&[("PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS", "2147363648")])?;
        assert_eq!(past.synthetic_script_timeout_ms, 60_000);
        Ok(())
    }

    #[test]
    fn the_internet_check_is_on_unless_it_is_turned_off() -> Result<(), Box<dyn std::error::Error>>
    {
        const SETTING: &str = "PROBE_INTERNET_ACCESS_CHECK_ENABLED";
        let with = |value: &'static str| {
            ProbeConfig::from_env(
                &EnvSource::from_pairs([
                    ("ONEUPTIME_URL", "https://oneuptime.example.com/"),
                    ("PROBE_KEY", "a-long-random-production-probe-key-12345"),
                    (SETTING, value),
                ]),
                None,
            )
        };
        for (value, is_enabled) in [
            ("false", false),
            (" False ", false),
            ("true", true),
            // Docker Compose hands on an empty line for a setting config.env leaves empty.
            ("", true),
        ] {
            let cfg = with(value)?;
            assert_eq!(cfg.internet_access_check_enabled, is_enabled, "{value:?}");
            assert_eq!(
                cfg.startup_settings_json()["internetAccessCheckEnabled"],
                json!(is_enabled)
            );
            assert!(!cfg.warnings.iter().any(|warning| warning.key == SETTING));
        }
        // A value nobody can read leaves it on, and the probe's log says so.
        let cfg = with("off")?;
        assert!(cfg.internet_access_check_enabled);
        assert!(cfg.warnings.iter().any(|warning| warning.key == SETTING));
        Ok(())
    }

    #[test]
    fn each_synthetic_check_keeps_the_screenshot_bytes_the_ts_probe_kept(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let with = |value: &'static str| {
            ProbeConfig::from_env(
                &EnvSource::from_pairs([
                    ("ONEUPTIME_URL", "https://oneuptime.example.com/"),
                    ("PROBE_KEY", "a-long-random-production-probe-key-12345"),
                    (
                        "PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK",
                        value,
                    ),
                ]),
                None,
            )
            .map(|cfg| cfg.synthetic_max_screenshot_bytes_per_check)
        };
        assert_eq!(with("0")?, 0);
        assert_eq!(with("25165824")?, 25_165_824);
        // Past 24 MiB, or not a number of bytes: the default, as NumberUtil reads it.
        assert_eq!(with("25165825")?, 8_388_608);
        assert_eq!(with("-1")?, 8_388_608);
        Ok(())
    }

    #[test]
    fn probe_ingest_url_suffix_and_overrides() -> Result<(), Box<dyn std::error::Error>> {
        let env = EnvSource::from_pairs([
            ("PROBE_INGEST_URL", "http://127.0.0.1:3002/probe-ingest/"),
            ("PROBE_KEY", "real-key-987654321"),
            ("REGISTER_PROBE_KEY", "real-reg-key-987654321"),
            ("PROBE_INGRESS_PORT", "3875"),
            ("PROBE_MONITORING_WORKERS", "20"),
            ("PROBE_MONITOR_FETCH_LIMIT", "5"),
            ("PROBE_ALLOW_PRIVATE_NETWORK_MONITORS", "true"),
            ("BILLING_ENABLED", "true"),
            ("PROBE_NETFLOW_RECEIVER_PORT", "2055"),
            ("PROBE_IPFIX_RECEIVER_PORT", "2055"),
            ("PROBE_SFLOW_RECEIVER_PORT", "0"),
            ("PROBE_BROWSER_RUNNER_URL", "unix:///tmp/runner.sock"),
        ]);
        let cfg = ProbeConfig::from_env(&env, Some(4000))?;
        cfg.validate_secrets()?;

        assert_eq!(cfg.oneuptime_base_url, "http://127.0.0.1:3002");
        assert_eq!(cfg.probe_ingest_url, "http://127.0.0.1:3002/probe-ingest");
        assert_eq!(cfg.port, 4000);
        assert_eq!(cfg.ingress_port, Some(3875));
        assert!(!cfg.allow_private_network_monitors);
        assert_eq!(
            cfg.private_network,
            PrivateNetworkPolicy::new(Some("true"), true, true)
        );
        assert!(cfg.inverted_monitor_batching_warning().is_some());
        assert_eq!(cfg.netflow_listening_ports(), vec![2055]);
        assert_eq!(
            cfg.browser_runner_url.as_deref(),
            Some("unix:///tmp/runner.sock")
        );

        // Zero ingress port disables listener
        let env_zero_ingress = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:3002"),
            ("PROBE_KEY", "real-key-987654321"),
            ("PROBE_ID", "id-1"),
            ("PROBE_INGRESS_PORT", "0"),
            ("PROBE_ALLOW_PRIVATE_NETWORK_MONITORS", "true"),
        ]);
        let cfg2 = ProbeConfig::from_env(&env_zero_ingress, None)?;
        assert_eq!(cfg2.ingress_port, None);
        assert!(cfg2.allow_private_network_monitors);

        // Nothing but `true` opens the private network.
        for value in ["TRUE", "1", "yes", " true ", ""] {
            let env = EnvSource::from_pairs([
                ("ONEUPTIME_URL", "http://127.0.0.1:3002"),
                ("PROBE_KEY", "real-key-987654321"),
                ("PROBE_ID", "id-1"),
                ("PROBE_ALLOW_PRIVATE_NETWORK_MONITORS", value),
            ]);
            let cfg = ProbeConfig::from_env(&env, None)?;
            assert!(!cfg.allow_private_network_monitors, "{value:?}");
        }
        Ok(())
    }

    #[test]
    fn rejects_missing_or_shipped_secrets_and_bad_urls() {
        assert!(is_shipped_secret_value(None));
        assert!(is_shipped_secret_value(Some("")));
        assert!(is_shipped_secret_value(Some("secret")));
        assert!(is_shipped_secret_value(Some(
            "please-change-this-to-random-value-abc"
        )));
        assert!(!is_shipped_secret_value(Some("9f3a1c2e4b8d7a6f5e012345")));

        // Missing URL
        assert!(ProbeConfig::from_env(&EnvSource::new(), None).is_err());

        // Bad scheme URL
        let bad_url = EnvSource::from_pairs([("ONEUPTIME_URL", "ftp://bad"), ("PROBE_KEY", "ok")]);
        assert!(ProbeConfig::from_env(&bad_url, None).is_err());

        // Unparseable URL
        let bad_url2 = EnvSource::from_pairs([("ONEUPTIME_URL", "not a url"), ("PROBE_KEY", "ok")]);
        assert!(ProbeConfig::from_env(&bad_url2, None).is_err());

        // Missing PROBE_KEY
        let no_key = EnvSource::from_pairs([("ONEUPTIME_URL", "http://localhost:3002")]);
        assert!(ProbeConfig::from_env(&no_key, None).is_err());

        // Port override 0 rejected
        let valid_env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://localhost:3002"),
            ("PROBE_KEY", "ok-key-123456"),
            ("PROBE_ID", "probe-1"),
        ]);
        assert!(ProbeConfig::from_env(&valid_env, Some(0)).is_err());

        // Shipped PROBE_KEY rejected
        let shipped_probe_key = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://localhost:3002"),
            ("PROBE_KEY", "secret"),
            ("PROBE_ID", "probe-1"),
        ]);
        let cfg = ProbeConfig::from_env(&shipped_probe_key, None);
        assert!(cfg.is_ok_and(|c| c.validate_secrets().is_err()));

        // Shipped REGISTER_PROBE_KEY rejected
        let shipped_reg_key = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://localhost:3002"),
            ("PROBE_KEY", "ok-random-key-123456"),
            ("REGISTER_PROBE_KEY", "please-change-this-to-random-value"),
        ]);
        let cfg = ProbeConfig::from_env(&shipped_reg_key, None);
        assert!(cfg.is_ok_and(|c| c.validate_secrets().is_err()));

        // Missing PROBE_ID when REGISTER_PROBE_KEY unset
        let no_id = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://localhost:3002"),
            ("PROBE_KEY", "ok-random-key-123456"),
        ]);
        let cfg = ProbeConfig::from_env(&no_id, None);
        assert!(cfg.is_ok_and(|c| c.validate_secrets().is_err()));
    }

    #[test]
    fn parses_deployment_metadata_host_ips_slow_threshold_and_recent_logs(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "https://oneuptime.example.com"),
            ("PROBE_ID", "probe-meta-1"),
            ("PROBE_KEY", "a-strong-random-key-for-metadata"),
            ("PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS", "2500"),
            ("PROBE_SEND_RECENT_LOGS", "false"),
            ("PROBE_HOST_IP_ADDRESSES", "10.0.1.5/24, 127.0.0.1, fd00::9"),
            ("PROBE_CONFIG_ENV_PREFIX", "GLOBAL_PROBE_2"),
            ("PROBE_DEPLOYED_BY", "helm"),
            ("PROBE_HELM_VALUES_PATH", "probes.us_east-1"),
            ("PROBE_AUTOSCALER", "keda"),
            ("PROBE_AUTOSCALER_MAX_REPLICAS", "12"),
            ("PROBE_PACKET_CAPTURE_ENABLED", "true"),
            ("PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS", "600"),
            ("PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB", "50"),
            ("PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE", "40"),
            ("PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS", "200"),
            ("PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE", "2500"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        assert_eq!(cfg.api_slow_request_threshold_ms, 2500);
        assert!(!cfg.send_recent_logs);
        assert_eq!(cfg.host_ip_addresses, vec!["10.0.1.5", "fd00::9"]);
        assert!(cfg
            .warnings
            .iter()
            .any(|w| w.key == "PROBE_HOST_IP_ADDRESSES"));
        assert_eq!(cfg.config_env_prefix.as_deref(), Some("GLOBAL_PROBE_2"));
        assert_eq!(
            cfg.helm_deployment,
            Some(ProbeHelmDeployment {
                values_path: "probes.us_east-1".to_string(),
                autoscaler: ProbeAutoscaler::Keda,
                max_replicas: Some(12),
            })
        );
        assert!(cfg.packet_capture.is_enabled);
        assert_eq!(cfg.packet_capture.limits.max_duration_in_seconds, 600);
        // Above the hard maximum every probe holds to: that maximum, and a line in the log.
        assert_eq!(cfg.packet_capture.limits.max_file_size_in_mb, 25);
        assert_eq!(
            cfg.packet_capture.warnings,
            vec!["PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB=50 is above the maximum every probe holds to, so 25 is used."]
        );
        assert_eq!(cfg.network_device_ingest_batch_size, 40);
        assert_eq!(cfg.network_device_ingest_flush_interval_ms, 200);
        assert_eq!(cfg.network_device_ingest_max_queue_size, 2500);

        // Invalid prefix or non-helm deployment are ignored cleanly.
        let invalid_meta = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "https://oneuptime.example.com"),
            ("PROBE_ID", "probe-meta-2"),
            ("PROBE_KEY", "a-strong-random-key-for-metadata"),
            ("PROBE_CONFIG_ENV_PREFIX", "GLOBAL_PROBE_0"),
            ("PROBE_DEPLOYED_BY", "helm"),
            ("PROBE_HELM_VALUES_PATH", "bad.path"),
            ("PROBE_AUTOSCALER", "hpa"),
        ]);
        let cfg2 = ProbeConfig::from_env(&invalid_meta, None)?;
        assert_eq!(cfg2.config_env_prefix, None);
        assert_eq!(cfg2.helm_deployment, None);
        Ok(())
    }

    #[test]
    fn parses_snmp_chunk_size_and_self_telemetry_settings() -> Result<(), Box<dyn std::error::Error>>
    {
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "https://oneuptime.example.com"),
            ("PROBE_ID", "probe-tel-1"),
            ("PROBE_KEY", "a-strong-random-key-for-telemetry"),
            ("PROBE_SNMP_GET_CHUNK_SIZE", "8"),
            ("DISABLE_TELEMETRY", "true"),
            (
                "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
                "https://otel.example.com/",
            ),
            (
                "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
                "x-oneuptime-token=secret-tok,x-env=prod",
            ),
            ("OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE", "delta"),
            ("OPENTELEMETRY_TRACES_SAMPLE_RATIO", "0.25"),
            ("OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO", "0.5"),
            ("OTEL_TRACES_SAMPLER", "parentbased_traceidratio"),
            ("OTEL_TRACES_SAMPLER_ARG", "0.75"),
            ("OPENTELEMETRY_PROMETHEUS_PORT", "9464"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        assert_eq!(cfg.snmp_get_chunk_size, 8);
        assert!(cfg.disable_telemetry);
        assert_eq!(
            cfg.otlp_endpoint.as_deref(),
            Some("https://otel.example.com")
        );
        assert_eq!(
            cfg.otlp_headers
                .get("x-oneuptime-token")
                .map(String::as_str),
            Some("secret-tok")
        );
        assert_eq!(
            cfg.otlp_headers.get("x-env").map(String::as_str),
            Some("prod")
        );
        assert_eq!(cfg.otlp_metrics_temporality.as_deref(), Some("delta"));
        assert_eq!(cfg.otlp_traces_sample_ratio, Some(0.25));
        assert_eq!(cfg.otlp_ingest_traces_sample_ratio, Some(0.5));
        assert_eq!(
            cfg.otlp_traces_sampler.map(TracesSampler::ratio),
            Some(0.75)
        );
        assert_eq!(cfg.prometheus_port, Some(9464));
        // OTLP header secrets must not leak into startup_settings_json.
        let startup = cfg.startup_settings_json();
        assert!(startup["dnsServers"].is_array(), "{startup}");
        assert_eq!(startup["ownCaCertificates"], 0);
        assert_eq!(startup["proxy"]["https"], Value::Null);
        let startup = startup.to_string();
        assert!(!startup.contains("secret-tok"));
        assert!(startup.contains("\"snmpGetChunkSize\":8"));
        assert!(cfg
            .warnings
            .iter()
            .any(|w| w.message == NOT_SERVED_WITH_TELEMETRY_OFF));
        Ok(())
    }

    #[test]
    fn otlp_headers_intervals_and_prometheus_follow_node_rules(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let base = [
            ("ONEUPTIME_URL", "https://oneuptime.example.com"),
            ("PROBE_ID", "probe-tel-rules"),
            ("PROBE_KEY", "a-strong-random-key-for-telemetry-rules"),
        ];

        // ';' separated with '=' in values + unreadable secret never logged.
        let env_semi = EnvSource::from_pairs(base.into_iter().chain([
            (
                "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
                "https://oneuptime.example.com/otlp/",
            ),
            (
                "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
                "x-oneuptime-token=abc==;super-secret-value-without-equals",
            ),
            ("OTEL_EXPORTER_OTLP_HEADERS", "x-common=1"),
            ("OTEL_EXPORTER_OTLP_METRICS_HEADERS", "x-metrics=2"),
            ("OTEL_METRIC_EXPORT_INTERVAL", "15000"),
            ("OTEL_METRIC_EXPORT_TIMEOUT", "45000"),
            ("OPENTELEMETRY_PROMETHEUS_PORT", "not-a-port"),
        ]));
        let cfg = ProbeConfig::from_env(&env_semi, None)?;
        assert_eq!(
            cfg.otlp_headers
                .get("x-oneuptime-token")
                .map(String::as_str),
            Some("abc==")
        );
        assert_eq!(
            cfg.otlp_metrics_headers
                .get("x-metrics")
                .map(String::as_str),
            Some("2")
        );
        assert_eq!(
            cfg.otlp_traces_headers.get("x-common").map(String::as_str),
            Some("1")
        );
        assert_eq!(cfg.otlp_metric_export_interval_ms, 15_000);
        // Timeout is capped at interval.
        assert_eq!(cfg.otlp_metric_export_timeout_ms, 15_000);
        // Invalid prometheus port refuses to serve (None, never silently 9464).
        assert_eq!(cfg.prometheus_port, None);
        assert!(cfg.warnings.iter().any(|w| {
            w.key == OTLP_HEADERS_SETTING
                && w.message.contains("cannot read header 2 of 2")
                && !w.message.contains("super-secret-value-without-equals")
        }));
        assert!(cfg
            .warnings
            .iter()
            .any(|w| w.key == PROMETHEUS_PORT_SETTING && w.message.contains("1 to 65535")));

        // Endpoint without any header warns.
        let env_missing = EnvSource::from_pairs(base.into_iter().chain([(
            "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
            "http://collector:4318",
        )]));
        let cfg_missing = ProbeConfig::from_env(&env_missing, None)?;
        assert!(cfg_missing.warnings.iter().any(|w| {
            w.key == OTLP_HEADERS_SETTING
                && w.message == ou_runtime::own_telemetry::NOTHING_EXPORTED_WITHOUT_A_HEADER
        }));
        Ok(())
    }

    #[test]
    fn parses_discovery_scan_settings_with_node_defaults_and_bounds(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let default_env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "https://oneuptime.example.com"),
            ("PROBE_ID", "probe-disc-1"),
            ("PROBE_KEY", "a-strong-random-key-for-discovery"),
        ]);
        let defaults = ProbeConfig::from_env(&default_env, None)?;
        assert_eq!(defaults.discovery_scan_timeout_ms, 90 * 60 * 1_000);
        assert_eq!(defaults.discovery_max_concurrent_scans, 4);
        assert_eq!(defaults.discovery_progress_interval_ms, 30_000);
        assert_eq!(defaults.discovery_scan_concurrency, 0);
        assert_eq!(defaults.discovery_reverse_dns_budget_ms, 0);
        assert_eq!(defaults.discovery_netbios_max_hosts, 0);
        assert!(!defaults.is_global_probe());

        let custom_env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "https://oneuptime.example.com"),
            ("PROBE_ID", "probe-disc-2"),
            ("PROBE_KEY", "a-strong-random-key-for-discovery"),
            ("REGISTER_PROBE_KEY", "a-strong-global-registration-key"),
            ("PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS", "600000"),
            ("PROBE_DISCOVERY_MAX_CONCURRENT_SCANS", "8"),
            ("PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS", "10000"),
            ("PROBE_DISCOVERY_SCAN_CONCURRENCY", "64"),
            ("PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS", "120000"),
            ("PROBE_DISCOVERY_NETBIOS_MAX_HOSTS", "3500"),
        ]);
        let custom = ProbeConfig::from_env(&custom_env, None)?;
        assert_eq!(custom.discovery_scan_timeout_ms, 600_000);
        assert_eq!(custom.discovery_max_concurrent_scans, 8);
        assert_eq!(custom.discovery_progress_interval_ms, 10_000);
        assert_eq!(custom.discovery_scan_concurrency, 64);
        assert_eq!(custom.discovery_reverse_dns_budget_ms, 120_000);
        assert_eq!(custom.discovery_netbios_max_hosts, 3_500);
        assert!(custom.is_global_probe());

        // Out-of-bounds overrides fall back to automatic (0) / defaults just like Node's Config.ts.
        let oob_env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "https://oneuptime.example.com"),
            ("PROBE_ID", "probe-disc-3"),
            ("PROBE_KEY", "a-strong-random-key-for-discovery"),
            ("PROBE_DISCOVERY_MAX_CONCURRENT_SCANS", "99"),
            ("PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS", "100"),
            ("PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS", "9999999"),
            ("PROBE_DISCOVERY_NETBIOS_MAX_HOSTS", "5000"),
        ]);
        let oob = ProbeConfig::from_env(&oob_env, None)?;
        assert_eq!(oob.discovery_max_concurrent_scans, 4);
        assert_eq!(oob.discovery_progress_interval_ms, 30_000);
        assert_eq!(oob.discovery_reverse_dns_budget_ms, 0);
        assert_eq!(oob.discovery_netbios_max_hosts, 0);
        Ok(())
    }

    #[test]
    fn debug_output_redacts_probe_and_connector_credentials(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "https://oneuptime.example.com"),
            ("PROBE_ID", "probe-redact-1"),
            ("PROBE_KEY", "probe-secret-key-999"),
            ("REGISTER_PROBE_KEY", "register-secret-key-888"),
            ("PROBE_BROWSER_RUNNER_KEY", "runner-secret-key-777"),
            (
                "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
                "x-oneuptime-token=otlp-secret-hdr-666",
            ),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let cfg_dbg = format!("{cfg:?}");
        assert!(cfg_dbg.contains("[REDACTED]"));
        for secret in [
            "probe-secret-key-999",
            "register-secret-key-888",
            "runner-secret-key-777",
            "otlp-secret-hdr-666",
        ] {
            assert!(!cfg_dbg.contains(secret), "leaked {secret} in {cfg_dbg}");
        }

        let client = crate::client::ProbeApiClient::new(&cfg)?;
        let client_dbg = format!("{client:?}");
        assert!(client_dbg.contains("[REDACTED]"));
        assert!(!client_dbg.contains("probe-secret-key-999"));
        assert!(!client_dbg.contains("register-secret-key-888"));

        let auth_body = crate::wire::ProbeAuthBody {
            probe_key: "wire-secret-key-555".to_string(),
            probe_id: "probe-redact-1".to_string(),
            probe_capabilities: Vec::new(),
            probe_version: "18.8.0".to_string(),
        };
        let auth_dbg = format!("{auth_body:?}");
        assert!(auth_dbg.contains("[REDACTED]"));
        assert!(!auth_dbg.contains("wire-secret-key-555"));

        let search_conn = ou_data_source_reader::search_cluster::SearchConnection {
            base_url: "https://search.internal:9200".to_string(),
            authorization: Some("Basic c2VjcmV0OnBhc3M=".to_string()),
            tls: ou_data_source_reader::search_cluster::ClusterTls::Default,
        };
        let search_dbg = format!("{search_conn:?}");
        assert!(search_dbg.contains("[REDACTED]"));
        assert!(!search_dbg.contains("c2VjcmV0OnBhc3M="));

        let ch_conn = crate::data_observability::ClickHouseConnection {
            secure: true,
            host: "ch.internal".to_string(),
            port: 8443,
            user: "reader".to_string(),
            password: "clickhouse-secret-pw-444".to_string(),
            database: Some("default".to_string()),
        };
        let ch_dbg = format!("{ch_conn:?}");
        assert!(
            ch_dbg.contains(".."),
            "expected non-exhaustive redacted Debug output: {ch_dbg}"
        );
        assert!(
            !ch_dbg.contains("password"),
            "password field must not appear in {ch_dbg}"
        );
        assert!(!ch_dbg.contains("clickhouse-secret-pw-444"));
        Ok(())
    }
}
