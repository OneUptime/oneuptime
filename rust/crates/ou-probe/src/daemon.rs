//! Native Rust Probe daemon orchestrator (`ProbeDaemon`).
//!
//! Coordinates:
//! - Startup secret validation & probe registration (`/register` or `/alive`)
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
use crate::monitors::MonitorExecutor;
use crate::receivers::netflow::NetFlowReceiver;
use crate::receivers::snmp_trap::SnmpTrapReceiver;
use crate::receivers::syslog::SyslogReceiver;
use ou_runtime::{RuntimeState, ShutdownSignal};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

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
        })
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

            tasks.spawn(async move {
                let Ok(_permit) = sem.acquire_owned().await else {
                    return;
                };
                let results = exec.execute_monitor_json(&monitor, &pid).await;
                for result in results {
                    let label = format!("monitor {}", result.monitor_id.as_str());
                    if let Err(err) = batcher.enqueue(result, label).await {
                        tracing::warn!(error = %err, "failed to enqueue probe monitor response");
                    }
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
        if let Some(warning) = self.config.inverted_monitor_batching_warning() {
            tracing::warn!("{warning}");
        }

        let probe_id = self
            .client
            .register_or_validate()
            .await
            .map_err(|e| format!("probe registration/validation failed: {e}"))?;
        tracing::info!(%probe_id, "native Rust probe registered");

        // Control HTTP server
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

        // Optional passive receivers (non-fatal bind warnings matching Config.ts)
        if self.start_passive_receivers {
            self.spawn_passive_receivers(&mut bg_tasks, &shutdown).await;
        }

        runtime_state.gate().open();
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
                    if let Err(err) = self.client.send_alive(json!({ "hostname": self.config.hostname })).await {
                        tracing::warn!(error = %err, "probe /alive heartbeat failed");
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
                    tracing::warn!(
                        %bind_addr,
                        udp_err = ?udp_res.err(),
                        tcp_err = ?tcp_res.err(),
                        "syslog receiver could not bind UDP/TCP port"
                    );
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
    use axum::{
        extract::State,
        routing::{get, post},
        Json, Router,
    };
    use ou_config::EnvSource;
    use ou_http_kit::{AllowlistEntry, SsrfPolicy};
    use ou_runtime::ShutdownController;
    use parking_lot::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::net::TcpListener;

    #[derive(Clone, Default)]
    struct DaemonMockState {
        target_url: String,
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
        let target_listener = TcpListener::bind("127.0.0.1:0").await?;
        let target_url = format!("http://{}/ok", target_listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(target_listener, target_app).await;
        });

        let st = DaemonMockState {
            target_url: target_url.clone(),
            ..Default::default()
        };
        let cp_app = Router::new()
            .route(
                "/probe-ingest/alive",
                post(|| async { Json(json!({ "status": "ok" })) }),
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
                    if let Some(arr) = body.get("probeMonitorResponses").and_then(Value::as_array) {
                        st.ingested_monitors.lock().extend(arr.iter().cloned());
                    }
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

        let cp_listener = TcpListener::bind("127.0.0.1:0").await?;
        let cp_base = format!("http://{}", cp_listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(cp_listener, cp_app).await;
        });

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

        let exec = MonitorExecutor::from_config(&cfg).with_ssrf_policy(SsrfPolicy {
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
        tokio::time::sleep(Duration::from_millis(180)).await;
        shutdown.trigger(&gate);
        let msg = task.await??;
        assert!(msg.starts_with("stopped probe 127.0.0.1:"));

        assert_eq!(st.ingested_monitors.lock().len(), 1);
        assert_eq!(st.ingested_monitors.lock()[0]["isOnline"], json!(true));
        assert_eq!(st.ingested_tests.lock().len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn daemon_starts_ingress_and_all_passive_receivers_and_handles_synthetic_and_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let cp_app = Router::new()
            .route(
                "/probe-ingest/alive",
                post(|| async { Json(json!({ "status": "ok" })) }),
            )
            .route(
                "/probe-ingest/monitor/list",
                post(|| async {
                    Json(json!({
                        "data": [{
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
                        }],
                        "count": 1,
                        "skip": 0,
                        "limit": 50
                    }))
                }),
            )
            .route(
                "/probe-ingest/monitor-test/list",
                post(|| async { Json(json!({ "data": [], "count": 0, "skip": 0, "limit": 10 })) }),
            )
            .route(
                "/probe-ingest/probe/response/ingest-batch",
                post(|| async { Json(json!({ "ok": true })) }),
            );
        let cp_listener = TcpListener::bind("127.0.0.1:0").await?;
        let cp_base = format!("http://{}", cp_listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(cp_listener, cp_app).await;
        });

        // Unregistered probe returns Config error on poll
        let unreg_env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", cp_base.as_str()),
            ("PROBE_KEY", "a-strong-random-key-for-unreg"),
            ("REGISTER_PROBE_KEY", "a-strong-random-register-key"),
            ("BIND_HOST", "127.0.0.1"),
        ]);
        let unreg_daemon = ProbeDaemon::new(ProbeConfig::from_env(&unreg_env, None)?)?;
        assert!(unreg_daemon.poll_and_execute_monitors_once().await.is_err());
        assert!(unreg_daemon
            .poll_and_execute_monitor_tests_once()
            .await
            .is_err());

        // Invalid secret rejected by run_probe_daemon_with_shutdown
        let bad_env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:1"),
            ("PROBE_ID", "probe-bad"),
            ("PROBE_KEY", "a-strong-random-key-for-bad"),
            ("BIND_HOST", "127.0.0.1"),
        ]);
        let bad_cfg = ProbeConfig::from_env(&bad_env, None)?;
        let bad_rt = RuntimeState::new("probe", "OneUptime", "18.7.0", "dev");
        let bad_sc = ShutdownController::new();
        assert!(
            run_probe_daemon_with_shutdown(bad_cfg, bad_rt, bad_sc.subscribe())
                .await
                .is_err()
        );

        // Full daemon with ingress + all 3 passive receivers on ephemeral port 0 + inverted batching warning
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", cp_base.as_str()),
            ("PROBE_ID", "probe-daemon-full"),
            ("PROBE_KEY", "a-strong-random-key-for-full-daemon"),
            ("BIND_HOST", "127.0.0.1"),
            ("PROBE_MONITORING_WORKERS", "2"),
            ("PROBE_MONITOR_FETCH_LIMIT", "50"),
            ("PROBE_INGEST_BATCH_SIZE", "200"),
            ("PROBE_INGEST_FLUSH_INTERVAL_MS", "20"),
            ("PROBE_SNMP_TRAP_RECEIVER_ENABLED", "true"),
            ("PROBE_SYSLOG_RECEIVER_ENABLED", "true"),
            ("PROBE_NETFLOW_RECEIVER_ENABLED", "true"),
        ]);
        let free_nf_port = {
            let s = UdpSocket::bind("127.0.0.1:0").await?;
            s.local_addr()?.port()
        };
        let mut cfg = ProbeConfig::from_env(&env, None)?;
        cfg.port = 0;
        cfg.ingress_port = Some(0);
        cfg.snmp_trap_receiver_port = 0;
        cfg.syslog_receiver_port = 0;
        cfg.netflow_receiver_port = free_nf_port;
        cfg.ipfix_receiver_port = 0;
        cfg.sflow_receiver_port = 0;

        let daemon = ProbeDaemon::new(cfg)?
            .with_intervals(Duration::from_millis(30), Duration::from_millis(40))
            .with_passive_receivers(true);

        let rt_state = RuntimeState::new("probe", "OneUptime", "18.7.0", "dev");
        let shutdown = ShutdownController::new();
        let sig = shutdown.subscribe();
        let gate = rt_state.gate().clone();

        let task =
            tokio::spawn(async move { Box::pin(daemon.run_with_shutdown(rt_state, sig)).await });
        tokio::time::sleep(Duration::from_millis(120)).await;
        shutdown.trigger(&gate);
        let msg = task.await??;
        assert!(msg.starts_with("stopped probe 127.0.0.1:"));
        Ok(())
    }
}
