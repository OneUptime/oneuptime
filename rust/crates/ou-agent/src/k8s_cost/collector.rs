//! Cost engine discovery, Kubecost correction tracking, health assessment, and K8sCostCollector.

use super::*;
use crate::health::HealthState;
use std::sync::Arc;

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
pub(super) struct PendingCorrectionWindow {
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

/// Inputs for evaluating Kubernetes cost collector health (`assess_cost_health`).
#[derive(Debug, Clone, Copy)]
pub struct CostHealthInput<'a> {
    pub consecutive_poll_failures: u32,
    pub consecutive_ship_failures: u32,
    pub max_poll_failures: u32,
    pub last_shipped_end_ms: Option<i64>,
    pub latest_closed_end_ms: i64,
    pub window_ms: i64,
    pub stale_windows: u32,
    pub started_at_ms: i64,
    pub now_ms: i64,
    pub last_poll_error: Option<&'a str>,
    pub last_ship_error: Option<&'a str>,
}

/// Evaluates whether the cost agent is healthy (`200`) or degraded (`503`), matching
/// `agents/KubernetesCostAgent/Health.ts:26-58,67-141`.
pub fn assess_cost_health(input: CostHealthInput<'_>) -> (bool, Vec<String>) {
    let CostHealthInput {
        consecutive_poll_failures,
        consecutive_ship_failures,
        max_poll_failures,
        last_shipped_end_ms,
        latest_closed_end_ms,
        window_ms,
        stale_windows,
        started_at_ms,
        now_ms,
        last_poll_error,
        last_ship_error,
    } = input;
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

pub(super) async fn probe_engine_metrics_url(
    http: &Client,
    candidates: &[String],
) -> Result<String, String> {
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

pub(super) fn build_k8s_discovery_client(ca_path: &str) -> AgentResult<Client> {
    let cluster_ca = fs::read(ca_path).unwrap_or_default();
    let builder = reqwest::Certificate::from_pem_bundle(&cluster_ca)
        .unwrap_or_default()
        .into_iter()
        .fold(
            crate::framework::agent_http_builder()
                .timeout(Duration::from_secs(15))
                .no_proxy(),
            reqwest::ClientBuilder::add_root_certificate,
        );
    builder
        .build()
        .map_err(|e| AgentError::Http(format!("k8s discovery client build failed: {e}")))
}

pub(super) async fn discover_existing_engine_from_k8s(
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
                        if let Some((found, client)) = discover_and_bind_cost_engine(
                            &cfg,
                            k8s_api_base.as_deref(),
                            k8s_http.as_ref(),
                            &engine_http,
                            &ctx.health,
                        )
                        .await
                        {
                            active_engine = Some(found);
                            engine = Some(client);
                        } else {
                            consecutive_poll_failures = consecutive_poll_failures.saturating_add(1);
                            let err_msg = "no OpenCost or Kubecost service found in cluster for COST_ENGINE_URL=auto".to_string();
                            last_poll_error = Some(err_msg.clone());
                            ctx.health.set_cost_engine(None, None);
                            ctx.health.set_cost_status(Some(err_msg), last_ship_error.clone(), windows_completed);
                            let (healthy, reasons) = assess_cost_health(CostHealthInput {
                                consecutive_poll_failures,
                                consecutive_ship_failures,
                                max_poll_failures: cfg.health_max_poll_failures,
                                last_shipped_end_ms,
                                latest_closed_end_ms,
                                window_ms,
                                stale_windows: cfg.health_stale_windows,
                                started_at_ms,
                                now_ms,
                                last_poll_error: last_poll_error.as_deref(),
                                last_ship_error: last_ship_error.as_deref(),
                            });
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
                        reconcile_kubecost_corrections(
                            eng_client,
                            &shipper,
                            &cfg,
                            active_engine.as_ref(),
                            &mut corrections,
                            now_ms,
                            &ctx.health,
                        )
                        .await;
                    }

                    let (healthy, reasons) = assess_cost_health(CostHealthInput {
                        consecutive_poll_failures,
                        consecutive_ship_failures,
                        max_poll_failures: cfg.health_max_poll_failures,
                        last_shipped_end_ms,
                        latest_closed_end_ms,
                        window_ms,
                        stale_windows: cfg.health_stale_windows,
                        started_at_ms,
                        now_ms,
                        last_poll_error: last_poll_error.as_deref(),
                        last_ship_error: last_ship_error.as_deref(),
                    });
                    ctx.health.set_health(healthy, reasons);
                }
            }
        }
        Ok(())
    }
}

pub(super) async fn discover_and_bind_cost_engine(
    cfg: &K8sCostConfig,
    k8s_api_base: Option<&str>,
    k8s_http: Option<&Client>,
    engine_http: &Client,
    health: &Arc<HealthState>,
) -> Option<(DiscoveredCostEngine, CostEngineClient)> {
    let mut discovered = None;
    if cfg.is_auto_engine() || cfg.prefer_existing_engine {
        if let (Some(api_base), Some(khttp)) = (k8s_api_base, k8s_http) {
            let bearer = fs::read_to_string(&cfg.kubernetes_token_path)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            discovered = discover_existing_engine_from_k8s(
                khttp,
                engine_http,
                api_base,
                bearer.as_deref(),
                cfg,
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
    let found = discovered?;
    match probe_engine_metrics_url(engine_http, &found.candidate_metrics_urls).await {
        Ok(metrics_url) => {
            health.set_cost_engine_metrics(Some(metrics_url.clone()), None);
            if let Some(group) = scrape_target_from_metrics_url(&metrics_url, &found.engine) {
                health.set_scrape_targets(vec![group]);
            }
        }
        Err(err) => {
            health.set_cost_engine_metrics(None, Some(err));
            health.set_scrape_targets(Vec::new());
        }
    }
    let client = CostEngineClient::new(
        found.base_url.clone(),
        cfg.cost_allocation_path.clone(),
        cfg.include_idle,
        engine_http.clone(),
    );
    health.set_cost_engine(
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
    Some((found, client))
}

pub(super) async fn reconcile_kubecost_corrections(
    eng_client: &mut CostEngineClient,
    shipper: &CostShipper,
    cfg: &K8sCostConfig,
    active_engine: Option<&DiscoveredCostEngine>,
    corrections: &mut CorrectionTracker,
    now_ms: i64,
    health: &Arc<HealthState>,
) {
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
                    let engine_info = Some(KubernetesCostEngineInfo {
                        engine: "Kubecost".to_string(),
                        service: active_engine.map_or_else(String::new, |d| d.service.clone()),
                        bundled_engine_unused: active_engine
                            .is_some_and(|d| d.bundled_engine_unused),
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
    health.set_cost_corrections(Some(corrections.health_summary()));
}
