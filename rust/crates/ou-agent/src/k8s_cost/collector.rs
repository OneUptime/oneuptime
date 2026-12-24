//! Cost engine discovery, Kubecost correction tracking, health assessment, and K8sCostCollector.

use super::engines::{CostEngines, Engine};
use super::*;
use crate::health::HealthState;
use crate::k8s_logs::api::{address_in_cluster, KubernetesApi};

// ============================================================================
// CostEngineResolver, EngineCollection, EngineCorrections, EngineMetrics & Health
// ============================================================================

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

    /// Collects until told to stop. `engine_http` asks the cost engines.
    pub(super) async fn collect(
        &self,
        engine_http: Client,
        ctx: CollectorContext,
        mut shutdown: watch::Receiver<bool>,
    ) -> AgentResult<()> {
        let cfg = K8sCostConfig::from_env(&ctx.env)?;
        let ship_http = build_http_client_with_proxy(
            ctx.config.http_proxy.as_deref(),
            ctx.config.https_proxy.as_deref(),
            ctx.config.no_proxy.as_deref(),
            Duration::from_secs(60),
            true,
        )?;
        let mut engines =
            CostEngines::new(&cfg, engine_http.clone(), kubernetes_api(&cfg, &ctx.env));
        let look_again_after = Duration::from_secs(cfg.rediscovery_seconds);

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

                    let engine = match engines.engine_to_read().await {
                        Ok(engine) => engine,
                        Err(why) => {
                            warn!(why, "there is no cost engine to read");
                            consecutive_poll_failures = consecutive_poll_failures.saturating_add(1);
                            last_poll_error = Some(why.clone());
                            ctx.health.set_cost_engine(None, None);
                            ctx.health.set_cost_engine_metrics(None, None);
                            ctx.health.set_scrape_targets(Vec::new());
                            ctx.health.set_cost_status(Some(why), last_ship_error.clone(), windows_completed);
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
                    };
                    tell_health(engine, &cfg, &ctx.health);
                    look_for_prices(engine, &engine_http, look_again_after, &ctx.health).await;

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
                        match engine.allocations(ws, we).await {
                            Ok(allocs) => {
                                consecutive_poll_failures = 0;
                                last_poll_error = None;
                                let is_kubecost = engine.client.engine_kind() == Some("Kubecost");
                                if is_kubecost {
                                    let collected = engine.client.fetch_cluster_last_collected_time().await;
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
                                // The path it answered at may have told which engine it is.
                                tell_health(engine, &cfg, &ctx.health);
                                let mut engine_info = engine.told(cfg.rate_card.as_deref());
                                engine_info.memory_peaks_from = Some(match cfg.prometheus_url {
                                    Some(_) if cfg.prometheus_bundled => "bundled".to_string(),
                                    Some(_) => "configured".to_string(),
                                    None => String::new(),
                                });
                                let fp = correction_fingerprint(&rows);
                                if !rows.is_empty() {
                                    if let Err(err) = shipper.ship(rows, Some(engine_info), false).await {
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
                    if engine.client.engine_kind() == Some("Kubecost") {
                        reconcile_kubecost_corrections(
                            engine,
                            &shipper,
                            &cfg,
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

#[async_trait]
impl Collector for K8sCostCollector {
    fn name(&self) -> &'static str {
        "k8s-cost"
    }

    async fn run(&self, ctx: CollectorContext, shutdown: watch::Receiver<bool>) -> AgentResult<()> {
        let engine_http = build_in_cluster_http_client(COST_ENGINE_HTTP_TIMEOUT, false)?;
        self.collect(engine_http, ctx, shutdown).await
    }
}

/// The API of the cluster that the agent runs in, or why it cannot be asked.
fn kubernetes_api(cfg: &K8sCostConfig, env: &EnvSource) -> Result<KubernetesApi, String> {
    let address = cfg.kubernetes_api_url.clone();
    let address = address.or_else(|| address_in_cluster(env)).ok_or("The agent is not running in a Kubernetes cluster (no KUBERNETES_SERVICE_HOST) and KUBERNETES_API_URL is not set, so it cannot look for the cluster's cost engine.")?;
    KubernetesApi::new(
        address,
        &cfg.kubernetes_ca_path,
        cfg.kubernetes_token_path.clone(),
    )
    .map_err(|error| error.to_string())
}

/// Finds where the engine serves its prices for the metrics collector: at every look until they
/// are found, then every `again_after`.
async fn look_for_prices(
    engine: &mut Engine,
    http: &Client,
    again_after: Duration,
    health: &HealthState,
) {
    let is_known = engine
        .prices_looked_for
        .is_some_and(|(at, found)| found && at.elapsed() < again_after);
    if is_known {
        return;
    }
    let found = probe_engine_metrics_url(http, &engine.price_urls()).await;
    engine.prices_looked_for = Some((Instant::now(), found.is_ok()));
    match found {
        Ok(url) => {
            let kind = engine.client.engine_kind().unwrap_or_default();
            let group = scrape_target_from_metrics_url(&url, kind);
            health.set_cost_engine_metrics(Some(url), None);
            health.set_scrape_targets(group.into_iter().collect());
        }
        Err(error) => {
            health.set_cost_engine_metrics(None, Some(error));
            health.set_scrape_targets(Vec::new());
        }
    }
}

/// Tells the health page which engine is read.
fn tell_health(engine: &Engine, cfg: &K8sCostConfig, health: &HealthState) {
    let told = engine.told(cfg.rate_card.as_deref());
    health.set_cost_engine(
        Some(engine.client.base_url.clone()),
        Some(CostEngineHealth {
            engine: told.engine,
            service: told.service,
            bundled_engine_unused: told.bundled_engine_unused,
            pricing_source: told.pricing_source,
            pricing_provider: told.pricing_provider,
        }),
    );
}

pub(super) async fn reconcile_kubecost_corrections(
    engine: &mut Engine,
    shipper: &CostShipper,
    cfg: &K8sCostConfig,
    corrections: &mut CorrectionTracker,
    now_ms: i64,
    health: &HealthState,
) {
    let due = corrections.due_windows(now_ms, CORRECTION_READS_PER_TICK);
    for (c_start_ms, c_end_ms) in due {
        let (Some(ws), Some(we)) = (
            Utc.timestamp_millis_opt(c_start_ms).single(),
            Utc.timestamp_millis_opt(c_end_ms).single(),
        ) else {
            continue;
        };
        match engine.client.fetch_allocations(ws, we).await {
            Ok(allocs) => {
                let rows: Vec<KubernetesCostAllocationIngestRow> = allocs
                    .iter()
                    .map(|a| map_allocation_to_row(a, ws, we))
                    .collect();
                let new_fp = correction_fingerprint(&rows);
                if corrections.record_checked(c_end_ms, new_fp) && !rows.is_empty() {
                    let engine_info = Some(engine.told(cfg.rate_card.as_deref()));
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
