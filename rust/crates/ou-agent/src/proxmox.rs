//! Native Proxmox VE collector replacing `agents/ProxmoxAgent`.
//!
//! - Proxmox VE REST API client (`Authorization: PVEAPIToken=<id>=<secret>`)
//! - Quorum failover probing `/api2/json/cluster/status` across `PVE_HOST` and `PVE_NODES`
//!   (falls back to `/api2/json/version` when no API token is configured)
//! - Collects `/api2/json/cluster/resources` into node, guest (qemu/lxc), and storage
//!   OTLP metrics (`pve_up`, `pve_cpu_usage_ratio`, `pve_memory_*`, `pve_disk_*`, `pve_*_info`)
//! - Exact `transform_pve_identity` (`pve.scope`, `pve.type`, `pve.id`) while stripping
//!   `service.name` and `service.instance.id` from resource attributes!

pub(crate) mod api_settings;

use crate::config::ConfigError;
use crate::framework::{
    agent_http_builder_trusting, AgentError, AgentResult, Collector, CollectorContext,
};
use crate::trust::{agent_roots, agent_roots_and, told};
use api_settings::port_setting;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_config::EnvSource;
use ou_http_kit::CertificateCheck;
use reqwest::{Client, Method};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::watch;
use tracing::{info, warn};

/// Default Proxmox VE API port.
pub const DEFAULT_PVE_PORT: u16 = 8006;

/// Parsed Proxmox API endpoint candidate list (`PVE_HOST` followed by `PVE_NODES`).
pub fn parse_pve_candidates(pve_host: Option<&str>, pve_nodes: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_unique = |raw: &str| {
        let cleaned = raw.trim().trim_matches(['"', '\'']).trim();
        if cleaned.is_empty() {
            return;
        }
        if !out.iter().any(|existing: &String| existing == cleaned) {
            out.push(cleaned.to_string());
        }
    };
    if let Some(h) = pve_host {
        push_unique(h);
    }
    if let Some(nodes) = pve_nodes {
        let inner = nodes.trim().trim_start_matches('[').trim_end_matches(']');
        for item in inner.split(',') {
            push_unique(item);
        }
    }
    out
}

/// Normalizes a candidate host/address into `https://host:port` (or preserves explicit `http://`/`https://`).
pub fn format_pve_base_url(candidate: &str) -> String {
    pve_base_url(candidate, None)
}

/// Where a candidate's API is. An address that names no port takes `PVE_PORT`'s (`port`). When
/// that is not set, one with its scheme is called as it is written, and any other on Proxmox
/// VE's own port.
fn pve_base_url(candidate: &str, port: Option<u16>) -> String {
    let address = candidate.trim().trim_end_matches('/');
    // What follows the brackets of an IPv6 address, or the whole of another one.
    let names_port = |host: &str| {
        let end = host.rsplit_once(']').map_or(host, |(_, end)| end);
        end.contains(':')
    };
    if address.starts_with("http://") || address.starts_with("https://") {
        let (scheme, rest) = address.split_once("://").unwrap_or_default();
        let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        return match port {
            Some(port) if !names_port(host) => format!("{scheme}://{host}:{port}{path}"),
            _ => address.to_string(),
        };
    }
    let port = port.unwrap_or(DEFAULT_PVE_PORT);
    if !address.starts_with('[') && address.matches(':').count() >= 2 {
        // Bare IPv6 address
        format!("https://[{address}]:{port}")
    } else if names_port(address) {
        format!("https://{address}")
    } else {
        format!("https://{address}:{port}")
    }
}

/// Quorum evaluation level for a single Proxmox candidate node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PveProbeLevel {
    /// Unreachable or TLS error.
    Unreachable,
    /// Answered HTTP, but non-quorate or returned error status.
    Fallback,
    /// Healthy and part of the quorate cluster (or standalone node).
    Quorate,
}

/// Inspects a `/api2/json/cluster/status` JSON payload and determines whether
/// the answering node is quorate (or standalone, with no `type: "cluster"` item).
pub fn is_cluster_status_quorate(payload: &Value) -> bool {
    let Some(items) = payload.get("data").and_then(Value::as_array) else {
        return true;
    };
    let mut saw_cluster_row = false;
    for item in items {
        if item.get("type").and_then(Value::as_str) == Some("cluster") {
            saw_cluster_row = true;
            let q = item.get("quorate");
            let is_q = q.and_then(Value::as_u64) == Some(1)
                || q.and_then(Value::as_str) == Some("1")
                || q.and_then(Value::as_bool) == Some(true);
            if is_q {
                return true;
            }
        }
    }
    !saw_cluster_row
}

/// Derived Proxmox identity attributes mirroring `transform/pve-identity` in
/// `agents/ProxmoxAgent/otel-collector-config.yaml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PveIdentityAttributes {
    /// `node` | `guest` | `storage` | `cluster`.
    pub scope: Option<&'static str>,
    /// `node` | `qemu` | `lxc` | `storage` (`None` for `cluster/*`).
    pub pve_type: Option<&'static str>,
    /// Everything after the first `/` of `id`.
    pub pve_id: Option<String>,
}

/// Splits a Proxmox datapoint `id` (`node/pve1`, `qemu/100`, `lxc/101`, `storage/pve1/local`, `cluster/main`)
/// into equality-filterable `pve.scope`, `pve.type`, and `pve.id` attributes.
pub fn derive_pve_identity(id: &str) -> PveIdentityAttributes {
    let (scope, pve_type) = if id.starts_with("node/") {
        (Some("node"), Some("node"))
    } else if id.starts_with("qemu/") {
        (Some("guest"), Some("qemu"))
    } else if id.starts_with("lxc/") {
        (Some("guest"), Some("lxc"))
    } else if id.starts_with("storage/") {
        (Some("storage"), Some("storage"))
    } else if id.starts_with("cluster/") {
        (Some("cluster"), None)
    } else {
        (None, None)
    };
    let pve_id = id.split_once('/').map(|(_, rest)| rest.to_string());
    PveIdentityAttributes {
        scope,
        pve_type,
        pve_id,
    }
}

/// Configuration for [`ProxmoxClient`].
#[derive(Clone)]
pub struct ProxmoxClientConfig {
    /// Candidate node host/URLs in failover priority order (`PVE_HOST`, then `PVE_NODES`).
    pub candidates: Vec<String>,
    /// Optional `PVE_API_TOKEN_ID` (e.g., `monitoring@pve!oneuptime`).
    pub token_id: Option<String>,
    /// Optional `PVE_API_TOKEN_SECRET`.
    pub token_secret: Option<String>,
    /// Whether to verify Proxmox TLS certificates (`PVE_VERIFY_SSL`, default `false`).
    pub verify_tls: bool,
    /// Per-request timeout.
    pub timeout: Duration,
}

impl std::fmt::Debug for ProxmoxClientConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxmoxClientConfig")
            .field("candidates", &self.candidates)
            .field("token_id", &self.token_id)
            .field(
                "token_secret",
                &self.token_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("verify_tls", &self.verify_tls)
            .field("timeout", &self.timeout)
            .finish()
    }
}

/// Native Proxmox VE REST API client with quorum-aware failover.
#[derive(Debug, Clone)]
pub struct ProxmoxClient {
    config: ProxmoxClientConfig,
    http: Client,
}

impl ProxmoxClient {
    /// Constructs a new `ProxmoxClient`, optionally trusting a custom PEM CA bundle (`PVE_CA_FILE`).
    pub fn new(config: ProxmoxClientConfig, ca_file: Option<&str>) -> AgentResult<Self> {
        let ca_file = ca_file.map(str::trim).filter(|path| !path.is_empty());
        let roots = match ca_file {
            Some(ca_path) => {
                let pem = fs::read(ca_path).map_err(|e| {
                    AgentError::Other(format!("failed to read PVE_CA_FILE '{ca_path}': {e}"))
                })?;
                agent_roots_and(&pem).map_err(|e| {
                    AgentError::Http(format!("invalid PVE_CA_FILE '{ca_path}': {e}"))
                })?
            }
            None => agent_roots(),
        };
        // Whoever names a CA file has certificates checked.
        let check = match ca_file.is_some() || config.verify_tls {
            true => CertificateCheck::Required,
            false => CertificateCheck::Skipped,
        };
        let http = agent_http_builder_trusting(check, &roots)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(config.timeout)
            .build()
            .map_err(std::io::Error::other)?;
        Ok(Self { config, http })
    }

    fn auth_header(&self) -> Option<String> {
        let id = self
            .config
            .token_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        let sec = self
            .config
            .token_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        Some(format!("PVEAPIToken={id}={sec}"))
    }

    /// Probes one candidate node via `/api2/json/cluster/status` (with token) or
    /// `/api2/json/version` (without token).
    pub async fn probe_candidate(&self, candidate: &str) -> PveProbeLevel {
        let base = format_pve_base_url(candidate);
        let auth = self.auth_header();
        let url = if auth.is_some() {
            format!("{base}/api2/json/cluster/status")
        } else {
            format!("{base}/api2/json/version")
        };
        let mut req = self.http.get(&url).header("Accept", "application/json");
        if let Some(ref hdr) = auth {
            req = req.header("Authorization", hdr);
        }
        let Ok(resp) = req.send().await else {
            return PveProbeLevel::Unreachable;
        };
        let status = resp.status().as_u16();
        match status {
            200 => {
                if auth.is_none() {
                    return PveProbeLevel::Quorate;
                }
                match resp.json::<Value>().await {
                    Ok(v) if is_cluster_status_quorate(&v) => PveProbeLevel::Quorate,
                    _ => PveProbeLevel::Fallback,
                }
            }
            401 if auth.is_none() => PveProbeLevel::Quorate,
            100..=599 => PveProbeLevel::Fallback,
            _ => PveProbeLevel::Unreachable,
        }
    }

    /// Picks the best Proxmox node in candidate order:
    /// 1. First quorate node;
    /// 2. Else first responding fallback node;
    /// 3. Else `previous` if set, otherwise first candidate.
    pub async fn select_quorate_node(&self, previous: Option<&str>) -> Option<String> {
        let mut fallback: Option<String> = None;
        for candidate in &self.config.candidates {
            match self.probe_candidate(candidate).await {
                PveProbeLevel::Quorate => return Some(candidate.clone()),
                PveProbeLevel::Fallback if fallback.is_none() => {
                    fallback = Some(candidate.clone());
                }
                _ => {}
            }
        }
        fallback
            .or_else(|| previous.map(ToString::to_string))
            .or_else(|| self.config.candidates.first().cloned())
    }

    /// Issues an authenticated GET request against `/api2/json<path>` on `candidate`.
    pub async fn get_api_json(&self, candidate: &str, api_path: &str) -> AgentResult<Value> {
        self.request_api_json(Method::GET, candidate, api_path, None)
            .await
    }

    /// Issues an authenticated REST API call (`GET`, `POST`, `PUT`, `DELETE`) against
    /// `/api2/json<path>` on `candidate`, optionally sending form-encoded parameters.
    pub async fn request_api_json(
        &self,
        method: Method,
        candidate: &str,
        api_path: &str,
        form_params: Option<&[(String, String)]>,
    ) -> AgentResult<Value> {
        let base = format_pve_base_url(candidate);
        let path = if api_path.starts_with('/') {
            api_path.to_string()
        } else {
            format!("/{api_path}")
        };
        let url = format!("{base}/api2/json{path}");
        let mut req = self
            .http
            .request(method.clone(), &url)
            .header("Accept", "application/json");
        if let Some(hdr) = self.auth_header() {
            req = req.header("Authorization", hdr);
        }
        if let Some(params) = form_params {
            if !params.is_empty() {
                req = req.form(params);
            }
        }
        let resp = req.send().await.map_err(|e| {
            AgentError::Http(format!("Proxmox {method} {path} failed: {}", told(&e)))
        })?;
        let status = resp.status();
        if status.is_redirection() {
            return Err(AgentError::Http(format!(
                "Proxmox {method} {path} returned HTTP {} redirect (redirects are not followed)",
                status.as_u16()
            )));
        }
        if !status.is_success() {
            let body_snippet: String = resp
                .text()
                .await
                .unwrap_or_default()
                .chars()
                .take(200)
                .collect();
            return Err(AgentError::Http(format!(
                "Proxmox {method} {path} returned HTTP {}: {body_snippet}",
                status.as_u16()
            )));
        }
        let parsed: Value = resp
            .json()
            .await
            .map_err(|e| AgentError::Http(format!("Proxmox JSON parse error: {e}")))?;
        Ok(parsed)
    }
}

/// Entry from `GET /api2/json/cluster/resources`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProxmoxResource {
    /// Resource identifier (e.g., `"node/pve1"`, `"qemu/100"`, `"storage/pve1/local"`).
    #[serde(default)]
    pub id: String,
    /// Resource type (`"node"`, `"qemu"`, `"lxc"`, `"storage"`, `"sdn"`, ...).
    #[serde(rename = "type", default)]
    pub resource_type: String,
    /// Proxmox node name.
    #[serde(default)]
    pub node: String,
    /// Display name (guest name or storage name).
    #[serde(default)]
    pub name: String,
    /// Status (`"online"`, `"running"`, `"stopped"`, `"available"`).
    #[serde(default)]
    pub status: String,
    /// Guest VMID when `qemu` or `lxc`.
    pub vmid: Option<u64>,
    /// Template flag (`1` for templates).
    pub template: Option<u64>,
    /// CPU ratio (0..1).
    pub cpu: Option<f64>,
    /// Max CPU cores.
    pub maxcpu: Option<f64>,
    /// Memory used bytes.
    pub mem: Option<f64>,
    /// Total memory bytes.
    pub maxmem: Option<f64>,
    /// Disk used bytes.
    pub disk: Option<f64>,
    /// Disk size bytes.
    pub maxdisk: Option<f64>,
    /// Uptime seconds.
    pub uptime: Option<f64>,
    /// Storage name.
    #[serde(default)]
    pub storage: String,
    /// Storage plugin type.
    #[serde(default)]
    pub plugintype: String,
    /// High-availability state.
    #[serde(default)]
    pub hastate: String,
}

/// Transforms `/api2/json/cluster/resources` into an OTLP JSON metrics payload,
/// stamping `pve.scope`/`pve.type`/`pve.id` on every datapoint and ensuring
/// `service.name` & `service.instance.id` are absent from resource attributes.
pub fn build_proxmox_otlp_metrics(
    cluster_name: &str,
    agent_version: &str,
    resources: &[ProxmoxResource],
    now_utc: DateTime<Utc>,
) -> Value {
    let time_nano = format!("{}000000000", now_utc.timestamp().max(0));
    let mut up_points = Vec::new();
    let mut cpu_points = Vec::new();
    let mut cpu_limit_points = Vec::new();
    let mut mem_used_points = Vec::new();
    let mut mem_size_points = Vec::new();
    let mut disk_used_points = Vec::new();
    let mut disk_size_points = Vec::new();
    let mut uptime_points = Vec::new();
    let mut node_info_points = Vec::new();
    let mut guest_info_points = Vec::new();
    let mut storage_info_points = Vec::new();

    for r in resources {
        if r.id.is_empty() {
            continue;
        }
        let base_attrs = pve_datapoint_attributes(&r.id, &r.node);
        let is_up = matches!(r.status.as_str(), "online" | "running" | "available");
        up_points.push(dp(&time_nano, if is_up { 1.0 } else { 0.0 }, &base_attrs));

        if let Some(cpu) = r.cpu {
            cpu_points.push(dp(&time_nano, cpu, &base_attrs));
        }
        if let Some(maxcpu) = r.maxcpu {
            cpu_limit_points.push(dp(&time_nano, maxcpu, &base_attrs));
        }
        if let Some(mem) = r.mem {
            mem_used_points.push(dp(&time_nano, mem, &base_attrs));
        }
        if let Some(maxmem) = r.maxmem {
            mem_size_points.push(dp(&time_nano, maxmem, &base_attrs));
        }
        if let Some(disk) = r.disk {
            disk_used_points.push(dp(&time_nano, disk, &base_attrs));
        }
        if let Some(maxdisk) = r.maxdisk {
            disk_size_points.push(dp(&time_nano, maxdisk, &base_attrs));
        }
        if let Some(uptime) = r.uptime {
            uptime_points.push(dp(&time_nano, uptime, &base_attrs));
        }

        match r.resource_type.as_str() {
            "node" => {
                let mut attrs = base_attrs.clone();
                attrs.insert("name".to_string(), r.node.clone());
                node_info_points.push(dp(&time_nano, 1.0, &attrs));
            }
            "qemu" | "lxc" => {
                let mut attrs = base_attrs.clone();
                attrs.insert("name".to_string(), r.name.clone());
                attrs.insert("type".to_string(), r.resource_type.clone());
                attrs.insert(
                    "template".to_string(),
                    if r.template == Some(1) { "1" } else { "0" }.to_string(),
                );
                if !r.hastate.is_empty() {
                    attrs.insert("hastate".to_string(), r.hastate.clone());
                }
                guest_info_points.push(dp(&time_nano, 1.0, &attrs));
            }
            "storage" => {
                let mut attrs = base_attrs.clone();
                attrs.insert("storage".to_string(), r.storage.clone());
                if !r.plugintype.is_empty() {
                    attrs.insert("plugintype".to_string(), r.plugintype.clone());
                }
                storage_info_points.push(dp(&time_nano, 1.0, &attrs));
            }
            _ => {}
        }
    }

    let mut metrics = Vec::new();
    push_gauge_if_nonempty(&mut metrics, "pve_up", "1", up_points);
    push_gauge_if_nonempty(&mut metrics, "pve_cpu_usage_ratio", "1", cpu_points);
    push_gauge_if_nonempty(&mut metrics, "pve_cpu_usage_limit", "1", cpu_limit_points);
    push_gauge_if_nonempty(
        &mut metrics,
        "pve_memory_usage_bytes",
        "By",
        mem_used_points,
    );
    push_gauge_if_nonempty(&mut metrics, "pve_memory_size_bytes", "By", mem_size_points);
    push_gauge_if_nonempty(&mut metrics, "pve_disk_usage_bytes", "By", disk_used_points);
    push_gauge_if_nonempty(&mut metrics, "pve_disk_size_bytes", "By", disk_size_points);
    push_gauge_if_nonempty(&mut metrics, "pve_uptime_seconds", "s", uptime_points);
    push_gauge_if_nonempty(&mut metrics, "pve_node_info", "1", node_info_points);
    push_gauge_if_nonempty(&mut metrics, "pve_guest_info", "1", guest_info_points);
    push_gauge_if_nonempty(&mut metrics, "pve_storage_info", "1", storage_info_points);

    // Strip `service.name` & `service.instance.id`: only stamp `proxmox.cluster.name` and agent version.
    let resource_attrs = strip_service_resource_attrs(vec![
        ("proxmox.cluster.name", cluster_name),
        ("oneuptime.agent.version", agent_version),
    ]);

    json!({
        "resourceMetrics": [{
            "resource": { "attributes": resource_attrs },
            "scopeMetrics": [{
                "scope": { "name": "oneuptime.proxmox-agent" },
                "metrics": metrics,
            }]
        }]
    })
}

/// Removes `service.name` and `service.instance.id` from a resource attribute list
/// (so OneUptime routes Proxmox batches by `proxmox.cluster.name`, never a phantom Service).
pub fn strip_service_resource_attrs<'a>(
    attrs: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Vec<Value> {
    attrs
        .into_iter()
        .filter(|(k, _)| *k != "service.name" && *k != "service.instance.id")
        .map(|(k, v)| json!({ "key": k, "value": { "stringValue": v } }))
        .collect()
}

fn pve_datapoint_attributes(id: &str, node: &str) -> BTreeMap<String, String> {
    let mut attrs = BTreeMap::new();
    attrs.insert("id".to_string(), id.to_string());
    if !node.is_empty() {
        attrs.insert("node".to_string(), node.to_string());
    }
    let ident = derive_pve_identity(id);
    if let Some(scope) = ident.scope {
        attrs.insert("pve.scope".to_string(), scope.to_string());
    }
    if let Some(ty) = ident.pve_type {
        attrs.insert("pve.type".to_string(), ty.to_string());
    }
    if let Some(pid) = ident.pve_id {
        attrs.insert("pve.id".to_string(), pid);
    }
    attrs
}

fn dp(time_nano: &str, value: f64, attrs: &BTreeMap<String, String>) -> Value {
    let kv: Vec<Value> = attrs
        .iter()
        .map(|(k, v)| json!({ "key": k, "value": { "stringValue": v } }))
        .collect();
    json!({
        "timeUnixNano": time_nano,
        "asDouble": value,
        "attributes": kv,
    })
}

fn push_gauge_if_nonempty(metrics: &mut Vec<Value>, name: &str, unit: &str, points: Vec<Value>) {
    if !points.is_empty() {
        metrics.push(json!({
            "name": name,
            "unit": unit,
            "gauge": { "dataPoints": points }
        }));
    }
}

/// The port of the addresses that name none. A `PVE_PORT` that is no port does not stop the
/// collector, which did without this setting before: the log says so.
fn collector_port(env: &EnvSource) -> Option<u16> {
    port_setting(env).unwrap_or_else(|problem| {
        warn!("{problem} The Proxmox VE collector goes on with that default.");
        None
    })
}

/// The collector's way to the API, from the settings it shares with the AI agent.
fn collector_client(env: &EnvSource) -> AgentResult<ProxmoxClient> {
    let setting = |name: &str| env.get_non_empty(name);
    let named = parse_pve_candidates(
        setting("PVE_HOST").as_deref(),
        setting("PVE_NODES").as_deref(),
    );
    if named.is_empty() {
        let missing = "PVE_HOST or PVE_NODES".to_string();
        return Err(AgentError::Config(ConfigError::MissingRequired(missing)));
    }
    let port = collector_port(env);
    let check = api_settings::CertificateCheck::from_env(env);
    if check.is_on {
        let ca_file = check.ca_file.as_deref();
        info!(
            ca_file,
            "The Proxmox VE collector checks the certificate of the API"
        );
    }
    let config = ProxmoxClientConfig {
        candidates: named.iter().map(|name| pve_base_url(name, port)).collect(),
        token_id: setting("PVE_API_TOKEN_ID"),
        token_secret: setting("PVE_API_TOKEN_SECRET"),
        verify_tls: check.is_on,
        timeout: Duration::from_secs(10),
    };
    ProxmoxClient::new(config, check.ca_file.as_deref())
}

/// Native Proxmox VE collector (`--collector=proxmox`).
#[derive(Debug)]
pub struct ProxmoxCollector {
    interval: Duration,
}

impl Default for ProxmoxCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl ProxmoxCollector {
    /// Creates a `ProxmoxCollector` with the standard 30-second scrape interval.
    pub fn new() -> Self {
        Self {
            interval: Duration::from_secs(30),
        }
    }

    /// Overrides the scrape interval (for tests).
    #[cfg(test)]
    pub fn with_interval(mut self, interval: Duration) -> Self {
        self.interval = interval;
        self
    }
}

#[async_trait]
impl Collector for ProxmoxCollector {
    fn name(&self) -> &'static str {
        "proxmox"
    }

    async fn run(
        &self,
        ctx: CollectorContext,
        mut shutdown: watch::Receiver<bool>,
    ) -> AgentResult<()> {
        let cluster_name = ctx
            .env
            .get_non_empty("PROXMOX_CLUSTER_NAME")
            .unwrap_or_else(|| "proxmox-cluster".to_string());
        let client = collector_client(&ctx.env)?;
        let mut active_node: Option<String> = None;
        let mut tick = tokio::time::interval(self.interval);

        loop {
            if *shutdown.borrow() {
                break;
            }
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break;
                    }
                }
                _ = tick.tick() => {
                    let Some(chosen) = client.select_quorate_node(active_node.as_deref()).await else {
                        continue;
                    };
                    active_node = Some(chosen.clone());
                    match client.get_api_json(&chosen, "/cluster/resources").await {
                        Ok(raw) => {
                            let resources: Vec<ProxmoxResource> = raw
                                .get("data")
                                .cloned()
                                .and_then(|v| serde_json::from_value(v).ok())
                                .unwrap_or_default();
                            let payload = build_proxmox_otlp_metrics(
                                &cluster_name,
                                &ctx.config.agent_version,
                                &resources,
                                Utc::now(),
                            );
                            if let Err(err) = ctx.otlp.export_metrics(&payload, resources.len() as u64).await {
                                ctx.health.set_last_export_error(Some(err.to_string()));
                                warn!(error = %err, "proxmox metrics export failed");
                            }
                        }
                        Err(err) => {
                            warn!(node = %chosen, error = %err, "proxmox cluster/resources scrape failed");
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
    use crate::test_support::{joined, serve_https, LogCapture};
    use axum::routing::{get, post};
    use axum::Router;
    use parking_lot::Mutex;
    use std::future::IntoFuture;
    use std::io::Write;
    use std::net::SocketAddr;
    use std::sync::Arc;
    use tempfile::NamedTempFile;
    use tokio::net::TcpListener;

    /// Serves `app` on an ephemeral loopback port for the rest of the test.
    async fn serve(app: Router) -> Result<SocketAddr, Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(axum::serve(listener, app).into_future());
        Ok(addr)
    }

    /// Flattens an OTLP datapoint's `attributes` list into `key -> stringValue`.
    fn attr_map(point: &Value) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for kv in point["attributes"].as_array().cloned().unwrap_or_default() {
            let key = kv["key"].as_str().unwrap_or_default().to_string();
            let val = kv["value"]["stringValue"].as_str().unwrap_or_default();
            out.insert(key, val.to_string());
        }
        out
    }

    fn owned(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    #[test]
    fn pve_identity_leaves_unknown_prefixes_and_bare_ids_unscoped() {
        assert_eq!(
            derive_pve_identity("sdn/zone1"),
            PveIdentityAttributes {
                scope: None,
                pve_type: None,
                pve_id: Some("zone1".to_string()),
            }
        );
        assert_eq!(
            derive_pve_identity("orphan"),
            PveIdentityAttributes {
                scope: None,
                pve_type: None,
                pve_id: None,
            }
        );
    }

    #[test]
    fn an_address_without_a_port_takes_the_one_that_is_set() {
        for (written, port, url) in [
            ("pve1", None, "https://pve1:8006"),
            ("pve1", Some(8443), "https://pve1:8443"),
            ("pve1:9000", Some(8443), "https://pve1:9000"),
            ("2001:db8::1", Some(8443), "https://[2001:db8::1]:8443"),
            ("[2001:db8::1]", Some(8443), "https://[2001:db8::1]:8443"),
            (
                "[2001:db8::1]:9000",
                Some(8443),
                "https://[2001:db8::1]:9000",
            ),
            // With its scheme it is taken as it is written, but for a port that is set.
            ("https://pve.example.com/", None, "https://pve.example.com"),
            ("https://pve1", Some(8443), "https://pve1:8443"),
            ("https://pve1:9000", Some(8443), "https://pve1:9000"),
            (
                "https://[2001:db8::1]/lab",
                Some(8443),
                "https://[2001:db8::1]:8443/lab",
            ),
        ] {
            assert_eq!(pve_base_url(written, port), url, "{written} {port:?}");
        }
    }

    /// The collector goes by the settings the AI agent goes by: the port, whether the
    /// certificate is checked, and against what.
    #[tokio::test]
    async fn the_collector_reads_port_and_certificate_check_as_the_ai_agent_does(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = || {
            let nothing = || async { axum::Json(json!({"data": []})) };
            Router::new().route("/api2/json/cluster/resources", get(nothing))
        };
        let (port, certificate) = serve_https(app()).await?;
        let (_, another) = serve_https(app()).await?;
        let port = port.to_string();
        let (mut own, mut foreign) = (NamedTempFile::new()?, NamedTempFile::new()?);
        own.write_all(certificate.as_bytes())?;
        foreign.write_all(another.as_bytes())?;
        let (own, foreign) = (own.path().to_str(), foreign.path().to_str());
        for (verify, ca_file, is_trusted) in [
            ("", None, true),
            ("false", None, true),
            ("true", None, false),
            // A typing error never turns the check off.
            ("flase", None, false),
            ("false", own, true),
            ("true", own, true),
            ("false", foreign, false),
        ] {
            let env = EnvSource::from_pairs([
                ("PVE_HOST", "127.0.0.1"),
                ("PVE_PORT", port.as_str()),
                ("PVE_VERIFY_SSL", verify),
                ("PVE_CA_FILE", ca_file.unwrap_or_default()),
            ]);
            let client = collector_client(&env)?;
            assert_eq!(
                client.config.candidates,
                [format!("https://127.0.0.1:{port}")]
            );
            let node = &client.config.candidates[0];
            let read = client.get_api_json(node, "/cluster/resources").await;
            assert_eq!(read.is_ok(), is_trusted, "{verify} {ca_file:?}: {read:?}");
            if let Err(error) = read {
                let error = error.to_string();
                assert!(error.contains("certificate"), "{error}");
            }
        }
        Ok(())
    }

    #[test]
    fn a_wrong_port_does_not_stop_the_collector_and_a_ca_file_it_cannot_read_does(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let logs = LogCapture::start()?;
        let env = EnvSource::from_pairs([("PVE_NODES", "[pve1]"), ("PVE_PORT", "eighty")]);
        let client = collector_client(&env)?;
        assert_eq!(client.config.candidates, ["https://pve1:8006"]);
        let text = logs.text()?;
        assert!(
            text.contains("PVE_PORT=\"eighty\" is not a port (1-65535)."),
            "{text}"
        );
        let env = EnvSource::from_pairs([("PVE_HOST", "pve1"), ("PVE_CA_FILE", "/no/such.pem")]);
        let refused = collector_client(&env).err().map(|error| error.to_string());
        let refused = refused.unwrap_or_default();
        assert!(refused.contains("PVE_CA_FILE '/no/such.pem'"), "{refused}");
        Ok(())
    }

    #[test]
    fn auth_header_needs_both_a_token_id_and_a_secret() -> Result<(), Box<dyn std::error::Error>> {
        let client = |id: Option<&str>, secret: Option<&str>| {
            let config = ProxmoxClientConfig {
                candidates: Vec::new(),
                token_id: id.map(str::to_string),
                token_secret: secret.map(str::to_string),
                verify_tls: true,
                timeout: Duration::from_secs(1),
            };
            ProxmoxClient::new(config, None)
        };
        assert_eq!(
            client(Some(" monitor@pve!tok "), Some(" s3cret "))?
                .auth_header()
                .as_deref(),
            Some("PVEAPIToken=monitor@pve!tok=s3cret")
        );
        assert_eq!(
            client(Some("monitor@pve!tok"), Some("   "))?.auth_header(),
            None
        );
        assert_eq!(client(Some("monitor@pve!tok"), None)?.auth_header(), None);
        assert_eq!(client(Some("  "), Some("s3cret"))?.auth_header(), None);
        Ok(())
    }

    #[test]
    fn otlp_metrics_skip_blank_ids_and_omit_attributes_a_resource_lacks(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let resources: Vec<ProxmoxResource> = serde_json::from_value(json!([
            {"id": "", "type": "qemu", "status": "running"},
            {"id": "qemu/100", "type": "qemu", "node": "pve1", "name": "web", "status": "stopped", "template": 1},
            {"id": "storage/pve1/local", "type": "storage", "node": "pve1", "storage": "local", "status": "available"},
            {"id": "sdn/zone1", "type": "sdn", "status": "ok"},
            {"id": "cluster/main", "type": "cluster", "node": "pve1", "status": "ok"},
            {"id": "orphan", "type": "pool", "status": "ok"}
        ]))?;
        let now = DateTime::from_timestamp(1_700_000_000, 0).ok_or("timestamp")?;
        let payload = build_proxmox_otlp_metrics("lab", "1.2.3", &resources, now);

        let metrics = payload
            .pointer("/resourceMetrics/0/scopeMetrics/0/metrics")
            .and_then(Value::as_array)
            .ok_or("metrics array")?;
        let names: Vec<&str> = metrics.iter().filter_map(|m| m["name"].as_str()).collect();
        // Nobody reported cpu/mem/disk/uptime, so those gauges are left out entirely.
        assert_eq!(names, vec!["pve_up", "pve_guest_info", "pve_storage_info"]);

        let up = metrics[0]["gauge"]["dataPoints"]
            .as_array()
            .ok_or("pve_up points")?;
        let values: Vec<f64> = up.iter().filter_map(|p| p["asDouble"].as_f64()).collect();
        // The blank-id row is skipped; only running/online/available count as up.
        assert_eq!(values, vec![0.0, 1.0, 0.0, 0.0, 0.0]);
        assert!(up
            .iter()
            .all(|p| p["timeUnixNano"] == "1700000000000000000"));
        assert_eq!(
            attr_map(&up[2]),
            owned(&[("id", "sdn/zone1"), ("pve.id", "zone1")])
        );
        assert_eq!(
            attr_map(&up[3]),
            owned(&[
                ("id", "cluster/main"),
                ("node", "pve1"),
                ("pve.id", "main"),
                ("pve.scope", "cluster"),
            ])
        );
        assert_eq!(attr_map(&up[4]), owned(&[("id", "orphan")]));

        let guest = attr_map(&metrics[1]["gauge"]["dataPoints"][0]);
        assert_eq!(guest.get("template").map(String::as_str), Some("1"));
        assert!(!guest.contains_key("hastate"));
        let storage = attr_map(&metrics[2]["gauge"]["dataPoints"][0]);
        assert_eq!(storage.get("storage").map(String::as_str), Some("local"));
        assert!(!storage.contains_key("plugintype"));
        assert_eq!(
            payload["resourceMetrics"][0]["resource"]["attributes"],
            json!([
                {"key": "proxmox.cluster.name", "value": {"stringValue": "lab"}},
                {"key": "oneuptime.agent.version", "value": {"stringValue": "1.2.3"}}
            ])
        );
        Ok(())
    }

    #[test]
    fn pve_identity_candidates_url_formatting_and_service_stripping_work() {
        assert_eq!(
            parse_pve_candidates(Some("10.0.0.1"), Some("[10.0.0.1, 10.0.0.2, '10.0.0.3']")),
            vec!["10.0.0.1", "10.0.0.2", "10.0.0.3"]
        );
        assert_eq!(format_pve_base_url("pve1.local"), "https://pve1.local:8006");
        assert_eq!(
            format_pve_base_url("pve1.local:9000"),
            "https://pve1.local:9000"
        );
        assert_eq!(
            format_pve_base_url("2001:db8::1"),
            "https://[2001:db8::1]:8006"
        );
        assert_eq!(
            format_pve_base_url("[2001:db8::1]"),
            "https://[2001:db8::1]:8006"
        );
        assert_eq!(
            format_pve_base_url("[2001:db8::1]:8007"),
            "https://[2001:db8::1]:8007"
        );
        assert_eq!(
            format_pve_base_url("http://127.0.0.1:8006/"),
            "http://127.0.0.1:8006"
        );

        assert_eq!(
            derive_pve_identity("node/pve1"),
            PveIdentityAttributes {
                scope: Some("node"),
                pve_type: Some("node"),
                pve_id: Some("pve1".to_string()),
            }
        );
        assert_eq!(
            derive_pve_identity("qemu/104"),
            PveIdentityAttributes {
                scope: Some("guest"),
                pve_type: Some("qemu"),
                pve_id: Some("104".to_string()),
            }
        );
        assert_eq!(
            derive_pve_identity("lxc/201"),
            PveIdentityAttributes {
                scope: Some("guest"),
                pve_type: Some("lxc"),
                pve_id: Some("201".to_string()),
            }
        );
        assert_eq!(
            derive_pve_identity("storage/pve1/local-lvm"),
            PveIdentityAttributes {
                scope: Some("storage"),
                pve_type: Some("storage"),
                pve_id: Some("pve1/local-lvm".to_string()),
            }
        );
        assert_eq!(
            derive_pve_identity("cluster/prod"),
            PveIdentityAttributes {
                scope: Some("cluster"),
                pve_type: None,
                pve_id: Some("prod".to_string()),
            }
        );
        assert!(is_cluster_status_quorate(
            &json!({"data":[{"type":"cluster","quorate":1}]})
        ));
        assert!(!is_cluster_status_quorate(
            &json!({"data":[{"type":"cluster","quorate":0}]})
        ));
        assert!(is_cluster_status_quorate(
            &json!({"data":[{"type":"node","name":"standalone"}]})
        ));

        let stripped = strip_service_resource_attrs([
            ("proxmox.cluster.name", "pve-prod"),
            ("service.name", "oneuptime-proxmox"),
            ("service.instance.id", "pve-exporter:9221"),
        ]);
        assert_eq!(stripped.len(), 1);
        assert_eq!(stripped[0]["key"], "proxmox.cluster.name");
    }

    #[tokio::test]
    async fn proxmox_quorum_failover_and_collector_export_work(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Node A: partitioned (quorate: 0)
        let app_a = Router::new().route(
            "/api2/json/cluster/status",
            get(|| async { axum::Json(json!({"data":[{"type":"cluster","quorate":0}]})) }),
        );
        let addr_a = serve(app_a).await?;

        // Node B: quorate (quorate: 1) with resources
        let app_b = Router::new()
            .route(
                "/api2/json/cluster/status",
                get(|| async { axum::Json(json!({"data":[{"type":"cluster","quorate":1}]})) }),
            )
            .route(
                "/api2/json/cluster/resources",
                get(|| async {
                    axum::Json(json!({
                        "data": [
                            {"id":"node/pve2","type":"node","node":"pve2","status":"online","cpu":0.25,"maxcpu":8.0,"mem":4096.0,"maxmem":16384.0,"uptime":86400.0},
                            {"id":"qemu/100","type":"qemu","node":"pve2","name":"web-vm","status":"running","vmid":100,"cpu":0.1,"maxcpu":2.0,"mem":1024.0,"maxmem":2048.0,"hastate":"started"},
                            {"id":"storage/pve2/local","type":"storage","node":"pve2","storage":"local","plugintype":"dir","status":"available","disk":500.0,"maxdisk":1000.0}
                        ]
                    }))
                }),
            );
        let addr_b = serve(app_b).await?;

        let config = ProxmoxClientConfig {
            candidates: vec![format!("http://{addr_a}"), format!("http://{addr_b}")],
            token_id: Some("monitor@pve!tok".to_string()),
            token_secret: Some("sec".to_string()),
            verify_tls: false,
            timeout: Duration::from_secs(5),
        };
        let client = ProxmoxClient::new(config, None)?;

        let selected = client.select_quorate_node(None).await;
        assert_eq!(
            selected.as_deref(),
            Some(format!("http://{addr_b}").as_str())
        );

        // Run ProxmoxCollector end-to-end against mock OTLP
        let exported = Arc::new(Mutex::new(Vec::<String>::new()));
        let exp_clone = exported.clone();
        let otlp_app = Router::new().route(
            "/otlp/v1/metrics",
            post(move |body: axum::body::Bytes| {
                let sink = exp_clone.clone();
                async move {
                    let mut dec = flate2::read::GzDecoder::new(&body[..]);
                    let mut text = String::new();
                    let _ = std::io::Read::read_to_string(&mut dec, &mut text);
                    sink.lock().push(text);
                    axum::http::StatusCode::OK
                }
            }),
        );
        let otlp_addr = serve(otlp_app).await?;
        let base_url = format!("http://{otlp_addr}");

        let mut env = EnvSource::new();
        env.set("ONEUPTIME_URL", &base_url);
        env.set("PROXMOX_CLUSTER_NAME", "lab-pve");
        env.set("PVE_HOST", format!("http://{addr_a}"));
        env.set("PVE_NODES", format!("[http://{addr_a}, http://{addr_b}]"));
        env.set("PVE_API_TOKEN_ID", "monitor@pve!tok");
        env.set("PVE_API_TOKEN_SECRET", "sec");
        let env = Arc::new(env);
        let cfg = Arc::new(AgentRuntimeConfig::from_env(
            vec![CollectorKind::Proxmox],
            &env,
        )?);
        let ctx = CollectorContext {
            config: cfg,
            env,
            otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(
                &base_url, "tok",
            ))?),
            health: Arc::new(HealthState::new("test")),
            http: build_http_client(None, Duration::from_secs(5), true)?,
        };

        let col = ProxmoxCollector::new().with_interval(Duration::from_millis(40));
        let (tx, rx) = watch::channel(false);
        let h = tokio::spawn(async move { col.run(ctx, rx).await });
        for _ in 0..40 {
            if !exported.lock().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let _ = tx.send(true);
        joined(h).await??;

        let first = exported.lock().first().cloned().ok_or("no OTLP export")?;
        let serialized = serde_json::from_str::<Value>(&first)?.to_string();
        assert!(serialized.contains("proxmox.cluster.name"));
        assert!(serialized.contains("lab-pve"));
        assert!(serialized.contains("pve.scope"));
        assert!(serialized.contains("pve.type"));
        assert!(serialized.contains("pve.id"));
        assert!(!serialized.contains("service.name"));
        assert!(!serialized.contains("service.instance.id"));
        Ok(())
    }

    #[tokio::test]
    async fn proxmox_no_token_probes_error_paths_and_missing_config(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use axum::http::StatusCode;
        // A status outside 100..=599 is not HTTP we understand: treat the node as unreachable.
        let odd_status = StatusCode::from_u16(799)?;

        // Candidate dedup & blank skip + missing data quorate fallback
        assert_eq!(
            parse_pve_candidates(Some("  "), Some("[, pve1 , pve1 , \"pve2\"]")),
            vec!["pve1", "pve2"]
        );
        assert!(is_cluster_status_quorate(&json!({})));
        assert!(!is_cluster_status_quorate(&json!({
            "data": [{"type": "cluster", "quorate": 0}]
        })));
        assert!(is_cluster_status_quorate(&json!({
            "data": [{"type": "node", "name": "standalone"}]
        })));
        assert_eq!(ProxmoxCollector::default().name(), "proxmox");

        // Mock version & error endpoints without API token
        let app = Router::new()
            .route(
                "/ok/api2/json/version",
                get(|| async { axum::Json(json!({"data": {"version": "8.2"}})) }),
            )
            .route(
                "/auth/api2/json/version",
                get(|| async { StatusCode::UNAUTHORIZED }),
            )
            .route(
                "/err/api2/json/version",
                get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            )
            .route(
                "/err/api2/json/cluster/resources",
                get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            )
            .route(
                "/badjson/api2/json/cluster/resources",
                get(|| async { "not-json" }),
            )
            .route(
                "/odd/api2/json/version",
                get(move || async move { odd_status }),
            );
        let addr = serve(app).await?;

        let config = ProxmoxClientConfig {
            candidates: vec![
                "http://127.0.0.1:1".to_string(),
                format!("http://{addr}/err"),
                format!("http://{addr}/auth"),
            ],
            token_id: None,
            token_secret: None,
            verify_tls: false,
            timeout: Duration::from_secs(3),
        };
        let no_tok = ProxmoxClient::new(config, None)?;
        assert_eq!(
            no_tok.probe_candidate(&format!("http://{addr}/ok")).await,
            PveProbeLevel::Quorate
        );
        assert_eq!(
            no_tok.probe_candidate(&format!("http://{addr}/auth")).await,
            PveProbeLevel::Quorate
        );
        assert_eq!(
            no_tok.probe_candidate(&format!("http://{addr}/err")).await,
            PveProbeLevel::Fallback
        );
        assert_eq!(
            no_tok.probe_candidate("http://127.0.0.1:1").await,
            PveProbeLevel::Unreachable
        );
        assert_eq!(
            no_tok.probe_candidate(&format!("http://{addr}/odd")).await,
            PveProbeLevel::Unreachable
        );
        // select_quorate_node picks /auth over unreachable & fallback
        assert_eq!(
            no_tok.select_quorate_node(None).await.as_deref(),
            Some(format!("http://{addr}/auth").as_str())
        );
        // When all unreachable, falls back to previous then first candidate
        let config = ProxmoxClientConfig {
            candidates: vec!["http://127.0.0.1:1".to_string()],
            token_id: None,
            token_secret: None,
            verify_tls: false,
            timeout: Duration::from_millis(200),
        };
        let dead = ProxmoxClient::new(config, None)?;
        assert_eq!(
            dead.select_quorate_node(Some("prev")).await.as_deref(),
            Some("prev")
        );
        assert_eq!(
            dead.select_quorate_node(None).await.as_deref(),
            Some("http://127.0.0.1:1")
        );

        // get_api_json error paths
        assert!(no_tok
            .get_api_json("http://127.0.0.1:1", "/cluster/resources")
            .await
            .is_err());
        assert!(no_tok
            .get_api_json(&format!("http://{addr}/err"), "/cluster/resources")
            .await
            .is_err());
        assert!(no_tok
            .get_api_json(&format!("http://{addr}/badjson"), "/cluster/resources")
            .await
            .is_err());

        // ProxmoxCollector fails cleanly when no PVE_HOST/PVE_NODES configured
        let env = Arc::new(EnvSource::new());
        let cfg = Arc::new(AgentRuntimeConfig::from_env(
            vec![CollectorKind::Proxmox],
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
        let (_tx, rx) = watch::channel(true);
        assert!(ProxmoxCollector::new().run(ctx, rx).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn proxmox_client_does_not_follow_http_redirects(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let sentinel_hits = Arc::new(AtomicUsize::new(0));
        let sentinel_hits_bg = Arc::clone(&sentinel_hits);
        let sentinel_app = Router::new().fallback(move || {
            let hits = Arc::clone(&sentinel_hits_bg);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                axum::Json(json!({ "data": [] }))
            }
        });
        let sentinel_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let sentinel_addr = sentinel_listener.local_addr()?;
        let sentinel_srv = tokio::spawn(async move {
            let _ = axum::serve(sentinel_listener, sentinel_app).await;
        });

        let redirect_target = format!("http://{sentinel_addr}/api2/json/cluster/resources");
        let redirect_app = Router::new().fallback(move || {
            let loc = redirect_target.clone();
            async move {
                (
                    axum::http::StatusCode::FOUND,
                    [(axum::http::header::LOCATION, loc)],
                    "",
                )
            }
        });
        let redirect_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let redirect_addr = redirect_listener.local_addr()?;
        let redirect_srv = tokio::spawn(async move {
            let _ = axum::serve(redirect_listener, redirect_app).await;
        });

        let config = ProxmoxClientConfig {
            candidates: vec![format!("http://{redirect_addr}")],
            token_id: Some("root@pam!tok".to_string()),
            token_secret: Some("super-secret-pve-token".to_string()),
            verify_tls: false,
            timeout: Duration::from_secs(5),
        };
        let client = ProxmoxClient::new(config, None)?;
        let err = client
            .get_api_json(&format!("http://{redirect_addr}"), "/cluster/resources")
            .await
            .err()
            .ok_or("expected redirect refusal from ProxmoxClient")?;
        let msg = err.to_string();
        assert!(
            msg.contains("302") && msg.contains("redirect"),
            "unexpected error: {msg}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            sentinel_hits.load(Ordering::SeqCst),
            0,
            "redirect target must never receive Proxmox API requests"
        );
        sentinel_srv.abort();
        redirect_srv.abort();
        Ok(())
    }
}
