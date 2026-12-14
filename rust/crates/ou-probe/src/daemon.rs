//! Native Rust Probe daemon orchestrator (`ProbeDaemon`).
//!
//! Coordinates:
//! - Startup secret validation & probe registration (`/register` or `/alive`), tried again
//!   until OneUptime answers (`registration`)
//! - Control HTTP server (`/status/live`, `/status/ready`, `/metrics/queue-size`, `/metrics/network-device-poll`)
//! - Optional `IncomingRequestIngress` HTTP listener (`PROBE_INGRESS_PORT`)
//! - Separate concurrency semaphores for lightweight monitors vs. synthetic browser monitors
//! - Monitor polling (`/monitor/list`), interactive test polling (`/monitor-test/list`),
//!   batched result delivery (`ProbeResponseBatcher`), periodic `/alive` heartbeats,
//!   and optional passive receivers (SNMP Trap, Syslog, NetFlow/IPFIX/sFlow)
//! - Clean graceful drain via `ou_runtime::ShutdownSignal`.

use crate::batcher::{BatcherConfig, ProbeResponseBatcher};
use crate::client::{MonitorsDueHint, ProbeApiClient, ProbeClientError};
use crate::config::ProbeConfig;
use crate::ingress::{
    build_incoming_request_ingress_router, build_probe_control_router, IngressState,
    NetworkDevicePollTracker, ProbeControlState,
};
use crate::monitors::check_budget;
use crate::monitors::icmp_capability::ICMP_RECHECK_INTERVAL;
use crate::monitors::probe_egress::{self, PROBE_EGRESS_CHECK_INTERVAL};
use crate::monitors::MonitorExecutor;
use crate::receivers::netflow::NetFlowReceiver;
use crate::receivers::snmp_trap::SnmpTrapReceiver;
use crate::receivers::syslog::SyslogReceiver;
use crate::registration::{self, ProbeReadiness};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_runtime::{RuntimeState, ShutdownSignal};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use uuid::Uuid;

const SYSLOG_BIND_FAILED: &str = "syslog receiver could not bind UDP/TCP port";

/// Native Rust Probe daemon instance.
#[derive(Debug, Clone)]
pub struct ProbeDaemon {
    config: ProbeConfig,
    client: ProbeApiClient,
    batcher: ProbeResponseBatcher,
    executor: MonitorExecutor,
    lightweight_sem: Arc<Semaphore>,
    synthetic_sem: Arc<Semaphore>,
    network_device_poll: NetworkDevicePollTracker,
    poll_interval: Duration,
    alive_interval: Duration,
    start_passive_receivers: bool,
    /// This process among the probe's replicas (`PROBE_INSTANCE_ID`).
    instance_id: String,
    /// When it started, for its uptime.
    started_at: Instant,
    /// How long it waits before trying to register again (`registration::wait`).
    registration_wait: fn(u32, &ProbeClientError, DateTime<Utc>) -> Duration,
}

impl ProbeDaemon {
    /// Builds a `ProbeDaemon` from a validated `ProbeConfig`.
    pub fn new(config: ProbeConfig) -> Result<Self, ProbeClientError> {
        let client = ProbeApiClient::new(&config)?;
        let batcher_cfg = BatcherConfig::from_probe_config(&config);
        let batcher = ProbeResponseBatcher::new(client.clone(), batcher_cfg);
        let executor = MonitorExecutor::from_config(&config);
        let lightweight_sem = Arc::new(Semaphore::new(config.max_concurrent_monitor_checks()));
        let synthetic_sem = Arc::new(Semaphore::new(config.synthetic_max_concurrency.max(1)));
        let network_device_poll =
            NetworkDevicePollTracker::new(config.network_device_poll_concurrency);

        Ok(Self {
            config,
            client,
            batcher,
            executor,
            lightweight_sem,
            synthetic_sem,
            network_device_poll,
            poll_interval: Duration::from_secs(5),
            alive_interval: Duration::from_secs(60),
            start_passive_receivers: true,
            instance_id: Uuid::new_v4().to_string(),
            started_at: Instant::now(),
            registration_wait: registration::wait,
        })
    }

    /// What this replica says of itself with each heartbeat (`collectProbeReplicaDiagnostics`):
    /// which process it is, whether it pings, and whether it reaches the internet.
    fn diagnostics(&self, now: DateTime<Utc>) -> Value {
        let icmp = self.executor.icmp_status();
        let mut diagnostics = json!({
            "instanceId": self.instance_id,
            "hostname": self.config.hostname,
            "reportedVersion": Some(&self.config.probe_version).filter(|version| !version.is_empty()),
            "reportedAt": now.to_rfc3339_opts(SecondsFormat::Millis, true),
            "uptimeSeconds": self.started_at.elapsed().as_secs_f64().round() as u64,
            "icmpCapable": icmp.icmp_capable,
            "icmpError": icmp.icmp_error,
            "icmpFallbackActive": icmp.icmp_fallback_active,
        });
        if let Some(egress) = self
            .executor
            .egress_report()
            .and_then(|report| serde_json::to_value(report).ok())
        {
            diagnostics["egress"] = egress;
        }
        diagnostics
    }

    /// Overrides the monitor executor (useful for injecting custom SSRF policy in tests).
    pub fn with_executor(mut self, executor: MonitorExecutor) -> Self {
        self.executor = executor;
        self
    }

    /// Overrides polling and heartbeat intervals (useful in tests).
    pub fn with_intervals(mut self, poll_interval: Duration, alive_interval: Duration) -> Self {
        self.poll_interval = poll_interval;
        self.alive_interval = alive_interval;
        self
    }

    /// Overrides how long it waits before trying to register again (for fast tests).
    #[cfg(test)]
    fn with_registration_wait(
        mut self,
        wait: fn(u32, &ProbeClientError, DateTime<Utc>) -> Duration,
    ) -> Self {
        self.registration_wait = wait;
        self
    }

    /// Registers the probe, or checks its ID in, until OneUptime answers, as the Node probe's
    /// `Register.registerProbe` does: a refusal stops the probe in OneUptime's words, and any
    /// other failure is tried again after the wait `registration::wait` gives, logged as
    /// `registration::describe_retry` words it. `None` when the probe is shut down first.
    async fn register_until_answered(
        &self,
        readiness: &ProbeReadiness,
        shutdown: &ShutdownSignal,
    ) -> Result<Option<String>, String> {
        let mut failed_attempts = 0u32;
        loop {
            let error = match self.client.register_or_validate().await {
                Ok(probe_id) => {
                    readiness.mark_registered();
                    return Ok(Some(probe_id));
                }
                Err(error) => error,
            };
            if let Some(refusal) = registration::refusal(&error) {
                tracing::error!("{refusal}");
                return Err(refusal);
            }
            failed_attempts = failed_attempts.saturating_add(1);
            let wait = (self.registration_wait)(failed_attempts, &error, Utc::now());
            let line = registration::describe_retry(
                failed_attempts,
                &error,
                wait,
                &self.config.probe_ingest_url,
            );
            if registration::should_log_as_error(failed_attempts) {
                tracing::error!("{line}");
            } else {
                tracing::warn!("{line}");
            }
            tokio::select! {
                () = shutdown.clone().wait() => return Ok(None),
                () = tokio::time::sleep(wait) => {}
            }
        }
    }

    /// Controls whether UDP/TCP passive receivers are bound on startup.
    pub fn with_passive_receivers(mut self, enabled: bool) -> Self {
        self.start_passive_receivers = enabled;
        self
    }

    /// Returns a handle to the underlying `ProbeApiClient`.
    pub fn client(&self) -> &ProbeApiClient {
        &self.client
    }

    /// Returns a handle to the underlying `ProbeResponseBatcher`.
    pub fn batcher(&self) -> &ProbeResponseBatcher {
        &self.batcher
    }

    /// Polls `/monitor/list` once, executes every claimed monitor under the appropriate
    /// concurrency semaphore (lightweight vs. synthetic), and enqueues responses into `ProbeResponseBatcher`.
    pub async fn poll_and_execute_monitors_once(
        &self,
    ) -> Result<(usize, MonitorsDueHint), ProbeClientError> {
        let probe_id = self
            .client
            .probe_id()
            .ok_or_else(|| ProbeClientError::Config("probe not registered".to_string()))?;
        let synthetic_avail = self.synthetic_sem.available_permits();
        let light_avail = self.lightweight_sem.available_permits();
        let limit = self.config.monitor_fetch_limit.min(light_avail.max(1));

        let resp = self
            .client
            .fetch_monitor_list(limit, Some(synthetic_avail))
            .await?;
        let count = resp.list.data.len();

        let mut tasks = JoinSet::new();
        for monitor in resp.list.data {
            let is_synthetic =
                monitor.get("monitorType").and_then(Value::as_str) == Some("Synthetic Monitor");
            let sem = if is_synthetic {
                Arc::clone(&self.synthetic_sem)
            } else {
                Arc::clone(&self.lightweight_sem)
            };
            let exec = self.executor.clone();
            let batcher = self.batcher.clone();
            let pid = probe_id.clone();
            let deadline_ms = self.config.monitor_check_timeout_ms;

            tasks.spawn(async move {
                // The semaphores are never closed, so this always holds a permit.
                let _permit = sem.acquire_owned().await;
                // Within its time budget: 90% of its interval, at most the deadline. Every
                // attempt, retry and traceroute of the check fits in it; the deadline stays,
                // for a check that never settles.
                let budget = check_budget::budget_for(
                    monitor.get("monitoringInterval").and_then(Value::as_str),
                    Duration::from_millis(deadline_ms),
                    Utc::now(),
                );
                let check = async {
                    let results = probe_egress::run_scheduled(check_budget::run(
                        budget,
                        exec.execute_monitor_json(&monitor, &pid),
                    ))
                    .await;
                    for result in results {
                        let label = format!("monitor {}", result.monitor_id.as_str());
                        if let Err(err) = batcher.enqueue(result, label).await {
                            tracing::warn!(error = %err, "failed to enqueue probe monitor response");
                        }
                    }
                };
                // A check that does not settle is abandoned at the deadline, reporting
                // nothing, as the TS probe's `probeMonitorWithDeadline` does.
                if tokio::time::timeout(Duration::from_millis(deadline_ms), check)
                    .await
                    .is_err()
                {
                    let message = format!(
                        "Monitor {} ({}) did not finish probing within {deadline_ms}ms. Abandoning \
                         this check \u{2014} the monitor implementation is not settling. Raise \
                         PROBE_MONITOR_CHECK_TIMEOUT_IN_MS if this monitor legitimately needs \
                         longer.",
                        monitor_label(&monitor, &["_id", "id"]),
                        monitor_label(&monitor, &["monitorType"]),
                    );
                    tracing::error!("{message}");
                }
            });
        }

        while tasks.join_next().await.is_some() {}
        Ok((count, resp.monitors_due_hint))
    }

    /// Polls `/monitor-test/list` once and posts each result to `/probe/response/monitor-test-ingest/:testId`.
    pub async fn poll_and_execute_monitor_tests_once(&self) -> Result<usize, ProbeClientError> {
        let probe_id = self
            .client
            .probe_id()
            .ok_or_else(|| ProbeClientError::Config("probe not registered".to_string()))?;
        let resp = self.client.fetch_monitor_test_list(10).await?;
        let count = resp.list.data.len();

        for test_item in resp.list.data {
            let test_id = test_item
                .get("_id")
                .or_else(|| test_item.get("id"))
                .and_then(|v| {
                    v.as_str()
                        .or_else(|| v.get("value").and_then(Value::as_str))
                })
                .unwrap_or("unknown-test")
                .to_string();

            let results = self
                .executor
                .execute_monitor_json(&test_item, &probe_id)
                .await;
            for result in results {
                if let Err(err) = self
                    .client
                    .ingest_monitor_test_response(&test_id, &result)
                    .await
                {
                    tracing::warn!(test_id, error = %err, "failed to report monitor test result");
                }
            }
        }
        Ok(count)
    }

    /// Runs the full probe daemon lifecycle until `shutdown` fires, then drains cleanly.
    pub async fn run_with_shutdown(
        self,
        runtime_state: RuntimeState,
        shutdown: ShutdownSignal,
    ) -> Result<String, String> {
        // Each setting that fell back to its default is said once at start.
        for warning in &self.config.warnings {
            tracing::warn!("{}: {}", warning.key, warning.message);
        }
        if let Some(warning) = self.config.inverted_monitor_batching_warning() {
            tracing::warn!("{warning}");
        }

        // `/status/ready` says the probe is not ready until it is registered, nor while its
        // last three heartbeats failed (`ProbeReadiness`).
        let readiness = ProbeReadiness::default();
        let ready = readiness.clone();
        let runtime_state = runtime_state.with_ready_check(Arc::new(move || ready.check()));

        // Control HTTP server: listening before the probe registers, as the Node probe's was,
        // so it answers while registration is tried again.
        let control_router = build_probe_control_router(
            runtime_state.clone(),
            ProbeControlState {
                client: self.client.clone(),
                network_device_poll: self.network_device_poll.clone(),
            },
        );
        let control_addr = format!("{}:{}", self.config.bind_host, self.config.port);
        let control_listener = TcpListener::bind(&control_addr)
            .await
            .map_err(|e| format!("failed to bind probe control server {control_addr}: {e}"))?;
        let local_control_addr = control_listener
            .local_addr()
            .map_or(control_addr, |a| a.to_string());

        let mut bg_tasks: JoinSet<()> = JoinSet::new();

        // Spawn control HTTP server
        let control_shutdown = shutdown.clone();
        bg_tasks.spawn(async move {
            let _ = axum::serve(control_listener, control_router)
                .with_graceful_shutdown(control_shutdown.wait())
                .await;
        });

        // Optional IncomingRequestIngress server
        if let Some(ingress_port) = self.config.ingress_port {
            let ingress_state = IngressState::new(&self.config, self.client.clone())?;
            let ingress_router = build_incoming_request_ingress_router(ingress_state);
            let ingress_addr = format!("{}:{ingress_port}", self.config.bind_host);
            match TcpListener::bind(&ingress_addr).await {
                Ok(listener) => {
                    let ing_shutdown = shutdown.clone();
                    bg_tasks.spawn(async move {
                        let _ = axum::serve(listener, ingress_router)
                            .with_graceful_shutdown(ing_shutdown.wait())
                            .await;
                    });
                    tracing::info!(%ingress_addr, "probe incoming-request ingress listening");
                }
                Err(err) => {
                    tracing::error!(%ingress_addr, error = %err, "failed to bind incoming-request ingress");
                }
            }
        }

        runtime_state.gate().open();

        let Some(probe_id) = self.register_until_answered(&readiness, &shutdown).await? else {
            while bg_tasks.join_next().await.is_some() {}
            return Ok(format!("stopped probe {local_control_addr}"));
        };
        tracing::info!(%probe_id, "native Rust probe registered");

        // Optional passive receivers (non-fatal bind warnings matching Config.ts)
        if self.start_passive_receivers {
            self.spawn_passive_receivers(&mut bg_tasks, &shutdown).await;
        }

        // Whether Ping and IP monitors are pinged or checked over TCP port 80: decided while
        // monitors already run, as the TS probe's `Register.reportIfOffline` is, and again
        // every ten minutes while they are not pinged.
        let icmp_executor = self.executor.clone();
        let icmp_shutdown = shutdown.clone();
        bg_tasks.spawn(async move {
            tokio::select! {
                () = icmp_shutdown.wait() => {}
                () = icmp_executor.watch_icmp_capability(ICMP_RECHECK_INTERVAL) => {}
            }
        });

        // Whether this probe reaches the internet: asked now and every ten minutes, so one that
        // loses the access it had says so and holds the failed checks of public addresses
        // (`ProbeEgress.start`).
        let egress_executor = self.executor.clone();
        let egress_shutdown = shutdown.clone();
        bg_tasks.spawn(async move {
            tokio::select! {
                () = egress_shutdown.wait() => {}
                () = egress_executor.watch_egress(PROBE_EGRESS_CHECK_INTERVAL) => {}
            }
        });

        tracing::info!(%local_control_addr, "native Rust probe daemon ready");

        let mut poll_tick = tokio::time::interval(self.poll_interval);
        let mut alive_tick = tokio::time::interval(self.alive_interval);
        // Consume immediate first alive tick since register_or_validate already checked in
        alive_tick.tick().await;
        let mut shutdown_fut = Box::pin(shutdown.wait());

        loop {
            tokio::select! {
                _ = &mut shutdown_fut => {
                    tracing::info!("probe shutdown triggered; draining in-flight work and batcher");
                    break;
                }
                _ = alive_tick.tick() => {
                    let check_in = json!({
                        "hostname": self.config.hostname,
                        "diagnostics": self.diagnostics(Utc::now()),
                    });
                    match self.client.send_alive(check_in).await {
                        Ok(_) => readiness.mark_alive_success(),
                        Err(err) => {
                            readiness.mark_alive_failure(alive_failure_reason(&err));
                            tracing::warn!(error = %err, "probe /alive heartbeat failed");
                        }
                    }
                }
                _ = poll_tick.tick() => {
                    if let Err(err) = Box::pin(self.poll_and_execute_monitors_once()).await {
                        tracing::debug!(error = %err, "monitor list poll failed");
                    }
                    if let Err(err) = Box::pin(self.poll_and_execute_monitor_tests_once()).await {
                        tracing::debug!(error = %err, "monitor test poll failed");
                    }
                }
            }
        }

        // Flush pending monitor responses before exiting
        self.batcher.flush().await;
        while bg_tasks.join_next().await.is_some() {}

        Ok(format!("stopped probe {local_control_addr}"))
    }

    async fn spawn_passive_receivers(&self, tasks: &mut JoinSet<()>, shutdown: &ShutdownSignal) {
        if self.config.snmp_trap_receiver_enabled {
            let bind_addr = format!(
                "{}:{}",
                self.config.bind_host, self.config.snmp_trap_receiver_port
            );
            match UdpSocket::bind(&bind_addr).await {
                Ok(sock) => {
                    let recv = SnmpTrapReceiver::new(
                        self.client.clone(),
                        self.config.snmp_trap_rate_limit_per_minute,
                    );
                    let sig = shutdown.clone();
                    tasks.spawn(async move {
                        recv.run_on_socket(sock, Duration::from_secs(5), sig).await;
                    });
                }
                Err(err) => {
                    tracing::warn!(%bind_addr, error = %err, "SNMP trap receiver could not bind UDP port");
                }
            }
        }

        if self.config.syslog_receiver_enabled {
            let bind_addr = format!(
                "{}:{}",
                self.config.bind_host, self.config.syslog_receiver_port
            );
            match (
                UdpSocket::bind(&bind_addr).await,
                TcpListener::bind(&bind_addr).await,
            ) {
                (Ok(udp), Ok(tcp)) => {
                    let recv = SyslogReceiver::new(
                        self.client.clone(),
                        self.config.syslog_rate_limit_per_minute,
                    );
                    let sig = shutdown.clone();
                    tasks.spawn(async move {
                        recv.run_udp_and_tcp(udp, tcp, Duration::from_secs(5), sig)
                            .await;
                    });
                }
                (udp_res, tcp_res) => {
                    let (udp_err, tcp_err) = (udp_res.err(), tcp_res.err());
                    tracing::warn!(%bind_addr, ?udp_err, ?tcp_err, "{SYSLOG_BIND_FAILED}");
                }
            }
        }

        if self.config.netflow_receiver_enabled {
            for port in self.config.netflow_listening_ports() {
                let bind_addr = format!("{}:{port}", self.config.bind_host);
                match UdpSocket::bind(&bind_addr).await {
                    Ok(sock) => {
                        let recv = NetFlowReceiver::new(
                            self.client.clone(),
                            self.config.netflow_rate_limit_per_minute,
                        );
                        let sig = shutdown.clone();
                        tasks.spawn(async move {
                            recv.run_on_socket(sock, Duration::from_secs(5), sig).await;
                        });
                    }
                    Err(err) => {
                        tracing::warn!(%bind_addr, error = %err, "NetFlow collector could not bind UDP port");
                    }
                }
            }
        }
    }
}

/// Why a heartbeat failed, as `/status/ready` says it (`checkAliveAndReport`): the status
/// OneUptime answered, or the error's own words.
fn alive_failure_reason(error: &ProbeClientError) -> String {
    match error {
        ProbeClientError::HttpStatus { status, .. } => format!("HTTP {}", status.as_u16()),
        ProbeClientError::Transport(text)
        | ProbeClientError::Json(text)
        | ProbeClientError::Config(text) => text.clone(),
    }
}

/// The text of the first of `keys` a monitor carries (a plain or wrapped value), as the TS
/// probe printed it in its logs: "undefined" when it has none.
fn monitor_label(monitor: &Value, keys: &[&str]) -> String {
    keys.iter()
        .filter_map(|key| monitor.get(*key))
        .find_map(|value| {
            value
                .as_str()
                .or_else(|| value.get("value").and_then(Value::as_str))
        })
        .unwrap_or("undefined")
        .to_string()
}

/// Convenience entrypoint invoked by `oneuptime --role=probe`.
pub async fn run_probe_daemon_with_shutdown(
    config: ProbeConfig,
    runtime_state: RuntimeState,
    shutdown: ShutdownSignal,
) -> Result<String, String> {
    let daemon = ProbeDaemon::new(config).map_err(|e| e.to_string())?;
    Box::pin(daemon.run_with_shutdown(runtime_state, shutdown)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::icmp_capability::IcmpCapability;
    use crate::monitors::online_check::OnlineCheck;
    use crate::monitors::probe_egress::ReferenceSitesVerdict;
    use crate::test_support::{capture_logs, dns_reply, joined, serve, FakeDns, FakeResolver};
    use axum::extract::Path;
    use axum::http::StatusCode;
    use axum::{
        extract::State,
        routing::{get, post},
        Json, Router,
    };
    use ou_config::EnvSource;
    use ou_http_kit::{AllowlistEntry, SsrfPolicy};
    use ou_runtime::ShutdownController;
    use parking_lot::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn daemon_config(
        oneuptime_url: &str,
        extra_env: &[(&str, &str)],
    ) -> Result<ProbeConfig, Box<dyn std::error::Error>> {
        let mut env = vec![
            ("ONEUPTIME_URL", oneuptime_url),
            ("PROBE_ID", "probe-daemon"),
            ("PROBE_KEY", "a-strong-random-key-for-the-daemon"),
            ("BIND_HOST", "127.0.0.1"),
            ("PROBE_INGEST_FLUSH_INTERVAL_MS", "0"),
            ("PROBE_SNMP_TRAP_RECEIVER_ENABLED", "false"),
            ("PROBE_SYSLOG_RECEIVER_ENABLED", "false"),
            ("PROBE_NETFLOW_RECEIVER_ENABLED", "false"),
        ];
        env.extend_from_slice(extra_env);
        let mut cfg = ProbeConfig::from_env(&EnvSource::from_pairs(env), None)?;
        cfg.port = 0;
        Ok(cfg)
    }

    /// The executor of a daemon whose `config` is `config`, learning whether it reaches the
    /// internet from `websites` (local fakes) rather than the reference sites.
    fn executor_asking(config: &ProbeConfig, websites: Vec<String>) -> MonitorExecutor {
        let online_check =
            OnlineCheck::self_hosted_asking(websites, FakeResolver::failing("no such host"));
        MonitorExecutor::from_config(config).with_online_check(online_check)
    }

    /// A one-step monitor of a type the probe does not check, answered without any I/O,
    /// identified by `id` under `id_key`.
    fn manual_monitor(id_key: &str, id: Value) -> Value {
        let mut monitor = json!({
            "projectId": "proj-1",
            "monitorType": "Manual",
            "monitorSteps": { "monitorStepsInstanceArray": [{ "id": "step-1" }] }
        });
        monitor[id_key] = id;
        monitor
    }

    fn runtime_and_shutdown() -> (RuntimeState, ShutdownController) {
        (
            RuntimeState::new("probe", "OneUptime", "18.7.0", "dev"),
            ShutdownController::new(),
        )
    }

    /// Polls `done` every few milliseconds, failing after ten seconds instead of hanging.
    async fn wait_until(done: &dyn Fn() -> bool) -> Result<(), tokio::time::error::Elapsed> {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
    }

    #[derive(Clone, Default)]
    struct DaemonMockState {
        target_url: String,
        alive_calls: Arc<AtomicUsize>,
        alive_check_ins: Arc<Mutex<Vec<Value>>>,
        served_monitor_once: Arc<AtomicBool>,
        served_test_once: Arc<AtomicBool>,
        ingested_monitors: Arc<Mutex<Vec<Value>>>,
        ingested_tests: Arc<Mutex<Vec<Value>>>,
    }

    #[tokio::test]
    async fn full_probe_daemon_claims_executes_batches_and_drains_cleanly(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Target website being monitored
        let target_app = Router::new().route("/ok", get(|| async { "healthy" }));
        let target_url = format!("http://{}/ok", serve(target_app).await?);

        let st = DaemonMockState {
            target_url: target_url.clone(),
            ..Default::default()
        };
        let cp_app = Router::new()
            .route(
                "/probe-ingest/alive",
                post(
                    |State(st): State<DaemonMockState>, Json(check_in): Json<Value>| async move {
                        st.alive_calls.fetch_add(1, Ordering::SeqCst);
                        st.alive_check_ins.lock().push(check_in);
                        Json(json!({ "status": "ok" }))
                    },
                ),
            )
            .route(
                "/probe-ingest/monitor/list",
                post(|State(st): State<DaemonMockState>| async move {
                    if st.served_monitor_once.swap(true, Ordering::SeqCst) {
                        return Json(json!({ "data": [], "count": 0, "skip": 0, "limit": 50 }));
                    }
                    Json(json!({
                        "data": [{
                            "_id": { "_type": "ObjectID", "value": "mon-daemon-1" },
                            "projectId": { "_type": "ObjectID", "value": "proj-1" },
                            "monitorType": "Website",
                            "monitorSteps": {
                                "value": {
                                    "monitorStepsInstanceArray": [{
                                        "value": {
                                            "id": "step-1",
                                            "monitorDestination": { "_type": "URL", "value": st.target_url }
                                        }
                                    }]
                                }
                            }
                        }],
                        "count": 1,
                        "skip": 0,
                        "limit": 50
                    }))
                }),
            )
            .route(
                "/probe-ingest/monitor-test/list",
                post(|State(st): State<DaemonMockState>| async move {
                    if st.served_test_once.swap(true, Ordering::SeqCst) {
                        return Json(json!({ "data": [], "count": 0, "skip": 0, "limit": 10 }));
                    }
                    Json(json!({
                        "data": [{
                            "_id": "test-daemon-1",
                            "projectId": "proj-1",
                            "monitorType": "Custom JavaScript Code",
                            "monitorSteps": {
                                "value": {
                                    "monitorStepsInstanceArray": [{
                                        "value": {
                                            "id": "step-t1",
                                            "customCode": "return { ok: true };"
                                        }
                                    }]
                                }
                            }
                        }],
                        "count": 1,
                        "skip": 0,
                        "limit": 10
                    }))
                }),
            )
            .route(
                "/probe-ingest/probe/response/ingest-batch",
                post(|State(st): State<DaemonMockState>, Json(body): Json<Value>| async move {
                    let responses = body["probeMonitorResponses"].as_array().cloned();
                    st.ingested_monitors.lock().extend(responses.unwrap_or_default());
                    Json(json!({ "ok": true }))
                }),
            )
            .route(
                "/probe-ingest/probe/response/monitor-test-ingest/{test_id}",
                post(|State(st): State<DaemonMockState>, Json(body): Json<Value>| async move {
                    st.ingested_tests.lock().push(body);
                    Json(json!({ "ok": true }))
                }),
            )
            .with_state(st.clone());

        let cp_base = format!("http://{}", serve(cp_app).await?);

        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", cp_base.as_str()),
            ("PROBE_ID", "probe-daemon-1"),
            ("PROBE_KEY", "a-strong-random-key-for-daemon"),
            ("BIND_HOST", "127.0.0.1"),
            ("PROBE_INGEST_FLUSH_INTERVAL_MS", "20"),
            ("PROBE_SNMP_TRAP_RECEIVER_ENABLED", "false"),
            ("PROBE_SYSLOG_RECEIVER_ENABLED", "false"),
            ("PROBE_NETFLOW_RECEIVER_ENABLED", "false"),
        ]);
        let mut cfg = ProbeConfig::from_env(&env, None)?;
        cfg.port = 0; // ephemeral control port

        // It learns that it reaches the internet from the target.
        let exec = executor_asking(&cfg, vec![target_url.clone()]).with_ssrf_policy(SsrfPolicy {
            allow_private_networks: true,
            allowlist: AllowlistEntry::parse("127.0.0.1/32").into_iter().collect(),
            ..SsrfPolicy::default()
        });
        let daemon = ProbeDaemon::new(cfg)?
            .with_executor(exec)
            .with_intervals(Duration::from_millis(30), Duration::from_millis(80))
            .with_passive_receivers(false);
        assert!(daemon.client().probe_id().is_some());
        assert_eq!(daemon.batcher().pending_count(), 0);

        let rt_state = RuntimeState::new("probe", "OneUptime", "18.7.0", "dev");
        let shutdown = ShutdownController::new();
        let sig = shutdown.subscribe();
        let gate = rt_state.gate().clone();

        let task = tokio::spawn(async move { daemon.run_with_shutdown(rt_state, sig).await });
        // The startup check-in plus a heartbeat saying the probe reaches the internet, and both
        // kinds of work delivered.
        let reached = |check_in: &Value| check_in["diagnostics"]["egress"]["reachable"] == true;
        wait_until(&|| {
            st.alive_check_ins.lock().iter().any(reached)
                && !st.ingested_monitors.lock().is_empty()
                && !st.ingested_tests.lock().is_empty()
        })
        .await?;
        shutdown.trigger(&gate);
        let msg = joined(task).await??;
        assert!(msg.starts_with("stopped probe 127.0.0.1:"));

        assert_eq!(st.ingested_monitors.lock().len(), 1);
        assert_eq!(st.ingested_monitors.lock()[0]["isOnline"], json!(true));
        assert_eq!(st.ingested_tests.lock().len(), 1);
        // Each heartbeat says which replica sends it (`collectProbeReplicaDiagnostics`).
        let check_ins = st.alive_check_ins.lock().clone();
        let heartbeat = check_ins.iter().find(|check_in| reached(check_in));
        let diagnostics = heartbeat.map(|check_in| check_in["diagnostics"].clone());
        let diagnostics = diagnostics.unwrap_or_default();
        assert_eq!(diagnostics["instanceId"].as_str().map(str::len), Some(36));
        assert_eq!(diagnostics["hostname"], json!("localhost"));
        assert_eq!(
            diagnostics["reportedVersion"],
            json!(env!("CARGO_PKG_VERSION"))
        );
        let reported_at = diagnostics["reportedAt"].as_str().unwrap_or_default();
        assert!(
            DateTime::parse_from_rfc3339(reported_at).is_ok(),
            "{reported_at}"
        );
        assert!(reported_at.ends_with('Z'), "{reported_at}");
        assert!(diagnostics["uptimeSeconds"].is_u64());
        assert!(diagnostics["icmpCapable"].is_boolean());
        assert!(diagnostics["icmpFallbackActive"].is_boolean());
        assert_eq!(diagnostics["egress"]["hasReached"], json!(true));
        assert_eq!(diagnostics["egress"]["holdsResults"], json!(true));
        Ok(())
    }

    #[tokio::test]
    async fn each_heartbeat_says_whether_the_probe_pings() -> TestResult {
        let config = daemon_config("http://127.0.0.1:1", &[])?;
        // A probe without ping, as the image was before it shipped one.
        let icmp = IcmpCapability::looking_at(Vec::new());
        let exec = MonitorExecutor::from_config(&config).with_icmp_capability(icmp.clone());
        let daemon = ProbeDaemon::new(config)?.with_executor(exec);
        let said = |diagnostics: Value| {
            (
                diagnostics["icmpCapable"].clone(),
                diagnostics["icmpError"].clone(),
                diagnostics["icmpFallbackActive"].clone(),
            )
        };
        // Until it has looked, it is taken to ping, as the TS probe takes it.
        let unknown = said(daemon.diagnostics(Utc::now()));
        assert_eq!(unknown, (json!(true), Value::Null, json!(false)));
        // It finds no ping and reaches the internet, so it checks its Ping monitors over TCP
        // port 80, and says so in the TS probe's words.
        let online_check =
            OnlineCheck::self_hosted_asking(Vec::new(), FakeResolver::failing("no such host"));
        icmp.decide_at_start(&online_check).await;
        let words = "ICMP ping binary (/bin/ping) was not found. Install iputils-ping or use the official OneUptime probe image.";
        let degraded = said(daemon.diagnostics(Utc::now()));
        assert_eq!(degraded, (json!(false), json!(words), json!(true)));
        Ok(())
    }

    #[tokio::test]
    async fn an_unregistered_probe_cannot_poll_for_work() -> TestResult {
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:1"),
            ("PROBE_KEY", "a-strong-random-key-for-unreg"),
            ("REGISTER_PROBE_KEY", "a-strong-random-register-key"),
            ("BIND_HOST", "127.0.0.1"),
        ]);
        let daemon = ProbeDaemon::new(ProbeConfig::from_env(&env, None)?)?;
        let expected = Some("probe configuration error: probe not registered");
        let monitors = daemon.poll_and_execute_monitors_once().await;
        assert_eq!(monitors.err().map(|e| e.to_string()).as_deref(), expected);
        let tests = daemon.poll_and_execute_monitor_tests_once().await;
        assert_eq!(tests.err().map(|e| e.to_string()).as_deref(), expected);
        Ok(())
    }

    /// OneUptime refusing the probe's check-in, as it refuses a wrong ID or key.
    async fn refusing_oneuptime() -> Result<String, Box<dyn std::error::Error>> {
        let app = Router::new().route(
            "/probe-ingest/alive",
            post(|| async {
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "message": "Invalid Probe ID or Probe Key" })),
                )
            }),
        );
        Ok(format!("http://{}", serve(app).await?))
    }

    /// What the probe stops with when `refusing_oneuptime` refuses it.
    const REFUSED: &str = "This probe stops: OneUptime refused its registration, and trying again would not change that. OneUptime answered (HTTP 400): Invalid Probe ID or Probe Key";

    /// A TCP port nothing listens on just now, for a control server a test talks to.
    fn free_port() -> std::io::Result<u16> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        Ok(listener.local_addr()?.port())
    }

    #[tokio::test]
    async fn a_refused_registration_stops_the_probe_in_oneuptime_s_words() -> TestResult {
        let cfg = daemon_config(&refusing_oneuptime().await?, &[])?;
        let (runtime, shutdown) = runtime_and_shutdown();
        let (logs, _guard) = capture_logs();
        let res = run_probe_daemon_with_shutdown(cfg, runtime, shutdown.subscribe()).await;
        assert_eq!(res.err().as_deref(), Some(REFUSED));
        assert_eq!(logs.count(&format!("ERROR message={REFUSED}")), 1);
        Ok(())
    }

    #[derive(Clone, Default)]
    struct UpgradingOneUptime {
        answers: Arc<AtomicBool>,
        check_ins: Arc<AtomicUsize>,
    }

    /// Answers 503 while OneUptime is upgraded, then takes the probe's check-in.
    async fn upgrading_alive(State(cp): State<UpgradingOneUptime>) -> (StatusCode, Json<Value>) {
        cp.check_ins.fetch_add(1, Ordering::SeqCst);
        if cp.answers.load(Ordering::SeqCst) {
            return (StatusCode::OK, Json(json!({})));
        }
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "message": "Upgrading" })),
        )
    }

    #[tokio::test]
    async fn registration_is_tried_again_until_oneuptime_answers() -> TestResult {
        let cp = UpgradingOneUptime::default();
        let app = Router::new()
            .route("/probe-ingest/alive", post(upgrading_alive))
            .with_state(cp.clone());
        let base = format!("http://{}", serve(app).await?);
        let mut cfg = daemon_config(&base, &[])?;
        cfg.port = free_port()?;
        let control = format!("http://127.0.0.1:{}", cfg.port);
        let exec = executor_asking(&cfg, Vec::new());
        let daemon = ProbeDaemon::new(cfg)?
            .with_executor(exec)
            .with_intervals(Duration::from_secs(60), Duration::from_secs(60))
            .with_passive_receivers(false)
            .with_registration_wait(|_, _, _| Duration::from_millis(20));
        let (runtime, shutdown) = runtime_and_shutdown();
        let gate = runtime.gate().clone();
        let (logs, _guard) = capture_logs();
        let run = tokio::spawn(daemon.run_with_shutdown(runtime, shutdown.subscribe()));
        wait_until(&|| cp.check_ins.load(Ordering::SeqCst) >= 3).await?;

        // Meanwhile it is live, and not ready, and says why.
        let http = reqwest::Client::new();
        let live = http.get(format!("{control}/status/live")).send().await?;
        assert_eq!(live.status(), StatusCode::OK);
        let ready = http.get(format!("{control}/status/ready")).send().await?;
        assert_eq!(ready.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            ready.json::<Value>().await?["error"],
            "Probe is not registered with the OneUptime server yet."
        );

        cp.answers.store(true, Ordering::SeqCst);
        wait_until(&|| logs.count("native Rust probe registered") == 1).await?;
        let ready = http.get(format!("{control}/status/ready")).send().await?;
        assert_eq!(ready.status(), StatusCode::OK);

        // The first two failures are warnings, and the later ones errors.
        let line = |attempt: u32| {
            format!(
                "message=Failed to register probe with OneUptime at {base}/probe-ingest (attempt {attempt}): OneUptime answered HTTP 503: Upgrading. Trying again in 1 second: the probe keeps trying until OneUptime answers, and /status/ready says it is not registered until then."
            )
        };
        assert_eq!(logs.count(&format!("WARN {}", line(1))), 1);
        assert_eq!(logs.count(&format!("WARN {}", line(2))), 1);
        assert_eq!(logs.count(&format!("ERROR {}", line(3))), 1);
        shutdown.trigger(&gate);
        let stopped = joined(run).await??;
        assert!(stopped.starts_with("stopped probe 127.0.0.1:"), "{stopped}");
        Ok(())
    }

    #[tokio::test]
    async fn a_probe_shut_down_while_it_waits_to_register_again_stops() -> TestResult {
        // Port 1 is closed: no answer, so the probe waits 30 seconds to try again.
        let cfg = daemon_config("http://127.0.0.1:1", &[])?;
        let (runtime, shutdown) = runtime_and_shutdown();
        let gate = runtime.gate().clone();
        let (logs, _guard) = capture_logs();
        let daemon = ProbeDaemon::new(cfg)?.with_passive_receivers(false);
        let run = tokio::spawn(daemon.run_with_shutdown(runtime, shutdown.subscribe()));
        let failed = "WARN message=Failed to register probe with OneUptime at http://127.0.0.1:1/probe-ingest (attempt 1): error sending request for url (http://127.0.0.1:1/probe-ingest/alive): ";
        wait_until(&|| logs.count(failed) == 1).await?;
        assert_eq!(logs.count("Trying again in 30 seconds: "), 1);
        shutdown.trigger(&gate);
        let stopped = joined(run).await??;
        assert!(stopped.starts_with("stopped probe 127.0.0.1:"), "{stopped}");
        Ok(())
    }

    #[test]
    fn a_heartbeat_with_no_answer_is_not_ready_for_the_error_s_own_words() {
        let unanswered = ProbeClientError::Transport(
            "error sending request for url (http://127.0.0.1:1/probe-ingest/alive)".to_string(),
        );
        assert_eq!(
            alive_failure_reason(&unanswered),
            "error sending request for url (http://127.0.0.1:1/probe-ingest/alive)"
        );
    }

    #[derive(Clone, Default)]
    struct FailingHeartbeats {
        check_ins: Arc<AtomicUsize>,
        failing: Arc<AtomicBool>,
    }

    /// Takes the startup check-in, then answers 500 while `failing`.
    async fn failing_heartbeats(State(cp): State<FailingHeartbeats>) -> StatusCode {
        let startup = cp.check_ins.fetch_add(1, Ordering::SeqCst) == 0;
        if !startup && cp.failing.load(Ordering::SeqCst) {
            return StatusCode::INTERNAL_SERVER_ERROR;
        }
        StatusCode::OK
    }

    #[tokio::test]
    async fn three_failed_heartbeats_in_a_row_make_the_probe_not_ready() -> TestResult {
        let cp = FailingHeartbeats {
            failing: Arc::new(AtomicBool::new(true)),
            ..FailingHeartbeats::default()
        };
        let app = Router::new()
            .route("/probe-ingest/alive", post(failing_heartbeats))
            .with_state(cp.clone());
        let mut cfg = daemon_config(&format!("http://{}", serve(app).await?), &[])?;
        cfg.port = free_port()?;
        let control = format!("http://127.0.0.1:{}", cfg.port);
        let exec = executor_asking(&cfg, Vec::new());
        let daemon = ProbeDaemon::new(cfg)?
            .with_executor(exec)
            .with_intervals(Duration::from_secs(60), Duration::from_millis(20))
            .with_passive_receivers(false);
        let (runtime, shutdown) = runtime_and_shutdown();
        let gate = runtime.gate().clone();
        let run = tokio::spawn(daemon.run_with_shutdown(runtime, shutdown.subscribe()));
        // The check-in and three failed heartbeats, the third one's answer read before a fourth
        // heartbeat is sent.
        wait_until(&|| cp.check_ins.load(Ordering::SeqCst) >= 5).await?;
        let http = reqwest::Client::new();
        let ready = http.get(format!("{control}/status/ready")).send().await?;
        assert_eq!(ready.status(), StatusCode::SERVICE_UNAVAILABLE);
        let said = ready.json::<Value>().await?["error"].clone();
        let said = said.as_str().unwrap_or_default();
        assert!(
            said.starts_with("Probe has failed ")
                && said.ends_with(" consecutive alive heartbeats (HTTP 500)."),
            "{said}"
        );

        // A heartbeat answered makes it ready again.
        cp.failing.store(false, Ordering::SeqCst);
        let answered = cp.check_ins.load(Ordering::SeqCst) + 2;
        wait_until(&|| cp.check_ins.load(Ordering::SeqCst) >= answered).await?;
        let ready = http.get(format!("{control}/status/ready")).send().await?;
        assert_eq!(ready.status(), StatusCode::OK);
        shutdown.trigger(&gate);
        joined(run).await??;
        Ok(())
    }

    #[tokio::test]
    async fn a_running_daemon_serves_ingress_and_receivers_and_runs_synthetic_monitors(
    ) -> TestResult {
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let cp_app =
            Router::new()
                .route(
                    "/probe-ingest/alive",
                    post(|| async { Json(json!({ "status": "ok" })) }),
                )
                .route(
                    "/probe-ingest/monitor/list",
                    post(|| async {
                        Json(json!([{
                            "_id": "mon-syn-1",
                            "projectId": "proj-1",
                            "monitorType": "Synthetic Monitor",
                            "monitorSteps": {
                                "value": {
                                    "monitorStepsInstanceArray": [{
                                        "value": { "id": "step-s1", "customCode": "return 1;" }
                                    }]
                                }
                            }
                        }]))
                    }),
                )
                .route(
                    "/probe-ingest/monitor-test/list",
                    post(|| async { Json(json!([])) }),
                )
                .route(
                    "/probe-ingest/probe/response/ingest-batch",
                    post(
                        |State(delivered): State<Arc<Mutex<Vec<Value>>>>,
                         Json(body): Json<Value>| async move {
                            let responses = body["probeMonitorResponses"].as_array().cloned();
                            delivered.lock().extend(responses.unwrap_or_default());
                            Json(json!({ "ok": true }))
                        },
                    ),
                )
                .with_state(Arc::clone(&delivered));
        let cp_base = format!("http://{}", serve(cp_app).await?);
        // NetFlow treats port 0 as "off", so it needs a concrete free port.
        let netflow_port = {
            let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
            socket.local_addr()?.port()
        };
        let mut cfg = daemon_config(&cp_base, &[])?;
        cfg.ingress_port = Some(0);
        cfg.snmp_trap_receiver_enabled = true;
        cfg.syslog_receiver_enabled = true;
        cfg.netflow_receiver_enabled = true;
        cfg.snmp_trap_receiver_port = 0;
        cfg.syslog_receiver_port = 0;
        cfg.netflow_receiver_port = netflow_port;
        cfg.ipfix_receiver_port = 0;
        cfg.sflow_receiver_port = 0;
        let exec = executor_asking(&cfg, Vec::new());
        let daemon = ProbeDaemon::new(cfg)?
            .with_executor(exec)
            .with_intervals(Duration::from_millis(5), Duration::from_secs(60))
            .with_passive_receivers(true);
        let (runtime, shutdown) = runtime_and_shutdown();
        let gate = runtime.gate().clone();
        let (logs, _guard) = capture_logs();
        let run = tokio::spawn(daemon.run_with_shutdown(runtime, shutdown.subscribe()));
        wait_until(&|| !delivered.lock().is_empty()).await?;
        assert!(std::net::UdpSocket::bind(("127.0.0.1", netflow_port)).is_err());
        shutdown.trigger(&gate);
        let stopped = joined(run).await??;
        assert!(stopped.starts_with("stopped probe 127.0.0.1:"), "{stopped}");
        let first = delivered
            .lock()
            .first()
            .cloned()
            .ok_or("no synthetic result")?;
        assert_eq!(first["monitorId"]["value"], json!("mon-syn-1"));
        assert_eq!(first["isOnline"], json!(false));
        assert_eq!(logs.count("probe incoming-request ingress listening"), 1);
        assert_eq!(logs.count("SNMP trap receiver could not bind UDP port"), 0);
        assert_eq!(logs.count(SYSLOG_BIND_FAILED), 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_result_that_cannot_be_delivered_is_logged() -> TestResult {
        let app = Router::new()
            .route(
                "/probe-ingest/monitor/list",
                post(|| async { Json(json!([manual_monitor("_id", json!("mon-1"))])) }),
            )
            .route(
                "/probe-ingest/probe/response/ingest-batch",
                post(|| async { StatusCode::BAD_REQUEST }),
            );
        let base = format!("http://{}", serve(app).await?);
        let daemon = ProbeDaemon::new(daemon_config(&base, &[])?)?;
        let (logs, _guard) = capture_logs();
        let (claimed, _) = daemon.poll_and_execute_monitors_once().await?;
        assert_eq!(claimed, 1);
        assert_eq!(logs.count("failed to enqueue probe monitor response"), 1);
        assert_eq!(daemon.batcher().dropped_count(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_check_that_does_not_settle_is_abandoned_at_the_deadline() -> TestResult {
        // A monitored server that takes connections and never answers them.
        let target = TcpListener::bind("127.0.0.1:0").await?;
        let target_addr = target.local_addr()?;
        let silent = tokio::spawn(async move {
            let mut held = Vec::new();
            loop {
                held.push(target.accept().await);
            }
        });
        let monitor = json!({
            "_id": { "_type": "ObjectID", "value": "mon-slow" },
            "projectId": "proj-1",
            "monitorType": "Website",
            "monitorSteps": { "monitorStepsInstanceArray": [{
                "id": "step-1",
                "monitorDestination": format!("http://{target_addr}/"),
            }] }
        });
        // Every request is recorded and answered with the monitor list.
        let requested = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&requested);
        let app = Router::new().fallback(move |uri: axum::http::Uri| {
            record.lock().push(uri.path().to_string());
            let monitor = monitor.clone();
            async move { Json(json!([monitor])) }
        });
        let base = format!("http://{}", serve(app).await?);
        let config = daemon_config(&base, &[("PROBE_MONITOR_CHECK_TIMEOUT_IN_MS", "1000")])?;
        let exec = MonitorExecutor::from_config(&config)
            .with_ssrf_policy(crate::test_support::loopback_ssrf_policy());
        let daemon = ProbeDaemon::new(config)?.with_executor(exec);
        let (logs, _guard) = capture_logs();
        let started = std::time::Instant::now();
        let (claimed, _) = tokio::time::timeout(
            Duration::from_secs(20),
            daemon.poll_and_execute_monitors_once(),
        )
        .await??;
        silent.abort();
        assert_eq!(claimed, 1);
        // The step would wait 60 s for its answer; the check ends at the 1 s deadline.
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(
            logs.count(
                "Monitor mon-slow (Website) did not finish probing within 1000ms. Abandoning \
                 this check \u{2014} the monitor implementation is not settling. Raise \
                 PROBE_MONITOR_CHECK_TIMEOUT_IN_MS if this monitor legitimately needs longer."
            ),
            1
        );
        daemon.batcher().flush().await;
        assert_eq!(daemon.batcher().pending_count(), 0);
        // The monitor list was fetched, and nothing was ever reported.
        assert_eq!(*requested.lock(), ["/probe-ingest/monitor/list"]);
        Ok(())
    }

    #[tokio::test]
    async fn a_scheduled_check_retries_only_while_its_budget_has_time() -> TestResult {
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let monitor = json!({
            "_id": "mon-port",
            "projectId": "proj-1",
            "monitorType": "Port",
            "monitoringInterval": "* * * * *",
            "monitorSteps": { "monitorStepsInstanceArray": [{
                "id": "step-1",
                "monitorDestination": { "_type": "IP", "value": "127.0.0.1" },
                "monitorDestinationPort": { "_type": "Port", "value": closed.port() },
                "retryCount": 3,
            }] }
        });
        let ingested = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&ingested);
        let app = Router::new()
            .route(
                "/probe-ingest/monitor/list",
                post(move || {
                    let monitor = monitor.clone();
                    async move { Json(json!([monitor])) }
                }),
            )
            .route(
                "/probe-ingest/probe/response/ingest-batch",
                post(move |Json(body): Json<Value>| {
                    let responses = body["probeMonitorResponses"].as_array().cloned();
                    record.lock().extend(responses.unwrap_or_default());
                    async { Json(json!({ "ok": true })) }
                }),
            );
        let base = format!("http://{}", serve(app).await?);
        // A budget of 3 seconds: the 54 seconds of a one-minute interval, cut to the deadline,
        // a quarter of it kept for the traceroute.
        let config = daemon_config(&base, &[("PROBE_MONITOR_CHECK_TIMEOUT_IN_MS", "3000")])?;
        let daemon = ProbeDaemon::new(config)?;
        tokio::time::timeout(
            Duration::from_secs(20),
            daemon.poll_and_execute_monitors_once(),
        )
        .await??;
        daemon.batcher().flush().await;
        // A refused connection, a second's pause and another: a third would not fit.
        let ingested = ingested.lock().clone();
        assert_eq!(ingested.len(), 1);
        assert_eq!(ingested[0]["isOnline"], json!(false));
        assert_eq!(ingested[0]["totalAttempts"], json!(2));
        Ok(())
    }

    #[tokio::test]
    async fn a_scheduled_check_of_a_public_address_is_held_while_the_probe_has_lost_the_internet(
    ) -> TestResult {
        let dns = FakeDns::start(|query| Some(dns_reply(query, 3, &[]))).await?;
        // A DNS server named in public: the probe looks it up as the fake.
        let monitor = json!({
            "_id": "mon-dns",
            "projectId": "proj-1",
            "monitorType": "DNS",
            "monitorSteps": { "monitorStepsInstanceArray": [{
                "id": "step-1",
                "dnsMonitor": {
                    "queryName": "nx.example",
                    "hostname": "dns.public.example",
                    "port": dns.address.port(),
                    "retries": 0,
                },
            }] }
        });
        // Every request is recorded and answered with the monitor list.
        let requested = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&requested);
        let app = Router::new().fallback(move |uri: axum::http::Uri| {
            record.lock().push(uri.path().to_string());
            let monitor = monitor.clone();
            async move { Json(json!([monitor])) }
        });
        let base = format!("http://{}", serve(app).await?);
        let config = daemon_config(&base, &[])?;
        // A probe that reached the internet, and now reaches none of the sites.
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let public = FakeResolver::answering(&[[1, 1, 1, 1].into()]);
        let online_check =
            OnlineCheck::self_hosted_asking(vec![format!("http://{closed}/")], public);
        online_check
            .egress()
            .record(&ReferenceSitesVerdict::ONLINE, Utc::now());
        let exec = MonitorExecutor::from_config(&config)
            .with_host_resolver(FakeResolver::answering(&[[127, 0, 0, 1].into()]))
            .with_online_check(online_check);
        let daemon = ProbeDaemon::new(config)?.with_executor(exec);
        tokio::time::timeout(
            Duration::from_secs(20),
            daemon.poll_and_execute_monitors_once(),
        )
        .await??;
        daemon.batcher().flush().await;
        // The monitor list was fetched, and the failure was never reported.
        assert_eq!(*requested.lock(), ["/probe-ingest/monitor/list"]);
        let report = daemon.executor.egress_report();
        assert_eq!(
            report.map(|report| (report.reachable, report.held_monitor_count)),
            Some((false, 1))
        );
        Ok(())
    }

    #[test]
    fn monitors_are_named_in_logs_by_plain_or_wrapped_values() {
        let monitor = json!({ "id": "mon-1", "monitorType": { "value": "Ping" } });
        assert_eq!(monitor_label(&monitor, &["_id", "id"]), "mon-1");
        assert_eq!(monitor_label(&monitor, &["monitorType"]), "Ping");
        assert_eq!(monitor_label(&monitor, &["missing"]), "undefined");
    }

    #[tokio::test]
    async fn monitor_test_ids_come_from_wrapped_or_plain_ids_and_failed_reports_are_logged(
    ) -> TestResult {
        let reported = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new()
            .route(
                "/probe-ingest/monitor-test/list",
                post(|| async {
                    Json(json!([
                        manual_monitor("_id", json!({ "_type": "ObjectID", "value": "t-wrapped" })),
                        manual_monitor("id", json!("t-plain")),
                        manual_monitor("_id", json!(42)),
                    ]))
                }),
            )
            .route(
                "/probe-ingest/probe/response/monitor-test-ingest/{test_id}",
                post(
                    |State(reported): State<Arc<Mutex<Vec<String>>>>,
                     Path(test_id): Path<String>| async move {
                        let refused = test_id == "unknown-test";
                        reported.lock().push(test_id);
                        if refused {
                            StatusCode::INTERNAL_SERVER_ERROR
                        } else {
                            StatusCode::OK
                        }
                    },
                ),
            )
            .with_state(Arc::clone(&reported));
        let base = format!("http://{}", serve(app).await?);
        let daemon = ProbeDaemon::new(daemon_config(&base, &[])?)?;
        let (logs, _guard) = capture_logs();
        assert_eq!(daemon.poll_and_execute_monitor_tests_once().await?, 3);
        assert_eq!(
            *reported.lock(),
            vec!["t-wrapped", "t-plain", "unknown-test"]
        );
        assert_eq!(logs.count("failed to report monitor test result"), 1);
        assert_eq!(logs.count("test_id=\"unknown-test\""), 1);
        Ok(())
    }

    #[tokio::test]
    async fn run_logs_each_configuration_fallback_once() -> TestResult {
        let oneuptime = refusing_oneuptime().await?;
        let cfg = daemon_config(
            &oneuptime,
            &[
                ("PROBE_MONITOR_CHECK_TIMEOUT_IN_MS", "soon"),
                ("PROBE_MONITOR_RETRY_LIMIT", "lots"),
            ],
        )?;
        let (runtime, shutdown) = runtime_and_shutdown();
        let (logs, _guard) = capture_logs();
        let res = ProbeDaemon::new(cfg)?
            .run_with_shutdown(runtime, shutdown.subscribe())
            .await;
        assert_eq!(res.err().as_deref(), Some(REFUSED));
        assert_eq!(
            logs.count(
                "WARN message=PROBE_MONITOR_CHECK_TIMEOUT_IN_MS: invalid integer 'soon', falling back to 900000"
            ),
            1
        );
        assert_eq!(
            logs.count(
                "WARN message=PROBE_MONITOR_RETRY_LIMIT: invalid integer 'lots', falling back to 3"
            ),
            1
        );
        Ok(())
    }

    #[tokio::test]
    async fn run_warns_about_inverted_batching_before_failing_registration() -> TestResult {
        let oneuptime = refusing_oneuptime().await?;
        let cfg = daemon_config(
            &oneuptime,
            &[
                ("PROBE_MONITORING_WORKERS", "20"),
                ("PROBE_MONITOR_FETCH_LIMIT", "5"),
            ],
        )?;
        let (runtime, shutdown) = runtime_and_shutdown();
        let (logs, _guard) = capture_logs();
        let res = ProbeDaemon::new(cfg)?
            .run_with_shutdown(runtime, shutdown.subscribe())
            .await;
        assert_eq!(res.err().as_deref(), Some(REFUSED));
        assert_eq!(logs.count("Inverted monitor batching detected"), 1);
        Ok(())
    }

    #[tokio::test]
    async fn run_fails_when_the_control_port_is_taken() -> TestResult {
        // The control server listens before the probe registers, so OneUptime is never asked.
        let taken = std::net::TcpListener::bind("127.0.0.1:0")?;
        let mut cfg = daemon_config("http://127.0.0.1:1", &[])?;
        cfg.port = taken.local_addr()?.port();
        let (runtime, shutdown) = runtime_and_shutdown();
        let res = ProbeDaemon::new(cfg)?
            .run_with_shutdown(runtime, shutdown.subscribe())
            .await;
        let err = res.err().unwrap_or_default();
        let expected = format!(
            "failed to bind probe control server 127.0.0.1:{}: ",
            taken.local_addr()?.port()
        );
        assert!(err.starts_with(&expected), "{err}");
        Ok(())
    }

    #[derive(Clone, Default)]
    struct FlakyControlPlane {
        alive_calls: Arc<AtomicUsize>,
        list_calls: Arc<AtomicUsize>,
        test_list_calls: Arc<AtomicUsize>,
    }

    /// Accepts the startup check-in, then fails every later heartbeat.
    async fn flaky_alive(State(cp): State<FlakyControlPlane>) -> StatusCode {
        match cp.alive_calls.fetch_add(1, Ordering::SeqCst) {
            0 => StatusCode::OK,
            _ => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    async fn failing_list(State(cp): State<FlakyControlPlane>) -> StatusCode {
        cp.list_calls.fetch_add(1, Ordering::SeqCst);
        StatusCode::INTERNAL_SERVER_ERROR
    }

    async fn failing_test_list(State(cp): State<FlakyControlPlane>) -> StatusCode {
        cp.test_list_calls.fetch_add(1, Ordering::SeqCst);
        StatusCode::INTERNAL_SERVER_ERROR
    }

    #[tokio::test]
    async fn run_survives_a_taken_ingress_port_and_logs_failing_control_plane_calls() -> TestResult
    {
        let cp = FlakyControlPlane::default();
        let app = Router::new()
            .route("/probe-ingest/alive", post(flaky_alive))
            .route("/probe-ingest/monitor/list", post(failing_list))
            .route("/probe-ingest/monitor-test/list", post(failing_test_list))
            .with_state(cp.clone());
        let base = format!("http://{}", serve(app).await?);
        let taken = std::net::TcpListener::bind("127.0.0.1:0")?;
        let mut cfg = daemon_config(&base, &[])?;
        cfg.ingress_port = Some(taken.local_addr()?.port());
        let exec = executor_asking(&cfg, Vec::new());
        let daemon = ProbeDaemon::new(cfg)?
            .with_executor(exec)
            .with_intervals(Duration::from_millis(5), Duration::from_millis(5))
            .with_passive_receivers(false);
        let (runtime, shutdown) = runtime_and_shutdown();
        let gate = runtime.gate().clone();
        let (logs, _guard) = capture_logs();
        let run = tokio::spawn(daemon.run_with_shutdown(runtime, shutdown.subscribe()));
        wait_until(&|| {
            cp.alive_calls.load(Ordering::SeqCst) >= 2
                && cp.test_list_calls.load(Ordering::SeqCst) >= 1
        })
        .await?;
        shutdown.trigger(&gate);
        let stopped = joined(run).await??;
        assert!(stopped.starts_with("stopped probe 127.0.0.1:"), "{stopped}");
        assert!(cp.list_calls.load(Ordering::SeqCst) >= 1);
        assert_eq!(logs.count("failed to bind incoming-request ingress"), 1);
        assert!(logs.count("probe /alive heartbeat failed") >= 1);
        assert!(logs.count("monitor list poll failed") >= 1);
        assert!(logs.count("monitor test poll failed") >= 1);
        Ok(())
    }

    /// Holds one port number over both UDP and TCP, so every receiver bind on it fails
    /// whatever else runs on the machine.
    fn hold_udp_and_tcp_port() -> Result<(std::net::UdpSocket, std::net::TcpListener), &'static str>
    {
        (0..64)
            .find_map(|_| {
                let tcp = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
                let udp = std::net::UdpSocket::bind(tcp.local_addr().ok()?).ok()?;
                Some((udp, tcp))
            })
            .ok_or("no port number is free over both UDP and TCP")
    }

    #[tokio::test]
    async fn passive_receivers_warn_about_ports_they_cannot_bind() -> TestResult {
        let (udp, _tcp) = hold_udp_and_tcp_port()?;
        let port = udp.local_addr()?.port();
        let mut cfg = daemon_config("http://127.0.0.1:1", &[])?;
        cfg.snmp_trap_receiver_enabled = true;
        cfg.syslog_receiver_enabled = true;
        cfg.netflow_receiver_enabled = true;
        cfg.snmp_trap_receiver_port = port;
        cfg.syslog_receiver_port = port;
        cfg.netflow_receiver_port = port;
        cfg.ipfix_receiver_port = 0;
        cfg.sflow_receiver_port = 0;
        let daemon = ProbeDaemon::new(cfg)?;
        let (logs, _guard) = capture_logs();
        let mut tasks = JoinSet::new();
        daemon
            .spawn_passive_receivers(&mut tasks, &ShutdownController::new().subscribe())
            .await;
        assert!(tasks.is_empty());
        assert_eq!(logs.count("SNMP trap receiver could not bind UDP port"), 1);
        // The syslog warning names both halves that failed.
        assert_eq!(logs.count(SYSLOG_BIND_FAILED), 1);
        assert_eq!(logs.count("udp_err=Some("), 1);
        assert_eq!(logs.count("tcp_err=Some("), 1);
        assert_eq!(logs.count("NetFlow collector could not bind UDP port"), 1);
        Ok(())
    }

    #[tokio::test]
    async fn passive_receivers_start_only_when_enabled() -> TestResult {
        let daemon = ProbeDaemon::new(daemon_config("http://127.0.0.1:1", &[])?)?;
        let mut tasks = JoinSet::new();
        daemon
            .spawn_passive_receivers(&mut tasks, &ShutdownController::new().subscribe())
            .await;
        assert!(tasks.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_placeholder_probe_key_stops_the_daemon_before_any_request() -> TestResult {
        let mut cfg = daemon_config("http://127.0.0.1:1", &[])?;
        cfg.probe_key = "secret".to_string();
        let (runtime, shutdown) = runtime_and_shutdown();
        let err = run_probe_daemon_with_shutdown(cfg, runtime, shutdown.subscribe())
            .await
            .err()
            .unwrap_or_default();
        assert!(
            err.contains("PROBE_KEY is still a shipped placeholder secret"),
            "{err}"
        );
        Ok(())
    }
}
