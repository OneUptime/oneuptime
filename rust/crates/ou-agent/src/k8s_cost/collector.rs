//! The collector itself, its health, the memory peaks and where the engine serves its prices.

use super::corrections::{Corrections, SentHour};
use super::engine_pods::shown;
use super::engines::{CostEngines, Engine};
use super::price_metrics::{PriceMetrics, PricedEngine};
use super::prometheus::MemoryPeaks;
use super::*;
use crate::health::HealthState;
use crate::k8s_logs::api::{address_in_cluster, KubernetesApi};
use std::sync::Arc;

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
    /// The windows that the engine answered for since the start, and those of them with costs.
    pub windows_completed: u64,
    pub windows_with_costs: u64,
    /// How many windows before the start are read.
    pub lookback_windows: i64,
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
        windows_completed,
        windows_with_costs,
        lookback_windows,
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
    // An engine without figures of its own answers for every window, and with nothing. For the
    // windows before the engine was there, which are read first, that is right.
    let up_for_ms = now_ms.saturating_sub(started_at_ms);
    let costs_due_after_ms = lookback_windows
        .saturating_mul(window_ms)
        .saturating_add(stale_threshold_ms);
    if windows_completed > 0 && windows_with_costs == 0 && up_for_ms > costs_due_after_ms {
        let minutes = up_for_ms / 60_000;
        let why = last_ship_error.map_or_else(
            || {
                format!(
                    "the cost engine answered for {windows_completed} windows, all without costs"
                )
            },
            |error| format!("sending them failed: {error}"),
        );
        reasons.push(format!(
            "no costs have reached OneUptime in the {minutes} minutes since startup: {why}"
        ));
    }
    (reasons.is_empty(), reasons)
}

/// Tells the health page how it goes, and the log when it gets worse.
fn judge(input: CostHealthInput<'_>, health: &HealthState) {
    let was_healthy = health.snapshot().healthy;
    let (healthy, reasons) = assess_cost_health(input);
    if was_healthy && !healthy {
        let reasons = reasons.join("; ");
        warn!(reasons, "the cost agent is not ready any more");
    }
    health.set_health(healthy, reasons);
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
        shutdown: watch::Receiver<bool>,
    ) -> AgentResult<()> {
        let cfg = K8sCostConfig::from_env(&ctx.env)?;
        let api = kubernetes_api(&cfg, &ctx.env).map(Arc::new);
        let mut prices = PriceMetrics::new(engine_http.clone(), api.clone(), ctx.health.clone());
        if let Some(interval) = self.poll_interval_override {
            prices.look_again_after = interval;
        }
        let (in_use, engine) = watch::channel(None);
        // Side by side: an hour's costs do not wait for the price metrics, nor these for them.
        tokio::select! {
            ended = self.read_costs(cfg, engine_http, api, &ctx, shutdown, in_use) => ended,
            () = prices.keep_looking(engine) => Ok(()),
        }
    }

    /// Sends the costs of each hour, and says to `in_use` which engine they come from.
    async fn read_costs(
        &self,
        cfg: K8sCostConfig,
        engine_http: Client,
        api: Result<Arc<KubernetesApi>, String>,
        ctx: &CollectorContext,
        mut shutdown: watch::Receiver<bool>,
        in_use: watch::Sender<Option<PricedEngine>>,
    ) -> AgentResult<()> {
        let ship_http = build_http_client_with_proxy(
            ctx.config.http_proxy.as_deref(),
            ctx.config.https_proxy.as_deref(),
            ctx.config.no_proxy.as_deref(),
            Duration::from_secs(60),
            true,
        )?;
        let mut engines = CostEngines::new(&cfg, engine_http.clone(), api.clone());
        let mut peaks = MemoryPeaks::new(&cfg, engine_http, api);

        let shipper = CostShipper::new(
            cfg.oneuptime_url.clone(),
            cfg.cluster_name.clone(),
            cfg.currency.clone(),
            cfg.ingestion_key.clone(),
            cfg.ship_batch_size,
            cfg.export_max_retries,
            ship_http,
        );

        let interval = self
            .poll_interval_override
            .unwrap_or(Duration::from_secs(cfg.poll_interval_seconds));
        let mut tick = tokio::time::interval(interval);
        let started_at_ms = Utc::now().timestamp_millis();
        let mut last_shipped_end_ms: Option<i64> = None;
        let mut windows_completed = 0u64;
        let mut windows_with_costs = 0u64;
        let mut consecutive_poll_failures = 0u32;
        let mut consecutive_ship_failures = 0u32;
        let mut last_poll_error: Option<String> = None;
        let mut last_ship_error: Option<String> = None;
        let mut corrections = Corrections::default();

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
                            ctx.health.set_cost_prometheus(None, None, None);
                            price_metrics::tell(&in_use, None);
                            ctx.health.set_cost_status(Some(why), last_ship_error.clone(), windows_completed);
                            let input = CostHealthInput {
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
                                windows_completed,
                                windows_with_costs,
                                lookback_windows: cfg.lookback_windows,
                            };
                            judge(input, &ctx.health);
                            continue;
                        }
                    };
                    tell_health(engine, &ctx.health);
                    price_metrics::tell(&in_use, Some(engine.priced()));
                    peaks.look_when_due(engine, &ctx.health).await;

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
                                if !engine.has_collected(&allocs, we).await {
                                    break;
                                }
                                let mut rows: Vec<KubernetesCostAllocationIngestRow> = allocs
                                    .iter()
                                    .map(|a| map_allocation_to_row(a, ws, we))
                                    .collect();
                                peaks.add_to(&mut rows, ws, we).await;
                                // Its answer may have told which engine it is, and whose prices it has.
                                tell_health(engine, &ctx.health);
                                let engine_info = describe(engine, &peaks);
                                if !rows.is_empty() {
                                    let costs = correction_fingerprint(&rows);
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
                                    windows_with_costs += 1;
                                    consecutive_ship_failures = 0;
                                    last_ship_error = None;
                                    let engine_url = &engine.client.base_url;
                                    let hour = SentHour::new(engine_url, start_ms, next_end_ms, costs);
                                    corrections.keep(hour, engine.reconciles(), now_ms);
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

                    let engine_info = describe(engine, &peaks);
                    corrections
                        .read_due(engine, &engine_info, &shipper, &shutdown, now_ms)
                        .await;
                    ctx.health.set_cost_corrections(corrections.health());

                    let input = CostHealthInput {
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
                        windows_completed,
                        windows_with_costs,
                        lookback_windows: cfg.lookback_windows,
                    };
                    judge(input, &ctx.health);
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

/// What OneUptime is told with the costs: the engine that priced them, and whose Prometheus the
/// memory peaks came from.
fn describe(engine: &Engine, peaks: &MemoryPeaks) -> KubernetesCostEngineInfo {
    let mut told = engine.told();
    told.memory_peaks_from = Some(peaks.origin().to_string());
    told
}

/// Tells the health page which engine is read.
fn tell_health(engine: &Engine, health: &HealthState) {
    let told = engine.told();
    health.set_cost_engine(
        Some(shown(&engine.client.base_url)),
        Some(CostEngineHealth {
            engine: told.engine,
            service: told.service,
            bundled_engine_unused: told.bundled_engine_unused,
            pricing_source: told.pricing_source,
            pricing_provider: told.pricing_provider,
        }),
    );
}
