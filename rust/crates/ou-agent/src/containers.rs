//! Native Docker, Podman, and Docker Swarm collectors (`containers.rs`).
//!
//! Replaces `agents/DockerAgent`, `agents/PodmanAgent`, and `agents/DockerSwarmAgent`:
//! - Native Unix-socket HTTP/1.1 client (`tokio::net::UnixStream`, zero `unsafe`)
//! - True interval `container.cpu.utilization`%, `container.memory.percent`,
//!   `container.restarts.increase`, and 9 database classifier `container.label.*` promotions
//! - Docker json-file & Podman CRI (`k8s-file`) log parsers sharing all 19 severity regexes
//! - Docker Swarm inventory snapshot & state gauge generator (`docker.swarm.node.ready`,
//!   `docker.swarm.service.replicas.{desired,running}`)

use crate::framework::{AgentError, AgentResult, Collector, CollectorContext};
use crate::severity::{
    derive_severity, LogStreamKind, MultilineRecombiner, SEVERITY_INFERRED_ATTR,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
#[cfg(unix)]
use tokio::io::{AsyncReadExt, AsyncWriteExt};
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::sync::watch;
use tracing::warn;
use uuid::Uuid;

/// Default Docker daemon Unix socket path.
pub const DEFAULT_DOCKER_SOCKET: &str = "/var/run/docker.sock";

/// Default Podman Unix socket path.
pub const DEFAULT_PODMAN_SOCKET: &str = "/run/podman/podman.sock";

/// Maximum HTTP/1.1 response size read from a Docker/Podman Unix socket (`16 MiB`).
pub const MAX_DOCKER_HTTP_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// Exact 9 container classifier labels promoted to `container.label.<key>` resource attributes.
pub const CONTAINER_CLASSIFIER_LABEL_KEYS: &[&str] = &[
    "com.docker.compose.oneoff",
    "com.docker.compose.project",
    "com.docker.compose.service",
    "com.docker.swarm.service.name",
    "io.kubernetes.pod.name",
    "io.podman.compose.project",
    "io.podman.compose.service",
    "org.testcontainers",
    "org.testcontainers.sessionId",
];

/// Container runtime flavour (`docker` or `podman`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerRuntime {
    /// Docker Engine.
    Docker,
    /// Podman Docker-compatible socket.
    Podman,
}

impl ContainerRuntime {
    /// Canonical `container.runtime` resource attribute value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Podman => "podman",
        }
    }
}

// ============================================================================
// Native Unix-socket HTTP/1.1 client (zero unsafe, Content-Length & chunked)
// ============================================================================

/// Parsed HTTP response returned by [`UnixSocketHttpClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnixHttpResponse {
    /// HTTP status code (e.g., 200, 404).
    pub status: u16,
    /// Lowercased response headers.
    pub headers: BTreeMap<String, String>,
    /// Decoded response body bytes.
    pub body: Vec<u8>,
}

/// Native async HTTP/1.1 client talking over a local Unix domain socket.
#[derive(Debug, Clone)]
pub struct UnixSocketHttpClient {
    socket_path: PathBuf,
    api_version: Option<String>,
    timeout: Duration,
}

impl UnixSocketHttpClient {
    /// Creates a client for `socket_path` with optional pinned `DOCKER_API_VERSION`.
    pub fn new(socket_path: impl Into<PathBuf>, api_version: Option<String>) -> Self {
        let cleaned = api_version
            .map(|v| v.trim().trim_start_matches('v').to_string())
            .filter(|v| !v.is_empty());
        Self {
            socket_path: socket_path.into(),
            api_version: cleaned,
            timeout: Duration::from_secs(15),
        }
    }

    /// Overrides the per-request timeout (default 15 seconds).
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Formats a Docker/Podman API path with optional `/v<api_version>` prefix.
    pub fn format_path(&self, path: &str) -> String {
        let normalized = if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/{path}")
        };
        match &self.api_version {
            Some(ver) => format!("/v{ver}{normalized}"),
            None => normalized,
        }
    }

    /// Issues an HTTP/1.1 request (`GET` or `HEAD`) over the Unix socket.
    #[cfg(unix)]
    pub async fn request(&self, method: &str, path: &str) -> AgentResult<UnixHttpResponse> {
        let target = self.format_path(path);
        let raw_req = format!(
            "{method} {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
        );
        let fut = async {
            let mut stream = UnixStream::connect(&self.socket_path).await?;
            stream.write_all(raw_req.as_bytes()).await?;
            stream.shutdown().await?;
            let mut buf = Vec::new();
            let limit = (MAX_DOCKER_HTTP_RESPONSE_BYTES as u64).saturating_add(1);
            (&mut stream).take(limit).read_to_end(&mut buf).await?;
            if buf.len() > MAX_DOCKER_HTTP_RESPONSE_BYTES {
                return Err(AgentError::Http(format!(
                    "docker socket response exceeded {MAX_DOCKER_HTTP_RESPONSE_BYTES} bytes limit"
                )));
            }
            parse_http1_response(&buf, method == "HEAD")
        };
        tokio::time::timeout(self.timeout, fut)
            .await
            .map_err(|_| AgentError::Http(format!("unix socket request timed out: {target}")))?
    }

    /// The Docker, Podman and Docker Swarm collectors read the daemon's Unix
    /// socket, which this system does not have: every request says so.
    #[cfg(not(unix))]
    pub async fn request(&self, _method: &str, path: &str) -> AgentResult<UnixHttpResponse> {
        Err(AgentError::Other(format!(
            "cannot request {} from '{}': the Docker, Podman and Docker Swarm collectors read the daemon's Unix socket, and this system has none",
            self.format_path(path),
            self.socket_path.display()
        )))
    }

    /// Convenience `GET` returning parsed JSON.
    pub async fn get_json(&self, path: &str) -> AgentResult<Value> {
        let resp = self.request("GET", path).await?;
        if !(200..300).contains(&resp.status) {
            return Err(AgentError::Http(format!(
                "socket GET {path} returned HTTP {}",
                resp.status
            )));
        }
        Ok(serde_json::from_slice(&resp.body)?)
    }

    /// Probes `HEAD /_ping` to discover the daemon's `api-version` header.
    pub async fn negotiate_api_version(&self) -> AgentResult<Option<String>> {
        let resp = self.request("HEAD", "/_ping").await?;
        Ok(resp.headers.get("api-version").cloned())
    }
}

/// Parses a raw HTTP/1.1 wire response (supporting both `Content-Length` and chunked encoding).
pub fn parse_http1_response(raw: &[u8], head_only: bool) -> AgentResult<UnixHttpResponse> {
    let header_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| {
            AgentError::Http("malformed HTTP/1.1 response: missing header terminator".to_string())
        })?;
    let header_str = std::str::from_utf8(&raw[..header_end])
        .map_err(|e| AgentError::Http(format!("invalid UTF-8 headers: {e}")))?;
    let mut lines = header_str.split("\r\n");
    // `split` always yields a first item; an empty one fails the status parse below.
    let status_line = lines.next().unwrap_or_default();
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| AgentError::Http(format!("invalid HTTP status line: {status_line}")))?;
    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let body_raw = &raw[header_end + 4..];
    let body = if head_only {
        Vec::new()
    } else if headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        decode_chunked_body(body_raw)?
    } else {
        body_raw.to_vec()
    };
    Ok(UnixHttpResponse {
        status,
        headers,
        body,
    })
}

fn decode_chunked_body(mut data: &[u8]) -> AgentResult<Vec<u8>> {
    let mut out = Vec::new();
    while let Some(crlf) = data.windows(2).position(|w| w == b"\r\n") {
        let size_str = std::str::from_utf8(&data[..crlf])
            .map_err(|e| AgentError::Http(format!("invalid chunk size: {e}")))?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let size = usize::from_str_radix(size_str, 16)
            .map_err(|e| AgentError::Http(format!("invalid hex chunk size '{size_str}': {e}")))?;
        data = &data[crlf + 2..];
        if size == 0 {
            break;
        }
        if data.len() < size {
            return Err(AgentError::Http("truncated chunked body".to_string()));
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size..];
        if data.starts_with(b"\r\n") {
            data = &data[2..];
        }
    }
    Ok(out)
}

// ============================================================================
// Container Stats -> OTLP Metrics (true interval CPU%, restarts.increase, labels)
// ============================================================================

/// Subset of Docker/Podman `/containers/{id}/stats` + inspect metadata needed for OTLP metrics.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContainerSampleInput {
    /// Full container ID.
    pub id: String,
    /// Container name (leading `/` stripped).
    pub name: String,
    /// Container image name.
    pub image: String,
    /// Container labels.
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    /// Cumulative container CPU usage in nanoseconds (`cpu_stats.cpu_usage.total_usage`).
    pub cpu_usage_total_ns: u64,
    /// CPU throttled periods (`cpu_stats.throttling_data.throttled_periods`).
    pub throttled_periods: u64,
    /// CPU throttled time in ns (`cpu_stats.throttling_data.throttled_time`).
    pub throttled_time_ns: u64,
    /// Memory usage bytes (`memory_stats.usage` minus inactive file cache if available).
    pub memory_usage_bytes: u64,
    /// Memory limit bytes (`memory_stats.limit`).
    pub memory_limit_bytes: u64,
    /// Current PID count (`pids_stats.current`).
    pub pids_count: u64,
    /// Lifetime restart count (`RestartCount`).
    pub restart_count: u64,
    /// Container uptime in seconds.
    pub uptime_seconds: u64,
}

#[derive(Debug, Clone, Copy)]
struct PrevContainerCpu {
    total_ns: u64,
    at: Instant,
}

#[derive(Debug, Clone, Copy)]
struct PrevContainerRestarts {
    count: u64,
    at: Instant,
}

/// Computes delta metrics (`container.cpu.utilization`%, `container.restarts.increase`)
/// and constructs OTLP metrics payloads matching `DockerAgent` and `PodmanAgent`.
#[derive(Debug)]
pub struct ContainerMetricsBuilder {
    runtime: ContainerRuntime,
    host_name: String,
    agent_version: String,
    cpu_staleness: Duration,
    restarts_staleness: Duration,
    prev_cpu: Mutex<HashMap<String, PrevContainerCpu>>,
    prev_restarts: Mutex<HashMap<String, PrevContainerRestarts>>,
}

impl ContainerMetricsBuilder {
    /// Creates a new builder with production staleness windows (10m CPU, 2h restarts).
    pub fn new(
        runtime: ContainerRuntime,
        host_name: impl Into<String>,
        agent_version: impl Into<String>,
    ) -> Self {
        Self {
            runtime,
            host_name: host_name.into(),
            agent_version: agent_version.into(),
            cpu_staleness: Duration::from_secs(600),
            restarts_staleness: Duration::from_secs(7200),
            prev_cpu: Mutex::new(HashMap::new()),
            prev_restarts: Mutex::new(HashMap::new()),
        }
    }

    /// Converts one tick of container stats into an OTLP JSON `resourceMetrics` payload.
    pub fn build_otlp_metrics(
        &self,
        samples: &[ContainerSampleInput],
        now_instant: Instant,
        now_utc: DateTime<Utc>,
    ) -> Value {
        let time_nano = now_utc
            .timestamp_nanos_opt()
            .unwrap_or(0)
            .max(0)
            .to_string();
        let mut cpu_state = self.prev_cpu.lock();
        let mut restart_state = self.prev_restarts.lock();
        cpu_state.retain(|_, v| now_instant.saturating_duration_since(v.at) <= self.cpu_staleness);
        restart_state
            .retain(|_, v| now_instant.saturating_duration_since(v.at) <= self.restarts_staleness);

        let mut resource_metrics = Vec::with_capacity(samples.len());
        for s in samples {
            let mut res_attrs = vec![
                otlp_kv("container.runtime", self.runtime.as_str()),
                otlp_kv("host.name", &self.host_name),
                otlp_kv("oneuptime.agent.version", &self.agent_version),
                otlp_kv("container.id", &s.id),
                otlp_kv("container.name", s.name.trim_start_matches('/')),
                otlp_kv("container.image.name", &s.image),
            ];
            for &key in CONTAINER_CLASSIFIER_LABEL_KEYS {
                if let Some(val) = s.labels.get(key) {
                    res_attrs.push(otlp_kv(&format!("container.label.{key}"), val));
                }
            }

            let mut metrics = Vec::new();
            metrics.push(otlp_sum_u64(
                "container.cpu.usage.total",
                "ns",
                s.cpu_usage_total_ns,
                &time_nano,
            ));

            // Interval CPU utilization (% of 1 full core): delta_ns / dt_s * 1e-7
            if let Some(prev) = cpu_state.get(&s.id) {
                let dt = now_instant.saturating_duration_since(prev.at).as_secs_f64();
                if dt > 0.0 && s.cpu_usage_total_ns >= prev.total_ns {
                    let delta_ns = (s.cpu_usage_total_ns - prev.total_ns) as f64;
                    let pct = (delta_ns / dt) * 1e-7;
                    metrics.push(otlp_gauge_f64(
                        "container.cpu.utilization",
                        "%",
                        "CPU used over each collection interval, where 100% is one full CPU core.",
                        pct,
                        &time_nano,
                    ));
                }
            }
            cpu_state.insert(
                s.id.clone(),
                PrevContainerCpu {
                    total_ns: s.cpu_usage_total_ns,
                    at: now_instant,
                },
            );

            let mem_pct = if s.memory_limit_bytes > 0 {
                (s.memory_usage_bytes as f64 / s.memory_limit_bytes as f64) * 100.0
            } else {
                0.0
            };
            metrics.push(otlp_gauge_f64(
                "container.memory.percent",
                "%",
                "Memory in use as a percent of the container's limit, or of host memory if it has none.",
                mem_pct,
                &time_nano,
            ));
            metrics.push(otlp_gauge_u64(
                "container.pids.count",
                "1",
                s.pids_count,
                &time_nano,
            ));
            metrics.push(otlp_gauge_u64(
                "container.uptime",
                "s",
                s.uptime_seconds,
                &time_nano,
            ));
            metrics.push(otlp_sum_u64(
                "container.restarts",
                "1",
                s.restart_count,
                &time_nano,
            ));
            metrics.push(otlp_sum_u64(
                "container.cpu.throttling_data.throttled_periods",
                "1",
                s.throttled_periods,
                &time_nano,
            ));
            metrics.push(otlp_sum_u64(
                "container.cpu.throttling_data.throttled_time",
                "ns",
                s.throttled_time_ns,
                &time_nano,
            ));

            // container.restarts.increase: delta since previous sample (drops first & counter resets)
            if let Some(prev) = restart_state.get(&s.id) {
                if s.restart_count >= prev.count {
                    let inc = s.restart_count - prev.count;
                    metrics.push(otlp_gauge_u64(
                        "container.restarts.increase",
                        "1",
                        inc,
                        &time_nano,
                    ));
                }
            }
            restart_state.insert(
                s.id.clone(),
                PrevContainerRestarts {
                    count: s.restart_count,
                    at: now_instant,
                },
            );

            resource_metrics.push(json!({
                "resource": { "attributes": res_attrs },
                "scopeMetrics": [{
                    "scope": { "name": format!("oneuptime.{}-agent", self.runtime.as_str()) },
                    "metrics": metrics,
                }]
            }));
        }
        json!({ "resourceMetrics": resource_metrics })
    }
}

/// Parses a Docker `/containers/{id}/stats` + container summary JSON into [`ContainerSampleInput`].
pub fn parse_docker_stats_sample(
    container_summary: &Value,
    stats_json: &Value,
    restart_count: u64,
    uptime_seconds: u64,
) -> ContainerSampleInput {
    let id = container_summary
        .get("Id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let name = container_summary
        .get("Names")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(Value::as_str)
        .unwrap_or(&id)
        .trim_start_matches('/')
        .to_string();
    let image = container_summary
        .get("Image")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut labels = BTreeMap::new();
    if let Some(obj) = container_summary.get("Labels").and_then(Value::as_object) {
        for (k, v) in obj {
            if let Some(sv) = v.as_str() {
                labels.insert(k.clone(), sv.to_string());
            }
        }
    }
    let cpu_total = stats_json
        .pointer("/cpu_stats/cpu_usage/total_usage")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let throttled_periods = stats_json
        .pointer("/cpu_stats/throttling_data/throttled_periods")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let throttled_time_ns = stats_json
        .pointer("/cpu_stats/throttling_data/throttled_time")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mem_raw = stats_json
        .pointer("/memory_stats/usage")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let inactive_file = stats_json
        .pointer("/memory_stats/stats/inactive_file")
        .or_else(|| stats_json.pointer("/memory_stats/stats/total_inactive_file"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let memory_usage_bytes = mem_raw.saturating_sub(inactive_file);
    let memory_limit_bytes = stats_json
        .pointer("/memory_stats/limit")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let pids_count = stats_json
        .pointer("/pids_stats/current")
        .and_then(Value::as_u64)
        .unwrap_or(0);

    ContainerSampleInput {
        id,
        name,
        image,
        labels,
        cpu_usage_total_ns: cpu_total,
        throttled_periods,
        throttled_time_ns,
        memory_usage_bytes,
        memory_limit_bytes,
        pids_count,
        restart_count,
        uptime_seconds,
    }
}

// ============================================================================
// Docker json-file & Podman CRI log parsers (sharing all 19 severity regexes)
// ============================================================================

/// Parsed single container log line ready for multiline recombination & OTLP export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedContainerLogLine {
    /// Container ID extracted from file path or supplied explicitly.
    pub container_id: String,
    /// RFC3339Nano timestamp converted to Unix nanoseconds string.
    pub timestamp_nanos: String,
    /// Log stream (`stdout` / `stderr`).
    pub stream: LogStreamKind,
    /// Line body (trailing newline trimmed).
    pub body: String,
    /// Whether this is a CRI partial (`P`) fragment (Podman `k8s-file`).
    pub is_partial: bool,
}

#[derive(Debug, Deserialize)]
struct DockerJsonLogEnvelope {
    log: String,
    #[serde(default)]
    stream: String,
    #[serde(default)]
    time: String,
}

/// Extracts container ID from `/var/lib/docker/containers/<id>/<id>-json.log`
/// or `/var/lib/containers/storage/overlay-containers/<id>/userdata/ctr.log`.
pub fn extract_container_id_from_log_path(path: &Path) -> Option<String> {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix("/var/lib/docker/containers/") {
        return rest
            .split('/')
            .next()
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
    }
    if let Some(rest) = text.strip_prefix("/var/lib/containers/storage/overlay-containers/") {
        return rest
            .split('/')
            .next()
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
    }
    None
}

/// Returns `true` when `container_id` belongs to the agent's own container (self-exclusion).
pub fn is_self_container_log(container_id: &str, self_hostname: &str) -> bool {
    let h = self_hostname.trim();
    !h.is_empty() && container_id.starts_with(h)
}

/// Converts an RFC3339 / RFC3339Nano timestamp to a Unix nanoseconds decimal string.
pub fn parse_rfc3339_to_unix_nanos(raw: &str) -> Option<String> {
    let dt = DateTime::parse_from_rfc3339(raw.trim()).ok()?;
    let nanos = dt.timestamp_nanos_opt()?;
    Some(nanos.max(0).to_string())
}

/// Parses one Docker `json-file` log line.
pub fn parse_docker_json_log_line(
    line: &str,
    container_id: &str,
) -> Option<ParsedContainerLogLine> {
    let env: DockerJsonLogEnvelope = serde_json::from_str(line.trim()).ok()?;
    let ts = parse_rfc3339_to_unix_nanos(&env.time)
        .unwrap_or_else(|| Utc::now().timestamp_nanos_opt().unwrap_or(0).to_string());
    let body = env.log.trim_end_matches(['\r', '\n']).to_string();
    Some(ParsedContainerLogLine {
        container_id: container_id.to_string(),
        timestamp_nanos: ts,
        stream: LogStreamKind::from_str_lossy(&env.stream),
        body,
        is_partial: false,
    })
}

/// Parses one Podman CRI (`k8s-file`) log line:
/// `<RFC3339Nano> <stdout|stderr> <P|F> <message>`
pub fn parse_podman_cri_log_line(line: &str, container_id: &str) -> Option<ParsedContainerLogLine> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let (ts_raw, rest) = trimmed.split_once(' ')?;
    let (stream_raw, rest) = rest.split_once(' ')?;
    if stream_raw != "stdout" && stream_raw != "stderr" {
        return None;
    }
    let (tag, body) = match rest.split_once(' ') {
        Some((t, msg)) => (t, msg),
        None => (rest, ""),
    };
    if tag != "P" && tag != "F" {
        return None;
    }
    let ts = parse_rfc3339_to_unix_nanos(ts_raw)
        .unwrap_or_else(|| Utc::now().timestamp_nanos_opt().unwrap_or(0).to_string());
    Some(ParsedContainerLogLine {
        container_id: container_id.to_string(),
        timestamp_nanos: ts,
        stream: LogStreamKind::from_str_lossy(stream_raw),
        body: body.to_string(),
        is_partial: tag == "P",
    })
}

/// Recombines CRI partial (`P`) fragments, applies multiline recombination,
/// derives severity with all 19 ordered readers, and produces an OTLP `resourceLogs` JSON payload.
pub fn build_container_otlp_logs(
    runtime: ContainerRuntime,
    host_name: &str,
    agent_version: &str,
    lines: Vec<ParsedContainerLogLine>,
    recombine_max_bytes: usize,
) -> Value {
    // 1. Reassemble CRI partial (`P`) lines per container first.
    let mut partial_buf: HashMap<String, ParsedContainerLogLine> = HashMap::new();
    let mut complete_lines = Vec::with_capacity(lines.len());
    for line in lines {
        if let Some(mut acc) = partial_buf.remove(&line.container_id) {
            if acc.body.len() + line.body.len() <= recombine_max_bytes {
                acc.body.push_str(&line.body);
            }
            if line.is_partial {
                partial_buf.insert(line.container_id.clone(), acc);
            } else {
                complete_lines.push(acc);
            }
        } else if line.is_partial {
            partial_buf.insert(line.container_id.clone(), line);
        } else {
            complete_lines.push(line);
        }
    }
    for (_, dangling) in partial_buf {
        complete_lines.push(dangling);
    }

    // 2. Apply multiline recombination per container and build OTLP resourceLogs.
    let mut grouped: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut recombiners: HashMap<String, MultilineRecombiner<(String, LogStreamKind)>> =
        HashMap::new();

    for line in complete_lines {
        let rec = recombiners
            .entry(line.container_id.clone())
            .or_insert_with(|| MultilineRecombiner::new(true, recombine_max_bytes));
        if let Some((body, (ts, stream))) = rec.push(line.body, (line.timestamp_nanos, line.stream))
        {
            grouped
                .entry(line.container_id)
                .or_default()
                .push(make_container_log_record(&body, &ts, stream));
        }
    }
    // Every recombiner saw at least one line, so each flush hands back its pending record.
    for (cid, mut rec) in recombiners {
        grouped.entry(cid).or_default().extend(
            rec.flush()
                .map(|(body, (ts, stream))| make_container_log_record(&body, &ts, stream)),
        );
    }

    let resource_logs: Vec<Value> = grouped
        .into_iter()
        .map(|(cid, records)| {
            json!({
                "resource": {
                    "attributes": [
                        otlp_kv("container.runtime", runtime.as_str()),
                        otlp_kv("host.name", host_name),
                        otlp_kv("oneuptime.agent.version", agent_version),
                        otlp_kv("container.id", &cid),
                    ]
                },
                "scopeLogs": [{
                    "scope": { "name": format!("oneuptime.{}-agent", runtime.as_str()) },
                    "logRecords": records,
                }]
            })
        })
        .collect();

    json!({ "resourceLogs": resource_logs })
}

fn make_container_log_record(body: &str, ts_nanos: &str, stream: LogStreamKind) -> Value {
    let sev = derive_severity(body, stream);
    let mut attrs = vec![otlp_kv("log.iostream", stream.as_str())];
    if !sev.parsed {
        attrs.push(json!({
            "key": SEVERITY_INFERRED_ATTR,
            "value": { "boolValue": true },
        }));
    }
    json!({
        "timeUnixNano": ts_nanos,
        "observedTimeUnixNano": ts_nanos,
        "severityNumber": sev.number,
        "severityText": sev.text,
        "body": { "stringValue": body },
        "attributes": attrs,
    })
}

// ============================================================================
// Docker Swarm Inventory Snapshot & State Gauge Generator
// ============================================================================

/// Inputs for generating a Docker Swarm inventory snapshot.
#[derive(Debug, Clone, Copy)]
pub struct SwarmInventoryInput<'a> {
    pub nodes: &'a [Value],
    pub services: &'a [Value],
    pub tasks: &'a [Value],
    pub networks: &'a [Value],
    pub secrets: &'a [Value],
    pub configs: &'a [Value],
    pub volumes: &'a [Value],
    pub node_hostname: &'a str,
    pub now_utc: DateTime<Utc>,
    pub failed_task_window_secs: i64,
}

/// Generates Docker Swarm inventory envelope JSON objects matching
/// `agents/DockerSwarmAgent/inventory-snapshot.sh` (`Snapshot`, `Node`, `Service`,
/// `Stack`, `Task`, `Network`, `Secret`, `Config`, `Volume`).
pub fn build_swarm_inventory_snapshot(input: SwarmInventoryInput<'_>) -> Vec<Value> {
    let SwarmInventoryInput {
        nodes,
        services,
        tasks,
        networks,
        secrets,
        configs,
        volumes,
        node_hostname,
        now_utc,
        failed_task_window_secs,
    } = input;
    let mut lines = Vec::new();
    lines.push(json!({
        "oneuptime.dockerswarm.kind": "Snapshot",
        "data": {
            "TakenAt": now_utc.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            "Id": Uuid::new_v4().to_string(),
        }
    }));

    let mut svc_names: HashMap<String, String> = HashMap::new();
    for s in services {
        if let (Some(id), Some(name)) = (
            s.get("ID").and_then(Value::as_str),
            s.pointer("/Spec/Name").and_then(Value::as_str),
        ) {
            svc_names.insert(id.to_string(), name.to_string());
        }
    }
    let mut node_names: HashMap<String, String> = HashMap::new();
    for n in nodes {
        if let (Some(id), Some(hn)) = (
            n.get("ID").and_then(Value::as_str),
            n.pointer("/Description/Hostname").and_then(Value::as_str),
        ) {
            node_names.insert(id.to_string(), hn.to_string());
        }
    }

    // Nodes
    for n in nodes {
        let mgr_status = if n.get("ManagerStatus").is_none() || n["ManagerStatus"].is_null() {
            ""
        } else if n
            .pointer("/ManagerStatus/Leader")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "Leader"
        } else {
            match n
                .pointer("/ManagerStatus/Reachability")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase()
                .as_str()
            {
                "reachable" => "Reachable",
                "unreachable" => "Unreachable",
                _ => "Unknown",
            }
        };
        lines.push(json!({
            "oneuptime.dockerswarm.kind": "Node",
            "data": {
                "ID": str_ptr(n, "/ID"),
                "Hostname": str_ptr(n, "/Description/Hostname"),
                "Status": str_ptr(n, "/Status/State"),
                "Message": str_ptr(n, "/Status/Message"),
                "Addr": str_ptr(n, "/Status/Addr"),
                "Availability": str_ptr(n, "/Spec/Availability"),
                "Role": str_ptr(n, "/Spec/Role"),
                "ManagerStatus": mgr_status,
                "EngineVersion": str_ptr(n, "/Description/Engine/EngineVersion"),
                "NanoCPUs": n.pointer("/Description/Resources/NanoCPUs").and_then(Value::as_u64).unwrap_or(0).to_string(),
                "MemoryBytes": n.pointer("/Description/Resources/MemoryBytes").and_then(Value::as_u64).unwrap_or(0).to_string(),
            }
        }));
    }

    // Group recent failed/rejected tasks by ServiceID
    let cutoff = now_utc.timestamp().saturating_sub(failed_task_window_secs);
    let mut failed_by_svc: HashMap<String, Vec<(i64, &Value)>> = HashMap::new();
    for t in tasks {
        let state = str_ptr(t, "/Status/State");
        if state != "failed" && state != "rejected" {
            continue;
        }
        let ts = DateTime::parse_from_rfc3339(str_ptr(t, "/Status/Timestamp"))
            .map(|d| d.timestamp())
            .unwrap_or(0);
        if ts >= cutoff {
            let sid = str_ptr(t, "/ServiceID").to_string();
            failed_by_svc.entry(sid).or_default().push((ts, t));
        }
    }
    for list in failed_by_svc.values_mut() {
        list.sort_by_key(|(ts, _)| *ts);
    }

    // Services + Stack counts
    let mut stack_counts: BTreeMap<String, usize> = BTreeMap::new();
    for s in services {
        let sid = str_ptr(s, "/ID");
        let mode = if s.pointer("/Spec/Mode/Replicated").is_some() {
            "replicated"
        } else if s.pointer("/Spec/Mode/Global").is_some() {
            "global"
        } else if s.pointer("/Spec/Mode/ReplicatedJob").is_some() {
            "replicated-job"
        } else if s.pointer("/Spec/Mode/GlobalJob").is_some() {
            "global-job"
        } else {
            ""
        };
        let running = s
            .pointer("/ServiceStatus/RunningTasks")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let desired = s
            .pointer("/ServiceStatus/DesiredTasks")
            .or_else(|| s.pointer("/Spec/Mode/Replicated/Replicas"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let completed = s
            .pointer("/ServiceStatus/CompletedTasks")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let raw_img = str_ptr(s, "/Spec/TaskTemplate/ContainerSpec/Image");
        let image = raw_img.split("@sha256:").next().unwrap_or(raw_img);
        let stack_ns = s
            .pointer("/Spec/Labels/com.docker.stack.namespace")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !stack_ns.is_empty() {
            *stack_counts.entry(stack_ns.to_string()).or_insert(0) += 1;
        }
        let recent = failed_by_svc.get(sid);
        let recent_count = recent.map_or(0, Vec::len);
        let last = recent.and_then(|v| v.last()).map(|(_, t)| *t);

        lines.push(json!({
            "oneuptime.dockerswarm.kind": "Service",
            "data": {
                "ID": sid,
                "Name": str_ptr(s, "/Spec/Name"),
                "Mode": mode,
                "Replicas": format!("{running}/{desired}"),
                "CompletedTasks": completed.to_string(),
                "Image": image,
                "StackNamespace": stack_ns,
                "CreatedAt": str_ptr(s, "/CreatedAt"),
                "UpdatedAt": str_ptr(s, "/UpdatedAt"),
                "UpdateState": str_ptr(s, "/UpdateStatus/State"),
                "UpdateMessage": str_ptr(s, "/UpdateStatus/Message"),
                "UpdateStartedAt": str_ptr(s, "/UpdateStatus/StartedAt"),
                "UpdateCompletedAt": str_ptr(s, "/UpdateStatus/CompletedAt"),
                "RecentFailedTasks": recent_count.to_string(),
                "LastTaskError": last.map_or("", |t| str_ptr(t, "/Status/Err")),
                "LastTaskState": last.map_or("", |t| str_ptr(t, "/Status/State")),
                "LastTaskErrorAt": last.map_or("", |t| str_ptr(t, "/Status/Timestamp")),
                "LastTaskExitCode": last.and_then(|t| t.pointer("/Status/ContainerStatus/ExitCode")).and_then(Value::as_i64).map_or_else(String::new, |c| c.to_string()),
            }
        }));
    }

    for (stack_name, count) in stack_counts {
        lines.push(json!({
            "oneuptime.dockerswarm.kind": "Stack",
            "data": { "Name": stack_name, "Services": count.to_string() }
        }));
    }

    // Running-desired tasks
    for t in tasks {
        if str_ptr(t, "/DesiredState") != "running" {
            continue;
        }
        let sid = str_ptr(t, "/ServiceID");
        let nid = str_ptr(t, "/NodeID");
        let svc_name = svc_names.get(sid).map(String::as_str).unwrap_or(sid);
        let node_name = node_names.get(nid).map(String::as_str).unwrap_or(nid);
        let slot = t.get("Slot").and_then(Value::as_u64).unwrap_or(0);
        let task_name = if slot > 0 {
            format!("{svc_name}.{slot}")
        } else {
            format!("{svc_name}.{nid}")
        };
        let raw_img = str_ptr(t, "/Spec/ContainerSpec/Image");
        let image = raw_img.split("@sha256:").next().unwrap_or(raw_img);
        lines.push(json!({
            "oneuptime.dockerswarm.kind": "Task",
            "data": {
                "ID": str_ptr(t, "/ID"),
                "Name": task_name,
                "Service": svc_name,
                "Image": image,
                "Node": node_name,
                "CurrentState": str_ptr(t, "/Status/State"),
                "DesiredState": "running",
                "Error": str_ptr(t, "/Status/Err"),
                "Since": str_ptr(t, "/Status/Timestamp"),
                "Slot": if slot > 0 { slot.to_string() } else { String::new() },
                "ContainerID": str_ptr(t, "/Status/ContainerStatus/ContainerID"),
                "ExitCode": t.pointer("/Status/ContainerStatus/ExitCode").and_then(Value::as_i64).map_or_else(String::new, |c| c.to_string()),
            }
        }));
    }

    // Swarm-scoped networks
    for net in networks {
        if str_ptr(net, "/Scope") != "swarm" {
            continue;
        }
        lines.push(json!({
            "oneuptime.dockerswarm.kind": "Network",
            "data": {
                "ID": str_ptr(net, "/Id"),
                "Name": str_ptr(net, "/Name"),
                "Driver": str_ptr(net, "/Driver"),
                "Scope": "swarm",
            }
        }));
    }

    for sec in secrets {
        lines.push(json!({
            "oneuptime.dockerswarm.kind": "Secret",
            "data": {
                "ID": str_ptr(sec, "/ID"),
                "Name": str_ptr(sec, "/Spec/Name"),
                "CreatedAt": str_ptr(sec, "/CreatedAt"),
                "UpdatedAt": str_ptr(sec, "/UpdatedAt"),
            }
        }));
    }

    for cfg in configs {
        lines.push(json!({
            "oneuptime.dockerswarm.kind": "Config",
            "data": {
                "ID": str_ptr(cfg, "/ID"),
                "Name": str_ptr(cfg, "/Spec/Name"),
                "CreatedAt": str_ptr(cfg, "/CreatedAt"),
                "UpdatedAt": str_ptr(cfg, "/UpdatedAt"),
            }
        }));
    }

    for vol in volumes {
        lines.push(json!({
            "oneuptime.dockerswarm.kind": "Volume",
            "data": {
                "Name": str_ptr(vol, "/Name"),
                "Driver": str_ptr(vol, "/Driver"),
                "Scope": str_ptr(vol, "/Scope"),
                "Mountpoint": str_ptr(vol, "/Mountpoint"),
                "Node": node_hostname,
            }
        }));
    }

    lines
}

/// Generates Docker Swarm OTLP state gauges (`docker.swarm.node.ready`,
/// `docker.swarm.service.replicas.desired`, `docker.swarm.service.replicas.running`),
/// omitting job services (`replicated-job`, `global-job`).
pub fn build_swarm_state_metrics(
    cluster_name: &str,
    nodes: &[Value],
    services: &[Value],
    now_utc: DateTime<Utc>,
) -> Value {
    let time_nano = format!("{}000000000", now_utc.timestamp().max(0));
    let mut resource_metrics = Vec::new();

    for n in nodes {
        let ready: i64 = i64::from(str_ptr(n, "/Status/State") == "ready");
        let node_name = n
            .pointer("/Description/Hostname")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| str_ptr(n, "/ID"));
        resource_metrics.push(json!({
            "scopeMetrics": [{
                "scope": { "name": "oneuptime.docker-swarm.inventory" },
                "metrics": [{
                    "name": "docker.swarm.node.ready",
                    "unit": "1",
                    "gauge": { "dataPoints": [{ "timeUnixNano": time_nano, "asInt": ready.to_string() }] }
                }]
            }],
            "resource": {
                "attributes": [
                    otlp_kv("docker.swarm.cluster.name", cluster_name),
                    otlp_kv("docker.swarm.node.name", node_name),
                    otlp_kv("docker.swarm.node.id", str_ptr(n, "/ID")),
                    otlp_kv("docker.swarm.node.role", str_ptr(n, "/Spec/Role")),
                ]
            }
        }));
    }

    for s in services {
        let is_replicated = s
            .pointer("/Spec/Mode/Replicated")
            .is_some_and(|v| !v.is_null());
        let is_global = s.pointer("/Spec/Mode/Global").is_some_and(|v| !v.is_null());
        if !is_replicated && !is_global {
            continue;
        }
        let desired = s
            .pointer("/ServiceStatus/DesiredTasks")
            .or_else(|| s.pointer("/Spec/Mode/Replicated/Replicas"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let running = s
            .pointer("/ServiceStatus/RunningTasks")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let mut attrs = vec![
            otlp_kv("docker.swarm.cluster.name", cluster_name),
            otlp_kv("docker.swarm.service.name", str_ptr(s, "/Spec/Name")),
            otlp_kv(
                "docker.swarm.service.mode",
                if is_replicated {
                    "replicated"
                } else {
                    "global"
                },
            ),
        ];
        if let Some(stack) = s
            .pointer("/Spec/Labels/com.docker.stack.namespace")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
        {
            attrs.push(otlp_kv("docker.swarm.stack.namespace", stack));
        }
        resource_metrics.push(json!({
            "scopeMetrics": [{
                "scope": { "name": "oneuptime.docker-swarm.inventory" },
                "metrics": [
                    {
                        "name": "docker.swarm.service.replicas.desired",
                        "unit": "{replicas}",
                        "gauge": { "dataPoints": [{ "timeUnixNano": time_nano, "asInt": desired.to_string() }] }
                    },
                    {
                        "name": "docker.swarm.service.replicas.running",
                        "unit": "{replicas}",
                        "gauge": { "dataPoints": [{ "timeUnixNano": time_nano, "asInt": running.to_string() }] }
                    }
                ]
            }],
            "resource": { "attributes": attrs }
        }));
    }

    json!({ "resourceMetrics": resource_metrics })
}

fn str_ptr<'a>(val: &'a Value, ptr: &str) -> &'a str {
    val.pointer(ptr).and_then(Value::as_str).unwrap_or("")
}

fn otlp_kv(key: &str, value: &str) -> Value {
    json!({ "key": key, "value": { "stringValue": value } })
}

fn otlp_gauge_f64(name: &str, unit: &str, description: &str, value: f64, time_nano: &str) -> Value {
    json!({
        "name": name,
        "description": description,
        "unit": unit,
        "gauge": { "dataPoints": [{ "timeUnixNano": time_nano, "asDouble": value }] }
    })
}

fn otlp_gauge_u64(name: &str, unit: &str, value: u64, time_nano: &str) -> Value {
    json!({
        "name": name,
        "unit": unit,
        "gauge": { "dataPoints": [{ "timeUnixNano": time_nano, "asInt": value.to_string() }] }
    })
}

fn otlp_sum_u64(name: &str, unit: &str, value: u64, time_nano: &str) -> Value {
    json!({
        "name": name,
        "unit": unit,
        "sum": {
            "isMonotonic": true,
            "aggregationTemporality": 2,
            "dataPoints": [{ "timeUnixNano": time_nano, "asInt": value.to_string() }]
        }
    })
}

// ============================================================================
// Collector trait implementations: Docker, Podman, Docker Swarm
// ============================================================================

/// Collects metrics from a Docker or Podman Unix socket and exports them via OTLP.
pub async fn collect_container_stats_once(
    client: &UnixSocketHttpClient,
    builder: &ContainerMetricsBuilder,
) -> AgentResult<Value> {
    let list_val = client.get_json("/containers/json").await?;
    let containers = list_val.as_array().ok_or_else(|| {
        AgentError::Other("expected JSON array from /containers/json".to_string())
    })?;
    let mut samples = Vec::with_capacity(containers.len());
    let now_utc = Utc::now();
    for item in containers {
        let Some(cid) = item.get("Id").and_then(Value::as_str) else {
            continue;
        };
        let stats = client
            .get_json(&format!(
                "/containers/{cid}/stats?stream=false&one-shot=true"
            ))
            .await
            .unwrap_or_else(|_| json!({}));
        let inspect = client
            .get_json(&format!("/containers/{cid}/json"))
            .await
            .unwrap_or_else(|_| json!({}));
        let restart_count = inspect
            .get("RestartCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let uptime_seconds = inspect
            .pointer("/State/StartedAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| {
                u64::try_from(
                    now_utc
                        .signed_duration_since(dt.with_timezone(&Utc))
                        .num_seconds()
                        .max(0),
                )
                .unwrap_or(0)
            })
            .unwrap_or(0);
        samples.push(parse_docker_stats_sample(
            item,
            &stats,
            restart_count,
            uptime_seconds,
        ));
    }
    Ok(builder.build_otlp_metrics(&samples, Instant::now(), now_utc))
}

/// Native Docker / Podman container collector (`--collector=docker` / `--collector=podman`).
#[derive(Debug)]
pub struct ContainerCollector {
    runtime: ContainerRuntime,
    interval: Duration,
}

impl ContainerCollector {
    /// Creates a Docker collector (`name() == "docker"`).
    pub fn docker() -> Self {
        Self {
            runtime: ContainerRuntime::Docker,
            interval: Duration::from_secs(30),
        }
    }

    /// Creates a Podman collector (`name() == "podman"`).
    pub fn podman() -> Self {
        Self {
            runtime: ContainerRuntime::Podman,
            interval: Duration::from_secs(30),
        }
    }

    /// Overrides the collection interval (for tests).
    pub fn with_interval(mut self, interval: Duration) -> Self {
        self.interval = interval;
        self
    }
}

#[async_trait]
impl Collector for ContainerCollector {
    fn name(&self) -> &'static str {
        self.runtime.as_str()
    }

    async fn run(
        &self,
        ctx: CollectorContext,
        mut shutdown: watch::Receiver<bool>,
    ) -> AgentResult<()> {
        let default_sock = match self.runtime {
            ContainerRuntime::Docker => DEFAULT_DOCKER_SOCKET,
            ContainerRuntime::Podman => DEFAULT_PODMAN_SOCKET,
        };
        let sock_env = match self.runtime {
            ContainerRuntime::Docker => "DOCKER_SOCKET_PATH",
            ContainerRuntime::Podman => "PODMAN_SOCKET_PATH",
        };
        let socket_path = ctx.env.get_non_empty(sock_env);
        let host_name = match self.runtime {
            ContainerRuntime::Docker => ctx
                .env
                .get_non_empty("DOCKER_HOST_NAME")
                .unwrap_or_else(|| "docker-host".to_string()),
            ContainerRuntime::Podman => ctx
                .env
                .get_non_empty("PODMAN_HOST_NAME")
                .unwrap_or_else(|| "podman-host".to_string()),
        };
        let api_version = ctx.env.get_non_empty("DOCKER_API_VERSION");
        let client =
            UnixSocketHttpClient::new(socket_path.as_deref().unwrap_or(default_sock), api_version);
        let builder =
            ContainerMetricsBuilder::new(self.runtime, host_name, ctx.config.agent_version.clone());
        let mut tick = tokio::time::interval(self.interval);
        loop {
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break;
                    }
                }
                _ = tick.tick() => {
                    match collect_container_stats_once(&client, &builder).await {
                        Ok(payload) => {
                            if let Err(err) = ctx.otlp.export_metrics(&payload, 1).await {
                                ctx.health.set_last_export_error(Some(err.to_string()));
                                warn!(runtime = self.runtime.as_str(), error = %err, "container metrics export failed");
                            }
                        }
                        Err(err) => {
                            warn!(runtime = self.runtime.as_str(), error = %err, "container stats scrape failed");
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

/// Native Docker Swarm collector (`--collector=docker-swarm`).
#[derive(Debug)]
pub struct DockerSwarmCollector {
    interval: Duration,
}

impl Default for DockerSwarmCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl DockerSwarmCollector {
    /// Creates a Docker Swarm collector (60s metrics tick).
    pub fn new() -> Self {
        Self {
            interval: Duration::from_secs(60),
        }
    }

    /// Overrides the polling interval (for tests).
    pub fn with_interval(mut self, interval: Duration) -> Self {
        self.interval = interval;
        self
    }
}

#[async_trait]
impl Collector for DockerSwarmCollector {
    fn name(&self) -> &'static str {
        "docker-swarm"
    }

    async fn run(
        &self,
        ctx: CollectorContext,
        mut shutdown: watch::Receiver<bool>,
    ) -> AgentResult<()> {
        let socket = ctx.env.get_non_empty("DOCKER_INVENTORY_SOCKET");
        let cluster = ctx
            .env
            .get_non_empty("DOCKER_SWARM_CLUSTER_NAME")
            .unwrap_or_else(|| "docker-swarm".to_string());
        let api_version = ctx.env.get_non_empty("DOCKER_API_VERSION");
        let client = UnixSocketHttpClient::new(
            socket.as_deref().unwrap_or(DEFAULT_DOCKER_SOCKET),
            api_version,
        );
        let mut tick = tokio::time::interval(self.interval);
        loop {
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break;
                    }
                }
                _ = tick.tick() => {
                    let nodes = client
                        .get_json("/nodes")
                        .await
                        .ok()
                        .and_then(|v| v.as_array().cloned())
                        .unwrap_or_default();
                    let services = client
                        .get_json("/services?status=true")
                        .await
                        .ok()
                        .and_then(|v| v.as_array().cloned())
                        .unwrap_or_default();
                    if nodes.is_empty() && services.is_empty() {
                        continue;
                    }
                    let payload = build_swarm_state_metrics(&cluster, &nodes, &services, Utc::now());
                    if let Err(err) = ctx.otlp.export_metrics(&payload, 1).await {
                        ctx.health.set_last_export_error(Some(err.to_string()));
                        warn!(error = %err, "swarm state metrics export failed");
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
    use crate::test_support::joined;
    use axum::routing::post;
    use axum::Router;
    use ou_config::EnvSource;
    use std::future::IntoFuture;
    use std::net::SocketAddr;
    use std::sync::Arc;
    use tempfile::tempdir;
    use tokio::net::{TcpListener, UnixListener};
    use tokio::task::JoinHandle;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Serves `app` on an ephemeral loopback port for the rest of the test.
    async fn serve(app: Router) -> Result<SocketAddr, Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(axum::serve(listener, app).into_future());
        Ok(addr)
    }

    /// Answers every connection on `listener` with `respond(request_line)` until `stop` changes.
    fn spawn_unix_fake(
        listener: UnixListener,
        mut stop: watch::Receiver<bool>,
        respond: fn(&str) -> String,
    ) -> JoinHandle<std::io::Result<()>> {
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let (mut stream, _) = accepted?;
                        tokio::spawn(async move {
                            let mut buf = [0u8; 2048];
                            let n = stream.read(&mut buf).await.unwrap_or(0);
                            let request = String::from_utf8_lossy(&buf[..n]);
                            let reply = respond(request.lines().next().unwrap_or(""));
                            let _ = stream.write_all(reply.as_bytes()).await;
                        });
                    }
                    _ = stop.changed() => return Ok(()),
                }
            }
        })
    }

    fn http_reply(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    fn request_path(request_line: &str) -> &str {
        request_line.split_whitespace().nth(1).unwrap_or("")
    }

    /// A Docker daemon with one container (`c1`) and a one-node, one-service swarm.
    fn docker_api(request_line: &str) -> String {
        match request_path(request_line) {
            "/_ping" => {
                "HTTP/1.1 200 OK\r\nApi-Version: 1.45\r\nContent-Length: 0\r\n\r\n".to_string()
            }
            "/containers/json" => {
                let body = r#"[{"Id":"c1","Names":["/api"],"Image":"node:22","Labels":{"com.docker.compose.project":"app"}}]"#;
                format!(
                    "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
                    body.len()
                )
            }
            "/containers/c1/stats?stream=false&one-shot=true" => http_reply(
                "200 OK",
                r#"{"cpu_stats":{"cpu_usage":{"total_usage":2000000000},"throttling_data":{"throttled_periods":1,"throttled_time":100}},"memory_stats":{"usage":2048,"limit":4096,"stats":{"inactive_file":512}},"pids_stats":{"current":7}}"#,
            ),
            "/containers/c1/json" => http_reply(
                "200 OK",
                r#"{"RestartCount":2,"State":{"StartedAt":"2026-04-10T10:00:00Z"}}"#,
            ),
            "/nodes" => http_reply(
                "200 OK",
                r#"[{"ID":"n1","Description":{"Hostname":"mgr-1"},"Status":{"State":"ready"},"Spec":{"Role":"manager"}}]"#,
            ),
            "/services?status=true" => http_reply(
                "200 OK",
                r#"[{"ID":"s1","Spec":{"Name":"web","Mode":{"Replicated":{"Replicas":2}}},"ServiceStatus":{"DesiredTasks":2,"RunningTasks":2}}]"#,
            ),
            _ => http_reply("404 Not Found", ""),
        }
    }

    /// A daemon whose container list has an id-less row and whose per-container
    /// lookups all fail; under API version 1.0 the list is not even an array.
    fn sparse_docker_api(request_line: &str) -> String {
        match request_path(request_line) {
            "/containers/json" => http_reply(
                "200 OK",
                r#"[{"Names":["/no-id"]},{"Id":"c2","Names":["/worker"],"Image":"busybox"}]"#,
            ),
            "/v1.0/containers/json" => http_reply("200 OK", "{}"),
            _ => http_reply("500 Internal Server Error", "fail"),
        }
    }

    fn metric_names(payload: &Value) -> Vec<String> {
        payload
            .pointer("/resourceMetrics/0/scopeMetrics/0/metrics")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|m| m["name"].as_str())
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn container_metrics_compute_true_interval_cpu_restarts_and_classifier_labels() -> TestResult {
        let builder = ContainerMetricsBuilder::new(ContainerRuntime::Docker, "prod-host", "18.7.0");
        let t0 = Instant::now();
        let mut labels = BTreeMap::new();
        labels.insert("com.docker.compose.project".to_string(), "shop".to_string());
        labels.insert(
            "com.docker.compose.service".to_string(),
            "postgres".to_string(),
        );
        labels.insert("unlisted.label".to_string(), "ignored".to_string());

        let s1 = ContainerSampleInput {
            id: "abc123456789".to_string(),
            name: "/pg-1".to_string(),
            image: "postgres:16".to_string(),
            labels: labels.clone(),
            cpu_usage_total_ns: 1_000_000_000,
            throttled_periods: 2,
            throttled_time_ns: 5000,
            memory_usage_bytes: 512,
            memory_limit_bytes: 1024,
            pids_count: 15,
            restart_count: 1,
            uptime_seconds: 120,
        };
        let p1 = builder.build_otlp_metrics(std::slice::from_ref(&s1), t0, Utc::now());
        // First sample drops container.cpu.utilization and container.restarts.increase
        let m1_text = p1.to_string();
        assert!(!m1_text.contains("container.cpu.utilization"));
        assert!(!m1_text.contains("container.restarts.increase"));
        assert!(m1_text.contains("container.label.com.docker.compose.project"));
        assert!(!m1_text.contains("unlisted.label"));

        // Second sample 10s later, +5s of CPU time = 50% of 1 core, +2 restarts
        let mut s2 = s1;
        s2.cpu_usage_total_ns = 6_000_000_000;
        s2.restart_count = 3;
        let p2 = builder.build_otlp_metrics(&[s2], t0 + Duration::from_secs(10), Utc::now());
        let arr = p2
            .pointer("/resourceMetrics/0/scopeMetrics/0/metrics")
            .and_then(Value::as_array)
            .ok_or("metrics array")?;
        let cpu_util = arr
            .iter()
            .find(|m| m["name"] == "container.cpu.utilization")
            .and_then(|m| m.pointer("/gauge/dataPoints/0/asDouble"))
            .and_then(Value::as_f64);
        assert!(cpu_util.is_some_and(|v| (v - 50.0).abs() < 0.01));
        let inc = arr
            .iter()
            .find(|m| m["name"] == "container.restarts.increase")
            .and_then(|m| m.pointer("/gauge/dataPoints/0/asInt"))
            .and_then(Value::as_str);
        assert_eq!(inc, Some("2"));
        Ok(())
    }

    #[test]
    fn container_metrics_skip_deltas_after_counter_resets() {
        let builder = ContainerMetricsBuilder::new(ContainerRuntime::Podman, "h", "1.0");
        let t0 = Instant::now();
        let mut sample = ContainerSampleInput {
            id: "c1".to_string(),
            cpu_usage_total_ns: 9_000_000_000,
            restart_count: 4,
            ..Default::default()
        };
        builder.build_otlp_metrics(std::slice::from_ref(&sample), t0, Utc::now());
        // The container was recreated: both cumulative counters went backwards.
        sample.cpu_usage_total_ns = 1_000_000_000;
        sample.restart_count = 0;
        let names = metric_names(&builder.build_otlp_metrics(
            &[sample],
            t0 + Duration::from_secs(10),
            Utc::now(),
        ));
        assert!(names.contains(&"container.cpu.usage.total".to_string()));
        assert!(!names.contains(&"container.cpu.utilization".to_string()));
        assert!(!names.contains(&"container.restarts.increase".to_string()));
    }

    #[test]
    fn docker_stats_sample_keeps_string_labels_and_reads_cgroup_v1_cache() {
        let summary = json!({"Id": "c7", "Labels": {"team": "core", "replicas": 3}});
        let stats = json!({"memory_stats": {"usage": 1000, "limit": 4000, "stats": {"total_inactive_file": 400}}});
        let sample = parse_docker_stats_sample(&summary, &stats, 0, 0);
        assert_eq!(
            sample.name, "c7",
            "without Names the id doubles as the name"
        );
        assert_eq!(
            sample.labels,
            BTreeMap::from([("team".to_string(), "core".to_string())])
        );
        assert_eq!(sample.memory_usage_bytes, 600);
        let bare = parse_docker_stats_sample(&json!({"Id": "c8"}), &json!({}), 0, 0);
        assert!(bare.labels.is_empty());
        assert_eq!(bare.memory_usage_bytes, 0);
    }

    #[test]
    fn http1_parser_rejects_bad_utf8_and_tolerates_odd_headers_and_chunk_framing() -> TestResult {
        let bad_header = parse_http1_response(b"HTTP/1.1 200 OK\r\nX-Bad: \xff\r\n\r\n", false)
            .err()
            .ok_or("expected a header UTF-8 error")?;
        assert!(
            bad_header.to_string().contains("invalid UTF-8 headers"),
            "{bad_header}"
        );
        let bad_chunk = parse_http1_response(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\xff\r\nx\r\n0\r\n\r\n",
            false,
        )
        .err()
        .ok_or("expected a chunk-size error")?;
        assert!(
            bad_chunk.to_string().contains("invalid chunk size"),
            "{bad_chunk}"
        );
        let no_status = parse_http1_response(b"\r\n\r\n", false)
            .err()
            .ok_or("expected a status-line error")?;
        assert!(
            no_status.to_string().contains("invalid HTTP status line"),
            "{no_status}"
        );
        // A header line without a colon is ignored, and a chunk missing its CRLF still decodes.
        let lenient = parse_http1_response(
            b"HTTP/1.1 200 OK\r\nnot-a-header\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello0\r\n\r\n",
            false,
        )?;
        assert_eq!(lenient.status, 200);
        assert_eq!(lenient.headers.len(), 1);
        assert_eq!(lenient.body, b"hello");
        Ok(())
    }

    #[tokio::test]
    async fn unix_socket_requests_time_out_when_the_daemon_never_answers() -> TestResult {
        let dir = tempdir()?;
        let sock = dir.path().join("silent.sock");
        let listener = UnixListener::bind(&sock)?;
        let client = UnixSocketHttpClient::new(&sock, None).with_timeout(Duration::from_millis(50));
        // The accepted stream stays open (and silent) until both futures finish.
        let (accepted, outcome) = tokio::join!(listener.accept(), client.request("HEAD", "_ping"));
        let _held_open = accepted?;
        let err = outcome.err().ok_or("expected a timeout")?;
        assert!(
            err.to_string()
                .contains("unix socket request timed out: /_ping"),
            "{err}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn container_scrape_skips_id_less_rows_defaults_failed_lookups_and_rejects_non_arrays(
    ) -> TestResult {
        let dir = tempdir()?;
        let sock = dir.path().join("sparse.sock");
        let (stop, stopped) = watch::channel(false);
        let server = spawn_unix_fake(UnixListener::bind(&sock)?, stopped, sparse_docker_api);
        let builder = ContainerMetricsBuilder::new(ContainerRuntime::Docker, "h", "1.0");
        let client = UnixSocketHttpClient::new(&sock, None);

        let payload = collect_container_stats_once(&client, &builder).await?;
        let resources = payload["resourceMetrics"]
            .as_array()
            .ok_or("resourceMetrics")?;
        assert_eq!(resources.len(), 1, "the row without an Id is skipped");
        assert!(resources[0]
            .to_string()
            .contains(r#""stringValue":"worker""#));
        // Stats and inspect both failed, so every reading falls back to zero.
        let metrics = resources[0]["scopeMetrics"][0]["metrics"]
            .as_array()
            .ok_or("metrics")?;
        let memory_pct = metrics
            .iter()
            .find(|m| m["name"] == "container.memory.percent")
            .ok_or("container.memory.percent")?;
        assert_eq!(memory_pct["gauge"]["dataPoints"][0]["asDouble"], 0.0);

        let err = client
            .get_json("/info")
            .await
            .err()
            .ok_or("expected HTTP 500")?;
        assert_eq!(
            err.to_string(),
            "HTTP error: socket GET /info returned HTTP 500"
        );
        let pinned = UnixSocketHttpClient::new(&sock, Some("1.0".to_string()));
        let err = collect_container_stats_once(&pinned, &builder)
            .await
            .err()
            .ok_or("expected a non-array error")?;
        assert_eq!(err.to_string(), "expected JSON array from /containers/json");

        stop.send(true)?;
        joined(server).await??;
        Ok(())
    }

    #[test]
    fn docker_json_and_podman_cri_log_parsers_recombine_and_derive_severity() -> TestResult {
        assert_eq!(
            extract_container_id_from_log_path(Path::new(
                "/var/lib/docker/containers/abcdef123456/abcdef123456-json.log"
            ))
            .as_deref(),
            Some("abcdef123456")
        );
        assert_eq!(
            extract_container_id_from_log_path(Path::new(
                "/var/lib/containers/storage/overlay-containers/fedcba654321/userdata/ctr.log"
            ))
            .as_deref(),
            Some("fedcba654321")
        );
        assert_eq!(
            extract_container_id_from_log_path(Path::new("/tmp/app.log")),
            None
        );
        assert!(is_self_container_log("abcdef1234567890", "abcdef123456"));
        assert!(!is_self_container_log("other123", "abcdef123456"));

        let l1 = parse_docker_json_log_line(
            r#"{"log":"TypeError: fail\n","stream":"stderr","time":"2026-04-10T12:00:00.123456789Z"}"#,
            "c1",
        )
        .ok_or("docker line 1")?;
        let l2 = parse_docker_json_log_line(
            r#"{"log":"    at app.js:42\n","stream":"stderr","time":"2026-04-10T12:00:00.124000000Z"}"#,
            "c1",
        )
        .ok_or("docker line 2")?;
        let otlp = build_container_otlp_logs(
            ContainerRuntime::Docker,
            "docker-host",
            "18.7.0",
            vec![l1, l2],
            1024 * 1024,
        );
        let r = otlp
            .pointer("/resourceLogs/0/scopeLogs/0/logRecords/0")
            .ok_or("docker record")?;
        assert_eq!(r["severityNumber"], 17);
        assert_eq!(
            r["body"]["stringValue"],
            "TypeError: fail\n    at app.js:42"
        );

        // Podman CRI partial + full line reassembly
        let p1 = parse_podman_cri_log_line(
            "2026-04-10T12:00:00.000000000Z stdout P [WARN] split ",
            "p1",
        )
        .ok_or("cri partial")?;
        let p2 =
            parse_podman_cri_log_line("2026-04-10T12:00:00.001000000Z stdout F message here", "p1")
                .ok_or("cri final")?;
        let otlp = build_container_otlp_logs(
            ContainerRuntime::Podman,
            "podman-host",
            "18.7.0",
            vec![p1, p2],
            1024 * 1024,
        );
        let r = otlp
            .pointer("/resourceLogs/0/scopeLogs/0/logRecords/0")
            .ok_or("podman record")?;
        assert_eq!(r["severityNumber"], 13);
        assert_eq!(r["body"]["stringValue"], "[WARN] split message here");
        Ok(())
    }

    #[test]
    fn log_parsers_fall_back_to_now_and_reject_unknown_streams_and_tags() -> TestResult {
        // 2025-01-01T00:00:00Z: any "now" fallback lands after it.
        let floor = 1_735_689_600_000_000_000_i64;
        let docker = parse_docker_json_log_line(
            r#"{"log":"hi\n","stream":"stdout","time":"yesterday"}"#,
            "c1",
        )
        .ok_or("docker line")?;
        assert!(docker.timestamp_nanos.parse::<i64>()? > floor);
        let cri = parse_podman_cri_log_line("yesterday stderr F boom", "c1").ok_or("cri line")?;
        assert!(cri.timestamp_nanos.parse::<i64>()? > floor);
        assert_eq!(cri.stream, LogStreamKind::Stderr);
        assert_eq!(
            parse_podman_cri_log_line("2026-01-01T00:00:00Z stdlog F hi", "c1"),
            None
        );
        assert_eq!(
            parse_podman_cri_log_line("2026-01-01T00:00:00Z stdout X hi", "c1"),
            None
        );
        let empty =
            parse_podman_cri_log_line("2026-01-01T00:00:00Z stdout F", "c1").ok_or("bare F")?;
        assert_eq!(empty.body, "");
        assert!(!empty.is_partial);
        Ok(())
    }

    #[test]
    fn cri_partials_past_the_size_cap_are_dropped() -> TestResult {
        let part = parse_podman_cri_log_line("2026-01-01T00:00:00Z stdout P aaaa", "c1")
            .ok_or("partial")?;
        let tail =
            parse_podman_cri_log_line("2026-01-01T00:00:01Z stdout F bbbb", "c1").ok_or("final")?;
        let otlp =
            build_container_otlp_logs(ContainerRuntime::Podman, "h", "1.0", vec![part, tail], 6);
        let records = otlp
            .pointer("/resourceLogs/0/scopeLogs/0/logRecords")
            .and_then(Value::as_array)
            .ok_or("records")?;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["body"]["stringValue"], "aaaa");
        Ok(())
    }

    #[test]
    fn container_log_records_mark_inferred_severity_only_when_unparsed() -> TestResult {
        let lines = vec![
            parse_docker_json_log_line(
                r#"{"log":"2026-11-26 03:59:26.552 UTC [77] DETAIL:  Key (id)=(1) already exists.\n","stream":"stderr","time":"2026-04-10T12:00:00.000000000Z"}"#,
                "pg1",
            )
            .ok_or("pg detail")?,
            parse_docker_json_log_line(
                r#"{"log":"2026-11-26 03:59:26.495 UTC [73] LOG:  database system is ready to accept connections\n","stream":"stderr","time":"2026-04-10T12:00:01.000000000Z"}"#,
                "pg1",
            )
            .ok_or("pg log")?,
            parse_docker_json_log_line(
                r#"{"log":"TypeError: cannot read property id of undefined\n","stream":"stderr","time":"2026-04-10T12:00:02.000000000Z"}"#,
                "pg1",
            )
            .ok_or("node crash")?,
            parse_docker_json_log_line(
                r#"{"log":"    at handle (/app/index.js:12:5)\n","stream":"stderr","time":"2026-04-10T12:00:02.000000001Z"}"#,
                "pg1",
            )
            .ok_or("node frame")?,
            parse_docker_json_log_line(
                r#"{"log":"Server listening on port 8080\n","stream":"stdout","time":"2026-04-10T12:00:03.000000000Z"}"#,
                "pg1",
            )
            .ok_or("stdout plain")?,
        ];

        let otlp = build_container_otlp_logs(
            ContainerRuntime::Docker,
            "compose-host",
            "18.7.0",
            lines,
            1024 * 1024,
        );
        let records = otlp
            .pointer("/resourceLogs/0/scopeLogs/0/logRecords")
            .and_then(Value::as_array)
            .ok_or("log records")?;
        assert_eq!(records.len(), 4);

        let has_inferred = |rec: &Value| {
            rec.get("attributes")
                .and_then(Value::as_array)
                .is_some_and(|attrs| {
                    attrs.iter().any(|a| {
                        a.get("key").and_then(Value::as_str) == Some(SEVERITY_INFERRED_ATTR)
                            && a.pointer("/value/boolValue").and_then(Value::as_bool) == Some(true)
                    })
                })
        };

        // 0: Postgres DETAIL on stderr -> Unspecified (0) + inferred=true
        assert_eq!(records[0]["severityNumber"], 0);
        assert_eq!(records[0]["severityText"], "");
        assert!(has_inferred(&records[0]));

        // 1: Postgres LOG on stderr -> Information (9) + explicitly parsed (no inferred attr)
        assert_eq!(records[1]["severityNumber"], 9);
        assert!(!has_inferred(&records[1]));

        // 2: Real Node TypeError stack trace on stderr -> Error (17) + explicitly parsed
        assert_eq!(records[2]["severityNumber"], 17);
        assert!(!has_inferred(&records[2]));

        // 3: Plain stdout prose -> Information (9) + inferred=true
        assert_eq!(records[3]["severityNumber"], 9);
        assert!(has_inferred(&records[3]));
        Ok(())
    }

    #[test]
    fn swarm_snapshot_and_state_gauges_cover_nodes_services_tasks_and_skip_jobs() -> TestResult {
        let now = Utc::now();
        let nodes = vec![
            json!({
                "ID": "n1",
                "Description": {"Hostname": "mgr-1", "Engine": {"EngineVersion": "27.0"}, "Resources": {"NanoCPUs": 4000000000u64, "MemoryBytes": 8000000000u64}},
                "Status": {"State": "ready", "Addr": "10.0.0.1"},
                "Spec": {"Availability": "active", "Role": "manager"},
                "ManagerStatus": {"Leader": true, "Reachability": "reachable"}
            }),
            json!({
                "ID": "n2",
                "Description": {"Hostname": "wrk-1"},
                "Status": {"State": "down"},
                "Spec": {"Availability": "active", "Role": "worker"}
            }),
        ];
        let services = vec![
            json!({
                "ID": "s1",
                "Spec": {
                    "Name": "shop_web",
                    "Mode": {"Replicated": {"Replicas": 3}},
                    "Labels": {"com.docker.stack.namespace": "shop"},
                    "TaskTemplate": {"ContainerSpec": {"Image": "nginx:1.27@sha256:deadbeef"}}
                },
                "ServiceStatus": {"RunningTasks": 2, "DesiredTasks": 3}
            }),
            json!({
                "ID": "s2",
                "Spec": {
                    "Name": "db_migrate",
                    "Mode": {"ReplicatedJob": {"TotalCompletions": 1}},
                    "TaskTemplate": {"ContainerSpec": {"Image": "migrate:1"}}
                }
            }),
        ];
        let tasks = vec![
            json!({
                "ID": "t1",
                "ServiceID": "s1",
                "NodeID": "n1",
                "Slot": 1,
                "DesiredState": "running",
                "Status": {"State": "running", "Timestamp": now.to_rfc3339(), "ContainerStatus": {"ContainerID": "cid1"}},
                "Spec": {"ContainerSpec": {"Image": "nginx:1.27@sha256:deadbeef"}}
            }),
            json!({
                "ID": "t2",
                "ServiceID": "s1",
                "NodeID": "n2",
                "Slot": 2,
                "DesiredState": "shutdown",
                "Status": {"State": "failed", "Err": "OOMKilled", "Timestamp": now.to_rfc3339(), "ContainerStatus": {"ExitCode": 137}},
                "Spec": {"ContainerSpec": {"Image": "nginx:1.27"}}
            }),
        ];
        let networks = vec![
            json!({"Id": "net1", "Name": "ingress", "Driver": "overlay", "Scope": "swarm"}),
            json!({"Id": "net2", "Name": "bridge", "Driver": "bridge", "Scope": "local"}),
        ];
        let secrets = vec![json!({"ID": "sec1", "Spec": {"Name": "db_pass"}})];
        let configs = vec![json!({"ID": "cfg1", "Spec": {"Name": "nginx_conf"}})];
        let volumes = vec![
            json!({"Name": "data", "Driver": "local", "Scope": "local", "Mountpoint": "/var/lib/docker/volumes/data"}),
        ];

        let snap = build_swarm_inventory_snapshot(SwarmInventoryInput {
            nodes: &nodes,
            services: &services,
            tasks: &tasks,
            networks: &networks,
            secrets: &secrets,
            configs: &configs,
            volumes: &volumes,
            node_hostname: "mgr-1",
            now_utc: now,
            failed_task_window_secs: 3600,
        });
        let kinds: Vec<&str> = snap
            .iter()
            .filter_map(|v| v["oneuptime.dockerswarm.kind"].as_str())
            .collect();
        assert!(kinds.contains(&"Snapshot"));
        assert!(kinds.contains(&"Node"));
        assert!(kinds.contains(&"Service"));
        assert!(kinds.contains(&"Stack"));
        assert!(kinds.contains(&"Task"));
        assert!(kinds.contains(&"Network"));
        assert!(kinds.contains(&"Secret"));
        assert!(kinds.contains(&"Config"));
        assert!(kinds.contains(&"Volume"));

        let metrics = build_swarm_state_metrics("prod-swarm", &nodes, &services, now);
        let arr = metrics["resourceMetrics"]
            .as_array()
            .ok_or("resourceMetrics")?;
        // 2 nodes + 1 replicated service (ReplicatedJob skipped!)
        assert_eq!(arr.len(), 3);
        Ok(())
    }

    #[test]
    fn swarm_snapshot_keeps_the_latest_recent_failure_and_task_exit_codes() -> TestResult {
        let now = DateTime::parse_from_rfc3339("2026-01-01T00:10:00Z")?.with_timezone(&Utc);
        let services = [
            json!({"ID": "s1", "Spec": {"Name": "api", "Mode": {"Replicated": {"Replicas": 1}}}}),
            json!({"Spec": {"Name": "id-less"}}),
        ];
        let tasks = [
            json!({"ID": "t-late", "ServiceID": "s1", "Status": {"State": "failed", "Err": "second", "Timestamp": "2026-01-01T00:09:00Z"}}),
            json!({"ID": "t-early", "ServiceID": "s1", "Status": {"State": "rejected", "Err": "first", "Timestamp": "2026-01-01T00:05:00Z"}}),
            json!({"ID": "t-stale", "ServiceID": "s1", "Status": {"State": "failed", "Err": "ancient", "Timestamp": "2025-12-31T00:00:00Z"}}),
            json!({"ID": "t-run", "ServiceID": "s1", "NodeID": "n1", "Slot": 1, "DesiredState": "running", "Status": {"State": "running", "ContainerStatus": {"ExitCode": 0}}}),
        ];
        let snap = build_swarm_inventory_snapshot(SwarmInventoryInput {
            nodes: &[],
            services: &services,
            tasks: &tasks,
            networks: &[],
            secrets: &[],
            configs: &[],
            volumes: &[],
            node_hostname: "mgr",
            now_utc: now,
            failed_task_window_secs: 3600,
        });
        let data_of = |kind: &str, id: &str| {
            snap.iter()
                .find(|l| l["oneuptime.dockerswarm.kind"] == kind && l["data"]["ID"] == id)
                .map(|l| l["data"].clone())
        };
        // The stale failure is outside the window; the newest of the other two wins.
        let api = data_of("Service", "s1").ok_or("api service")?;
        assert_eq!(api["RecentFailedTasks"], "2");
        assert_eq!(api["LastTaskError"], "second");
        assert_eq!(api["LastTaskState"], "failed");
        let task = data_of("Task", "t-run").ok_or("running task")?;
        assert_eq!(task["ExitCode"], "0");
        assert_eq!(task["Service"], "api");
        Ok(())
    }

    #[tokio::test]
    async fn unix_socket_client_and_collectors_work_over_real_unix_socket() -> TestResult {
        let dir = tempdir()?;
        let sock_path = dir.path().join("docker.sock");
        let (stop, stopped) = watch::channel(false);
        let server = spawn_unix_fake(UnixListener::bind(&sock_path)?, stopped, docker_api);

        let client = UnixSocketHttpClient::new(&sock_path, None);
        assert_eq!(
            client.negotiate_api_version().await?.as_deref(),
            Some("1.45")
        );
        let err = client
            .get_json("/info")
            .await
            .err()
            .ok_or("expected HTTP 404")?;
        assert_eq!(
            err.to_string(),
            "HTTP error: socket GET /info returned HTTP 404"
        );
        let versioned = UnixSocketHttpClient::new(&sock_path, Some("v1.44".to_string()));
        assert_eq!(versioned.format_path("/_ping"), "/v1.44/_ping");

        // Mock OTLP collector endpoint
        let otlp_hits = Arc::new(Mutex::new(0usize));
        let hits_clone = otlp_hits.clone();
        let app = Router::new().route(
            "/otlp/v1/metrics",
            post(move || {
                let h = hits_clone.clone();
                async move {
                    *h.lock() += 1;
                    axum::http::StatusCode::OK
                }
            }),
        );
        let base_url = format!("http://{}", serve(app).await?);

        let mut env = EnvSource::new();
        env.set("DOCKER_SOCKET_PATH", sock_path.to_string_lossy());
        env.set("DOCKER_INVENTORY_SOCKET", sock_path.to_string_lossy());
        env.set("ONEUPTIME_URL", &base_url);
        let env = Arc::new(env);
        let cfg = Arc::new(AgentRuntimeConfig::from_env(
            vec![CollectorKind::Docker, CollectorKind::DockerSwarm],
            &env,
        )?);
        let otlp = Arc::new(OtlpExporter::new(OtlpExporterConfig::new(
            &base_url, "tok",
        ))?);
        let ctx = CollectorContext {
            config: cfg,
            env,
            otlp,
            health: Arc::new(HealthState::new("test")),
            http: build_http_client(None, Duration::from_secs(5), true)?,
        };

        let (tx, rx) = watch::channel(false);
        let docker_col = ContainerCollector::docker().with_interval(Duration::from_millis(40));
        let swarm_col = DockerSwarmCollector::new().with_interval(Duration::from_millis(40));
        let h1 = tokio::spawn({
            let c = ctx.clone();
            let r = rx.clone();
            async move { docker_col.run(c, r).await }
        });
        let h2 = tokio::spawn(async move { swarm_col.run(ctx, rx).await });

        for _ in 0..40 {
            if *otlp_hits.lock() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let _ = tx.send(true);
        joined(h1).await??;
        joined(h2).await??;
        assert!(*otlp_hits.lock() >= 2);
        stop.send(true)?;
        joined(server).await??;
        Ok(())
    }

    #[tokio::test]
    async fn container_http1_errors_podman_collector_and_swarm_default() -> TestResult {
        // HTTP/1.1 parser & chunked decoder error paths
        assert!(parse_http1_response(b"no-crlf", false).is_err());
        assert!(parse_http1_response(b"HTTP/1.1 abc OK\r\n\r\n", false).is_err());
        assert!(parse_http1_response(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nZZZZ\r\nhello\r\n0\r\n\r\n",
            false
        )
        .is_err());
        assert!(parse_http1_response(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n10\r\nshort",
            false
        )
        .is_err());
        let ok_chunked = parse_http1_response(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;ext=1\r\nhello\r\n0\r\n\r\n",
            false,
        )?;
        assert_eq!(ok_chunked.body, b"hello");

        // Podman collector & DockerSwarmCollector::default()
        let podman = ContainerCollector::podman().with_interval(Duration::from_millis(20));
        assert_eq!(podman.name(), "podman");
        assert_eq!(DockerSwarmCollector::default().name(), "docker-swarm");

        let mut env = EnvSource::new();
        env.set("PODMAN_SOCKET_PATH", "/nonexistent-oneuptime-podman.sock");
        let env = Arc::new(env);
        let cfg = Arc::new(AgentRuntimeConfig::from_env(
            vec![CollectorKind::Podman],
            &env,
        )?);
        let ctx = CollectorContext {
            config: cfg,
            env,
            otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(
                "http://127.0.0.1:1",
                "tok",
            ))?),
            health: Arc::new(HealthState::new("test")),
            http: build_http_client(None, Duration::from_secs(2), true)?,
        };
        let (tx, rx) = watch::channel(false);
        let h = tokio::spawn(async move { podman.run(ctx, rx).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        let _ = tx.send(true);
        joined(h).await??;

        // Exercise CRI log partial joining + dangling flush, malformed json/cri lines,
        // and Swarm global / global-job / manager reachability branches
        assert!(parse_docker_json_log_line("not-json", "c1").is_none());
        assert!(parse_podman_cri_log_line("badline", "c1").is_none());
        assert!(parse_podman_cri_log_line("2026-01-01T00:00:00Z stdout", "c1").is_none());
        let p1 = parse_podman_cri_log_line("2026-01-01T00:00:00Z stdout P hello ", "c1");
        let p2 = parse_podman_cri_log_line("2026-01-01T00:00:00Z stdout P world", "c1");
        let p3 = parse_podman_cri_log_line("2026-01-01T00:00:01Z stderr F ERROR bang", "c2");
        let p4 = parse_podman_cri_log_line("2026-01-01T00:00:02Z stdout F INFO ok", "c2");
        let lines: Vec<ParsedContainerLogLine> = [p1, p2, p3, p4].into_iter().flatten().collect();
        let otlp_logs =
            build_container_otlp_logs(ContainerRuntime::Podman, "p-host", "1.0", lines, 1_048_576);
        assert!(otlp_logs.to_string().contains("hello world"));

        let snap = build_swarm_inventory_snapshot(SwarmInventoryInput {
            nodes: &[
                json!({"ID": "n1", "Spec": {"Role": "manager"}, "Status": {"State": "ready"}, "ManagerStatus": {"Leader": false, "Reachability": "reachable"}}),
                json!({"ID": "n2", "Spec": {"Role": "manager"}, "Status": {"State": "down"}, "ManagerStatus": {"Leader": false, "Reachability": "unreachable"}}),
                json!({"ID": "n3", "Spec": {"Role": "manager"}, "Status": {"State": "down"}, "ManagerStatus": {"Leader": false, "Reachability": "other"}}),
            ],
            services: &[
                json!({"ID": "s1", "Spec": {"Name": "agent", "Mode": {"Global": {}}}}),
                json!({"ID": "s2", "Spec": {"Name": "gjob", "Mode": {"GlobalJob": {}}}}),
                json!({"ID": "s3", "Spec": {"Name": "mystery", "Mode": {}}}),
            ],
            tasks: &[
                json!({"ID": "t1", "ServiceID": "s1", "NodeID": "n1", "DesiredState": "running", "Status": {"State": "running"}}),
            ],
            networks: &[],
            secrets: &[],
            configs: &[],
            volumes: &[],
            node_hostname: "sw-test",
            now_utc: Utc::now(),
            failed_task_window_secs: 3600,
        });
        assert!(snap.len() >= 4);
        let gauges = build_swarm_state_metrics(
            "sw-test",
            &[json!({"ID": "n1", "Status": {"State": "ready"}})],
            &[json!({"ID": "s1", "Spec": {"Name": "agent", "Mode": {"Global": {}}}})],
            Utc::now(),
        );
        assert!(gauges
            .to_string()
            .contains("docker.swarm.service.replicas.desired"));
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_http_client_caps_oversized_docker_socket_responses(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let sock_path = dir.path().join("docker.sock");
        let listener = tokio::net::UnixListener::bind(&sock_path)?;

        let server = tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut req_buf = [0u8; 1024];
            let _ = stream.read(&mut req_buf).await;
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                MAX_DOCKER_HTTP_RESPONSE_BYTES + 65_536
            );
            let _ = stream.write_all(header.as_bytes()).await;
            let chunk = vec![b'x'; 65_536];
            let mut written = 0usize;
            while written <= MAX_DOCKER_HTTP_RESPONSE_BYTES + 65_536 {
                if stream.write_all(&chunk).await.is_err() {
                    break;
                }
                written += chunk.len();
            }
            let _ = stream.shutdown().await;
        });

        let client =
            UnixSocketHttpClient::new(&sock_path, None).with_timeout(Duration::from_secs(5));
        let err = client
            .request("GET", "/containers/json")
            .await
            .err()
            .ok_or("expected oversized docker socket response to fail")?;
        let msg = err.to_string();
        assert!(
            msg.contains("docker socket response exceeded"),
            "unexpected error: {msg}"
        );
        server.abort();
        Ok(())
    }
}
