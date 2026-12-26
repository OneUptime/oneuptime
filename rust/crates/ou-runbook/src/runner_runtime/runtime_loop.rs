//! Concurrent Runner runtime loops (metrics, Prometheus, OTLP export, heartbeat, job polling, code-fix polling).

use super::*;
use crate::code_agent::{AiAgentCheckIn, CodeFixBackendClient, RUNNER_SANDBOX_HOST_INFO_KEY};
use crate::governance::{RunbookStepType, RunnerJobOrigin};
use crate::js_step_sandbox::GLOBAL_RUNNER_SANDBOX_HOST_INFO_KEY;
use crate::step_dirs::{reclaim_step_dirs, reclaim_workspaces, remove_step_dirs};
use axum::{routing::get, Router};
use chrono::Utc;
use ou_log_redaction::redact_log_string;
use ou_runtime::app_metrics::process;
use ou_runtime::fleet_logs::{this_process, CheckInLines};
use ou_runtime::listen::{address, listen};
use ou_runtime::log_level::{apply_raised_log_level, LogLevelSwitch, RaiseApplied};
use ou_runtime::own_telemetry::{
    describe_serve_failure, OwnTelemetryCollector, OWN_TELEMETRY_INTERNAL_TARGET,
};
use ou_security::GLOBAL_AI_AGENT_GONE_MESSAGE;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{watch, Semaphore};

/// After how many heartbeats in a row that refused its key an in-cluster Runner registers again
/// (Node's `REREGISTER_AFTER_REJECTED_HEARTBEATS`): somebody reset the key, or deleted the Runner.
const REGISTERS_AGAIN_AFTER_REFUSALS: u32 = 3;
/// How often it tries before it goes on with the key it has, until as many heartbeats are
/// refused again (`REREGISTER_MAX_ATTEMPTS`).
const REGISTERS_AGAIN_MAX_ATTEMPTS: u32 = 5;
/// The longest a registration waits before it is tried again, whatever the server asks for: the
/// Runner in its way may sign off sooner (`kubernetesAgentMaxRetryIntervalInSeconds`).
const MAX_REGISTRATION_WAIT: Duration = Duration::from_secs(60);
/// How often the Runner looks for the workspaces of code fixes that a killed one left behind
/// (Node's `WORKSPACE_CLEANUP_INTERVAL_MS`).
const WORKSPACE_SWEEP_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// How long a Runner that is told to stop waits for the answer to its registration
/// (`HEARTBEAT_STOP_MAX_WAIT_MS`).
const REGISTRATION_ANSWER_WAIT: Duration = Duration::from_secs(5);

/// Production Runner runtime orchestrating all 3 concurrent loops (`Heartbeat`,
/// `PollRunbookWork`, and `PollCodeFixWork`), legacy kubernetes-agent registration
/// when configured, optional OTLP self-telemetry export, and the `/metrics` server.
#[derive(Debug)]
pub struct RunnerRuntime {
    config: RunnerConfig,
    registration_mode: RunnerRegistrationMode,
    ingest_client: Option<RunnerIngestClient>,
    code_fix_client: Option<CodeFixBackendClient>,
    code_fix_poll_interval: Duration,
    workspace_sweep_interval: Duration,
    executor: Arc<RunnerStepExecutor>,
    metrics: Arc<RunnerMetricsState>,
    otlp_exporter: Option<RunnerOtlpExporter>,
    telemetry_collector: Option<OwnTelemetryCollector>,
    /// The logs a raise for the global Runner reaches: this process's (`None`),
    /// or a test's.
    raised_logs: Option<LogLevelSwitch>,
}

impl RunnerRuntime {
    /// Constructs a ready-to-run `RunnerRuntime` from `RunnerConfig`.
    pub fn from_config(config: RunnerConfig) -> Result<Self, RunnerRuntimeError> {
        let registration_mode = config.validate_registration()?;
        let (ingest_client, code_fix_client, executor) = match &registration_mode {
            RunnerRegistrationMode::Static {
                runner_id,
                runner_key,
            } => {
                let executor =
                    Arc::new(RunnerStepExecutor::new(config.clone(), runner_key.clone()));
                let ingest_client = RunnerIngestClient::trusting(
                    &config.oneuptime_url,
                    *runner_id,
                    runner_key.clone(),
                    &executor.trust_roots,
                    &config.runner_version,
                )?;
                let code_fix_client = if config.takes_code_fixes() {
                    Some(
                        CodeFixBackendClient::trusting(
                            &config.oneuptime_url,
                            runner_id.to_string(),
                            runner_key.clone(),
                            &executor.trust_roots,
                            &config.runner_version,
                        )
                        .map_err(|err| RunnerRuntimeError::Config(err.to_string()))?,
                    )
                } else {
                    None
                };
                (Some(ingest_client), code_fix_client, executor)
            }
            RunnerRegistrationMode::KubernetesAgent { .. } => {
                // Validate ONEUPTIME_URL scheme up front before starting any loops.
                let _ = build_runner_http_client(&config.oneuptime_url, None, "")?;
                let executor = Arc::new(RunnerStepExecutor::new(config.clone(), String::new()));
                (None, None, executor)
            }
        };
        let otlp_exporter = RunnerOtlpExporter::from_config(&config, &executor.trust_roots);
        let metrics = Arc::new(RunnerMetricsState::new(
            executor.standing.capabilities(),
            code_fix_client.clone(),
        ));
        Ok(Self {
            config,
            registration_mode,
            ingest_client,
            code_fix_client,
            code_fix_poll_interval: Duration::from_millis(DEFAULT_CODE_FIX_POLL_INTERVAL_MS),
            workspace_sweep_interval: WORKSPACE_SWEEP_INTERVAL,
            executor,
            metrics,
            otlp_exporter,
            telemetry_collector: None,
            raised_logs: None,
        })
    }

    /// Attaches an [`OwnTelemetryCollector`] (typically installed into the process
    /// tracing subscriber via `ou_runtime::init_tracing_with_collector`) so captured
    /// Runner logs and spans are periodically flushed to OTLP `/v1/logs` and `/v1/traces`.
    pub fn with_telemetry_collector(mut self, collector: OwnTelemetryCollector) -> Self {
        self.telemetry_collector = Some(collector);
        self
    }

    /// Applies the raises its heartbeats are answered with to `switch`'s logs
    /// rather than this process's (for tests).
    pub fn with_raised_logs(mut self, switch: LogLevelSwitch) -> Self {
        self.raised_logs = Some(switch);
        self
    }

    /// Logs at the level a heartbeat's answer says now (Node's Heartbeat job,
    /// #12835): one a master admin raised for the global Runner, until it ends,
    /// or `LOG_LEVEL`; through `raised_logs` when a test gave them, else this
    /// process's.
    fn follow_raised_log_level(
        raised_logs: Option<&LogLevelSwitch>,
        reply: &RunnerHeartbeatReply,
    ) -> RaiseApplied {
        let raise = reply.raised_log_level.as_ref();
        match raised_logs {
            Some(switch) => switch.apply(raise),
            None => apply_raised_log_level(raise),
        }
    }

    /// Overrides the `PollCodeFixWork` polling interval (defaults to 60 seconds).
    pub fn with_code_fix_poll_interval(mut self, interval: Duration) -> Self {
        self.code_fix_poll_interval = interval.max(Duration::from_millis(25));
        self
    }

    /// Looks for the workspaces a killed Runner left behind this often, rather than every hour
    /// (for tests).
    pub fn with_workspace_sweep_interval(mut self, interval: Duration) -> Self {
        self.workspace_sweep_interval = interval.max(Duration::from_millis(25));
        self
    }

    /// Returns shared metrics state.
    pub fn metrics(&self) -> Arc<RunnerMetricsState> {
        self.metrics.clone()
    }

    /// Runs the Runner loops and `/metrics` server until `shutdown_rx` signals `true`,
    /// then sends a clean `/runner-ingest/disconnect`.
    pub fn run_until(
        self,
        shutdown_rx: watch::Receiver<bool>,
    ) -> BoxedFuture<'static, Result<(), RunnerRuntimeError>> {
        Box::pin(self.run_loops(shutdown_rx))
    }

    async fn run_loops(
        self,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> Result<(), RunnerRuntimeError> {
        // A token never outlives the Runner that wrote it by more than one
        // restart: what a step of a Runner killed mid-step (an OOM, a node
        // drain, a SIGKILL) left on disk goes before anything runs.
        reclaim_step_dirs(&self.config.temp_dir);

        let started_at = Instant::now();
        let port = self.config.metrics_port;
        let listener = listen(EVERY_ADDRESS, port).await.map_err(|e| {
            RunnerRuntimeError::Bind(format!("{}: {e}", address(EVERY_ADDRESS, port)))
        })?;

        let metrics_router = build_metrics_router(self.metrics.clone());
        let mut srv_shutdown = shutdown_rx.clone();
        let mut metrics_task = tokio::spawn(async move {
            let _ = axum::serve(listener, metrics_router)
                .with_graceful_shutdown(async move {
                    wait_for_shutdown(&mut srv_shutdown).await;
                })
                .await;
        });

        let _measuring = (self.config.prometheus_port.is_some() || self.otlp_exporter.is_some())
            .then(process::measure);
        let mut prometheus_task = self.spawn_prometheus_endpoint(shutdown_rx.clone()).await;

        if self.config.profiling.enabled {
            if let Some(ref server_address) = self.config.profiling.server_address {
                tracing::warn!(
                    target: OWN_TELEMETRY_INTERNAL_TARGET,
                    server_address = %server_address,
                    "Profiling enabled for service: {} -> {}, but the native continuous profiler is unavailable in the Rust Runner build. Continuing without profiling.",
                    self.config.otlp_service_name,
                    server_address
                );
            }
        }

        let standing = self.executor.standing.clone();
        let otlp_metrics_task = self.spawn_otlp_export_task(started_at, shutdown_rx.clone());

        let Some(ingest_client) = self.establish_ingest_client(&mut shutdown_rx).await? else {
            drain_background_tasks(
                otlp_metrics_task,
                &mut prometheus_task,
                &mut metrics_task,
                &self.config.temp_dir,
                None,
            )
            .await;
            return Ok(());
        };

        let concurrency_sem = Arc::new(Semaphore::new(self.config.concurrency));
        let code_fix_sem = Arc::new(Semaphore::new(1));
        let mut hb_interval =
            tokio::time::interval(Duration::from_millis(self.config.heartbeat_interval_ms));
        let mut code_fix_interval = tokio::time::interval(self.code_fix_poll_interval);
        code_fix_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut workspace_sweep = tokio::time::interval(self.workspace_sweep_interval);

        let poll_sleep = tokio::time::sleep(Duration::ZERO);
        tokio::pin!(poll_sleep);

        let mut heartbeat_state = HeartbeatLoopState {
            last_error: None,
            tried_as_ai_agent_after: None,
            log_lines: CheckInLines::of(this_process()),
        };
        let mut claim_state = ClaimLoopState::default();
        // Nothing is taken before OneUptime has said what this Runner is, as Node's
        // Runner takes nothing before it is registered: one that is global and does
        // not know it yet would run every project's steps as if they were its own
        // project's, without what keeps them apart. A Runner that has registered was
        // told so there.
        let mut is_told_what_it_is = self.ingest_client.is_none();
        let mut unanswered_heartbeats: u32 = 0;
        let mut refusals_in_a_row: u32 = 0;

        loop {
            tokio::select! {
                // A stop that has come wins over the intervals' ticks (both ready at once on
                // the first pass), so no job is claimed after it.
                biased;
                _ = wait_for_shutdown(&mut shutdown_rx) => {
                    break;
                }
                _ = workspace_sweep.tick() => {
                    let (temp_dir, turn) = (self.config.temp_dir.clone(), code_fix_sem.clone());
                    tokio::spawn(async move {
                        // Between two code fixes: none is cloned while room is made on the disk.
                        if let Ok(_turn) = turn.acquire_owned().await {
                            reclaim_workspaces(temp_dir).await;
                        }
                    });
                }
                _ = hb_interval.tick() => {
                    let sent = self
                        .send_heartbeat_tick(&ingest_client, &standing, &mut heartbeat_state)
                        .await;
                    if let Err(error) = sent {
                        refusals_in_a_row += u32::from(is_key_refused(&error));
                        if !is_told_what_it_is {
                            self.try_as_an_ai_agent(&error, &standing, &mut heartbeat_state).await;
                        }
                        if !is_told_what_it_is && !standing.is_ai_agent() {
                            // Asked again soon, not a whole interval later: a Runner that
                            // starts before its server has work waiting for it.
                            unanswered_heartbeats = unanswered_heartbeats.saturating_add(1);
                            hb_interval.reset_after(self.delay_after_failures(unanswered_heartbeats));
                        }
                    } else {
                        is_told_what_it_is = true;
                        refusals_in_a_row = 0;
                    }
                    if refusals_in_a_row >= REGISTERS_AGAIN_AFTER_REFUSALS {
                        refusals_in_a_row = 0;
                        self.register_again(&ingest_client, &mut shutdown_rx).await;
                        // Counted from now on: the heartbeats that were due meanwhile are not
                        // sent all at once.
                        hb_interval.reset();
                    }
                }
                _ = &mut poll_sleep, if is_told_what_it_is => {
                    let next_delay = self
                        .poll_and_spawn_runbook_jobs(
                            &ingest_client,
                            &standing,
                            &concurrency_sem,
                            &shutdown_rx,
                            &mut claim_state,
                        )
                        .await;
                    poll_sleep
                        .as_mut()
                        .reset(tokio::time::Instant::now() + next_delay);
                }
                _ = code_fix_interval.tick(), if (is_told_what_it_is || standing.is_ai_agent()) && self.code_fix_client.is_some() => {
                    self.spawn_code_fix_poll_if_ready(&standing, &code_fix_sem);
                }
            }
        }

        drain_background_tasks(
            otlp_metrics_task,
            &mut prometheus_task,
            &mut metrics_task,
            &self.config.temp_dir,
            Some(&ingest_client),
        )
        .await;
        Ok(())
    }

    async fn spawn_prometheus_endpoint(
        &self,
        mut prom_shutdown: watch::Receiver<bool>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        // Optional dedicated Prometheus scrape endpoint (`OPENTELEMETRY_PROMETHEUS_PORT`,
        // matching Node's `PrometheusMetricsEndpoint.ts` & `ou-app/src/own_telemetry.rs`).
        let port = self.config.prometheus_port?;
        if self.config.disable_telemetry {
            return None;
        }
        let host = self.config.prometheus_host.as_str();
        match listen(host, port).await {
            Ok(prom_listener) => {
                let prom_router = Router::new()
                    .route("/metrics", get(handle_prometheus_metrics))
                    .with_state(self.metrics.clone());
                tracing::info!(
                    target: OWN_TELEMETRY_INTERNAL_TARGET,
                    %host,
                    port,
                    "serving Runner's own metrics for Prometheus at /metrics"
                );
                Some(tokio::spawn(async move {
                    let _ = axum::serve(prom_listener, prom_router)
                        .with_graceful_shutdown(async move {
                            wait_for_shutdown(&mut prom_shutdown).await;
                        })
                        .await;
                }))
            }
            Err(err) => {
                tracing::warn!(
                    target: OWN_TELEMETRY_INTERNAL_TARGET,
                    "{}",
                    describe_serve_failure(port, &err)
                );
                None
            }
        }
    }

    fn spawn_otlp_export_task(
        &self,
        started_at: Instant,
        mut otlp_shutdown: watch::Receiver<bool>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        // Optional OTLP periodic metrics & collector log/span exporter task (#14100).
        let exporter = self.otlp_exporter.clone()?;
        let metrics = self.metrics.clone();
        let collector = self.telemetry_collector.clone();
        Some(tokio::spawn(async move {
            let mut metrics_ticker = tokio::time::interval(exporter.metric_export_interval());
            metrics_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // First tick waits one interval so startup work isn't blocked.
            metrics_ticker.tick().await;
            let mut collector_ticker = tokio::time::interval(OTLP_LOG_SPAN_FLUSH_INTERVAL);
            collector_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut last_err: Option<String> = None;
            loop {
                tokio::select! {
                    biased;
                    _ = wait_for_shutdown(&mut otlp_shutdown) => {
                        // Final flush on shutdown (matching Node's GracefulShutdown OTLP flush).
                        let uptime = started_at.elapsed().as_secs_f64();
                        if let Err(err) = exporter.export_metrics_once(&metrics, uptime).await {
                            tracing::warn!(target: OWN_TELEMETRY_INTERNAL_TARGET, error = %err, "Runner final OTLP metrics flush failed");
                        }
                        if let Some(ref collector) = collector {
                            if let Err(err) = exporter.flush_collector(collector).await {
                                tracing::warn!(target: OWN_TELEMETRY_INTERNAL_TARGET, error = %err, "Runner final OTLP logs/traces flush failed");
                            }
                        }
                        break;
                    }
                    _ = metrics_ticker.tick() => {
                        let uptime = started_at.elapsed().as_secs_f64();
                        match exporter.export_metrics_once(&metrics, uptime).await {
                            Ok(()) => {
                                if last_err.take().is_some() {
                                    tracing::info!(target: OWN_TELEMETRY_INTERNAL_TARGET, "Runner OTLP metrics export recovered.");
                                }
                            }
                            Err(err) => {
                                if last_err.as_deref() != Some(err.as_str()) {
                                    tracing::warn!(target: OWN_TELEMETRY_INTERNAL_TARGET, error = %err, "Runner OTLP metrics export failed");
                                    last_err = Some(err);
                                }
                            }
                        }
                    }
                    _ = collector_ticker.tick(), if collector.is_some() => {
                        if let Some(ref collector) = collector {
                            if let Err(err) = exporter.flush_collector(collector).await {
                                tracing::debug!(target: OWN_TELEMETRY_INTERNAL_TARGET, error = %err, "Runner OTLP logs/traces flush failed");
                            }
                        }
                    }
                }
            }
        }))
    }

    async fn establish_ingest_client(
        &self,
        shutdown_rx: &mut watch::Receiver<bool>,
    ) -> Result<Option<RunnerIngestClient>, RunnerRuntimeError> {
        // Establish RunnerIngestClient: immediately for static credentials, or via
        // `/runner-ingest/register-kubernetes-agent` retry loop for deprecated
        // kubernetes-agent Helm charts 14.0.2–14.0.8 (Finding 10).
        if let Some(ref client) = self.ingest_client {
            return Ok(Some(client.clone()));
        }
        let RunnerRegistrationMode::KubernetesAgent {
            ref cluster_name,
            ref ingestion_key,
        } = self.registration_mode
        else {
            return Err(RunnerRuntimeError::Config(
                RUNNER_ID_NOT_SET_MESSAGE.to_string(),
            ));
        };
        tracing::warn!(
            cluster = %cluster_name,
            "{KUBERNETES_AGENT_REGISTRATION_DEPRECATED_WARNING}"
        );
        let Some(identity) = self
            .register(cluster_name, ingestion_key, None, shutdown_rx)
            .await
        else {
            return Ok(None);
        };
        RunnerIngestClient::trusting(
            &self.config.oneuptime_url,
            identity.runner_id,
            identity.runner_key,
            &self.executor.trust_roots,
            &self.config.runner_version,
        )
        .map(Some)
    }

    /// Registers an in-cluster Runner again whose key OneUptime refuses, with the key it had;
    /// what it is running goes on with the new one (Node's `HeartbeatLoop.onRejected`). A Runner
    /// of a project's own has the key an operator gave it, and nothing to register with.
    async fn register_again(
        &self,
        ingest_client: &RunnerIngestClient,
        shutdown_rx: &mut watch::Receiver<bool>,
    ) {
        let RunnerRegistrationMode::KubernetesAgent {
            ref cluster_name,
            ref ingestion_key,
        } = self.registration_mode
        else {
            return;
        };
        tracing::warn!(
            cluster = %cluster_name,
            "OneUptime refuses this Runner's heartbeats ({REGISTERS_AGAIN_AFTER_REFUSALS} in a row): registering the Kubernetes agent's Runner again with the ingestion key"
        );
        let key = ingest_client.runner_key();
        let registered = self
            .register(cluster_name, ingestion_key, Some(&key), shutdown_rx)
            .await;
        if let Some(identity) = registered {
            ingest_client.goes_on_as(identity.runner_id, identity.runner_key);
        }
    }

    /// Registers this in-cluster Runner: a Runner that has no key yet until it is answered, one
    /// that shows the key it had (`previous_key`) a few times. None when it was not registered,
    /// or is told to stop.
    async fn register(
        &self,
        cluster_name: &str,
        ingestion_key: &str,
        previous_key: Option<&str>,
        shutdown_rx: &mut watch::Receiver<bool>,
    ) -> Option<RegisteredKubernetesAgentIdentity> {
        let standing = &self.executor.standing;
        let posture = self.executor.kubernetes_posture().await;
        let mut reg_failures: u32 = 0;
        let mut last_reg_error: Option<String> = None;
        while !*shutdown_rx.borrow() {
            let registration = RunnerIngestClient::register_kubernetes_agent(
                &self.config.oneuptime_url,
                cluster_name,
                ingestion_key,
                &self.config.runner_version,
                &posture,
                previous_key,
                Some(&self.executor.trust_roots),
            );
            match answer_or_stop(registration, shutdown_rx).await? {
                Ok(identity) => {
                    self.executor.set_runner_key(identity.runner_key.clone());
                    standing.note_heartbeat(&RunnerHeartbeatReply {
                        capabilities: identity.capabilities,
                        is_global_runner: Some(false),
                        raised_log_level: None,
                    });
                    *self.metrics.capabilities.write() = standing.capabilities();
                    self.metrics.note_heartbeat_answered();
                    tracing::info!(
                        runner_id = %identity.runner_id,
                        cluster = %cluster_name,
                        binding_state = identity.binding_state.as_deref().unwrap_or("unknown"),
                        "Registered legacy kubernetes-agent Runner with OneUptime"
                    );
                    return Some(identity);
                }
                Err(err) => {
                    reg_failures = reg_failures.saturating_add(1);
                    self.metrics.note_heartbeat_failed(&err.message);
                    if last_reg_error.as_deref() != Some(err.message.as_str()) {
                        tracing::warn!(
                            cluster = %cluster_name,
                            status = ?err.status,
                            reason = ?err.reason,
                            error = %err.message,
                            "Legacy kubernetes-agent Runner registration failed; retrying"
                        );
                        last_reg_error = Some(err.message.clone());
                    }
                    if previous_key.is_some() && reg_failures >= REGISTERS_AGAIN_MAX_ATTEMPTS {
                        tracing::error!(
                            cluster = %cluster_name,
                            "Could not register the Kubernetes agent's Runner again after {REGISTERS_AGAIN_MAX_ATTEMPTS} attempts. It goes on with the key it has and tries again while OneUptime refuses it. Check oneuptime.apiKey on the Kubernetes agent chart."
                        );
                        return None;
                    }
                    let wait = err.retry_after.map_or_else(
                        || self.delay_after_failures(reg_failures),
                        |asked| asked.min(MAX_REGISTRATION_WAIT),
                    );
                    tokio::select! {
                        biased;
                        _ = wait_for_shutdown(shutdown_rx) => return None,
                        () = tokio::time::sleep(wait) => {}
                    }
                }
            }
        }
        None
    }

    /// How long to wait after `failures` tries in a row that failed: the poll
    /// interval first, then twice as long each time, a minute at most.
    fn delay_after_failures(&self, failures: u32) -> Duration {
        compute_next_poll_delay_ms(
            self.config.poll_interval_ms,
            failures,
            0,
            None,
            rand::thread_rng().gen(),
        )
    }

    /// Sends one heartbeat and takes in what OneUptime says, or tells why it said nothing.
    async fn send_heartbeat_tick(
        &self,
        ingest_client: &RunnerIngestClient,
        standing: &RunnerStanding,
        state: &mut HeartbeatLoopState,
    ) -> Result<(), RunnerRuntimeError> {
        // What the server says replaces what it said before; an
        // answer that says nothing of one leaves it (Node's
        // Heartbeat job). The executor reads the same standing.
        let mut host_info = self.executor.host_info().await;
        // Where the commands of code fixes run, which an in-cluster Runner never takes.
        if !self.config.is_kubernetes_agent_mode {
            let report = self
                .config
                .sandbox_driver(standing.is_global_runner())
                .capability_report();
            host_info.insert(RUNNER_SANDBOX_HOST_INFO_KEY.to_string(), json!(report));
        }
        // A global Runner says how it keeps each project's JavaScript steps apart:
        // whether a step gets a user of its own and no network, and why not. Decided
        // once, as soon as the server says this is a global Runner, so the Admin
        // Dashboard's Global Runners page can say when a step gets less, and what to
        // change (Node's Heartbeat getHostInfo).
        if standing.is_global_runner() {
            if let Some(report) = self.executor.js_evaluator.sandbox_report().await {
                host_info.insert(GLOBAL_RUNNER_SANDBOX_HOST_INFO_KEY.to_string(), report);
            }
        }
        // What a global Runner warned of is shown in OneUptime Health. What a project's own
        // Runner logs stays with its project, also where its host calls it a global one.
        let log_lines = if standing.is_said_to_be_global() {
            let hostname = host_info.get("hostname").and_then(Value::as_str);
            state.log_lines.read(hostname.unwrap_or_default())
        } else {
            None
        };
        match ingest_client
            .heartbeat(
                &self.config.runner_version,
                Value::Object(host_info),
                self.config.takes_code_fixes(),
                log_lines,
            )
            .await
        {
            Ok(reply) => {
                state.log_lines.were_taken();
                if state.last_error.take().is_some() {
                    tracing::info!("Runner heartbeat recovered.");
                }
                self.metrics.note_heartbeat_answered();
                standing.note_heartbeat(&reply);
                Self::follow_raised_log_level(self.raised_logs.as_ref(), &reply);
                *self.metrics.capabilities.write() = standing.capabilities();
                Ok(())
            }
            Err(err) => {
                self.metrics.note_heartbeat_failed(err.reason());
                let explanation = err.explanation();
                if state.last_error.as_deref() != Some(explanation) {
                    tracing::warn!(error = %explanation, "Runner heartbeat failed");
                    state.last_error = Some(explanation.to_string());
                }
                Err(err)
            }
        }
    }

    /// Tries the Runner's ID and key as an AI agent's, when `error` refused them as a Runner's:
    /// a container from before Runners has an AI agent's, and goes on doing its code fixes
    /// (Node's `_registerRunner`). They are tried once for each refusal, and with every
    /// heartbeat while they are taken, which tells OneUptime that the agent is there.
    async fn try_as_an_ai_agent(
        &self,
        error: &RunnerRuntimeError,
        standing: &RunnerStanding,
        state: &mut HeartbeatLoopState,
    ) {
        let Some(client) = self.code_fix_client.as_ref() else {
            return;
        };
        let refusal = error.explanation();
        let is_tried = state.tried_as_ai_agent_after.as_deref() == Some(refusal);
        if !is_key_refused(error) || (is_tried && !standing.is_ai_agent()) {
            return;
        }
        let is_ai_agent = match client.check_in_as_ai_agent().await {
            AiAgentCheckIn::Taken => true,
            AiAgentCheckIn::Refused(said) => {
                if said.as_deref() == Some(GLOBAL_AI_AGENT_GONE_MESSAGE) {
                    tracing::warn!("{GLOBAL_AI_AGENT_GONE_MESSAGE}");
                }
                false
            }
            AiAgentCheckIn::NoAnswer => return,
        };
        state.tried_as_ai_agent_after = Some(refusal.to_string());
        if is_ai_agent {
            self.metrics.note_heartbeat_answered();
        }
        if !standing.note_ai_agent(is_ai_agent) {
            return;
        }
        *self.metrics.capabilities.write() = standing.capabilities();
        if is_ai_agent {
            tracing::warn!("Registered with legacy AI Agent credentials. Create a Runner under Runbooks > Runners and switch to its id and key \u{2014} runbook execution needs one.");
        } else {
            tracing::warn!("OneUptime no longer takes the ID and key of the AI agent this Runner was started with. Create a Runner under Runbooks > Runners and switch to its ID and key.");
        }
    }

    async fn poll_and_spawn_runbook_jobs(
        &self,
        ingest_client: &RunnerIngestClient,
        standing: &RunnerStanding,
        concurrency_sem: &Arc<Semaphore>,
        shutdown_rx: &watch::Receiver<bool>,
        state: &mut ClaimLoopState,
    ) -> Duration {
        let caps = standing.capabilities();
        let mut origins = Vec::new();
        if caps.can_run_runbooks {
            origins.push(RunnerJobOrigin::Runbook);
        }
        if caps.can_run_ai_commands {
            origins.push(RunnerJobOrigin::AiRemediation);
            origins.push(RunnerJobOrigin::AiInvestigation);
        }
        if origins.is_empty() {
            state.consecutive_claim_failures = 0;
            state.consecutive_empty_polls = 0;
            return Duration::from_millis(self.config.poll_interval_ms);
        }

        let step_types = if standing.is_global_runner() {
            vec![RunbookStepType::JavaScript]
        } else if self.config.is_kubernetes_agent_mode {
            vec![RunbookStepType::Kubectl, RunbookStepType::Kubernetes]
        } else {
            vec![
                RunbookStepType::JavaScript,
                RunbookStepType::Bash,
                RunbookStepType::Ssh,
                RunbookStepType::Kubernetes,
                RunbookStepType::Kubectl,
                RunbookStepType::McpProxy,
            ]
        };

        let mut claimed_in_tick: usize = 0;
        let mut had_error = false;
        let mut last_retry_after: Option<Duration> = None;

        // Fill ALL available concurrency slots per tick (Node's PollRunbookWork.ts).
        while let Ok(permit) = concurrency_sem.clone().try_acquire_owned() {
            if *shutdown_rx.borrow() {
                drop(permit);
                break;
            }
            match ingest_client
                .send_claim_for_loop(&origins, &step_types)
                .await
            {
                Ok(Some(job)) => {
                    if state.last_claim_error.take().is_some() {
                        tracing::info!("Runner claim-next-job recovered.");
                    }
                    claimed_in_tick += 1;
                    self.spawn_claimed_runbook_job(ingest_client.clone(), job, permit);
                }
                Ok(None) => {
                    if state.last_claim_error.take().is_some() {
                        tracing::info!("Runner claim-next-job recovered.");
                    }
                    drop(permit);
                    break;
                }
                Err(failure) => {
                    drop(permit);
                    had_error = true;
                    state.consecutive_claim_failures =
                        state.consecutive_claim_failures.saturating_add(1);
                    state.consecutive_empty_polls = 0;
                    last_retry_after = failure.retry_after;
                    if state.last_claim_error.as_deref() != Some(failure.message.as_str()) {
                        tracing::warn!(
                            error = %failure.message,
                            non_retryable = failure.non_retryable,
                            retry_after_secs = failure.retry_after.map(|d| d.as_secs()),
                            "Runner claim-next-job failed"
                        );
                        state.last_claim_error = Some(failure.message);
                    }
                    break;
                }
            }
        }

        if !had_error {
            state.consecutive_claim_failures = 0;
            last_retry_after = None;
            if claimed_in_tick > 0 || concurrency_sem.available_permits() == 0 {
                state.consecutive_empty_polls = 0;
            } else {
                state.consecutive_empty_polls = state.consecutive_empty_polls.saturating_add(1);
            }
        }

        let jitter: f64 = rand::thread_rng().gen();
        compute_next_poll_delay_ms(
            self.config.poll_interval_ms,
            state.consecutive_claim_failures,
            state.consecutive_empty_polls,
            last_retry_after,
            jitter,
        )
    }

    fn spawn_claimed_runbook_job(
        &self,
        client: RunnerIngestClient,
        job: ClaimedRunnerJob,
        permit: tokio::sync::OwnedSemaphorePermit,
    ) {
        let executor = self.executor.clone();
        let metrics = self.metrics.clone();
        let otlp = self.otlp_exporter.clone();
        let job_hb = Duration::from_millis(self.config.job_heartbeat_interval_ms);
        let job_id_str = job.job_id.to_string();
        let subtype = job.step_type.name();
        let span = tracing::info_span!(
            "runner.job",
            job.kind = "runbook",
            job.subtype = %subtype,
            runner.job.id = %job_id_str,
        );
        metrics.active_jobs.fetch_add(1, Ordering::Relaxed);
        tokio::spawn(
            async move {
                let _permit = permit;
                let start_time = Utc::now();
                let (step_ok, step_err, delivered) =
                    run_claimed_job_detailed(&client, &executor, job, job_hb).await;
                let end_time = Utc::now();
                metrics.active_jobs.fetch_sub(1, Ordering::Relaxed);
                metrics.completed_jobs.fetch_add(1, Ordering::Relaxed);
                let (outcome, err_msg) = match delivered {
                    Ok(_) if step_ok => ("success", None),
                    Ok(_) => {
                        metrics.failed_jobs.fetch_add(1, Ordering::Relaxed);
                        ("failed", step_err)
                    }
                    Err(err) => {
                        metrics.failed_jobs.fetch_add(1, Ordering::Relaxed);
                        tracing::warn!(
                            job_id = %job_id_str,
                            error = %err,
                            "Runner failed to deliver job result"
                        );
                        ("error", Some(err.to_string()))
                    }
                };
                let err_msg = err_msg.map(|why| redact_log_string(&why));
                if let Some(exporter) = otlp {
                    if let Err(err) = exporter
                        .export_job_span(
                            "runbook",
                            subtype,
                            &job_id_str,
                            outcome,
                            err_msg.as_deref(),
                            start_time,
                            end_time,
                        )
                        .await
                    {
                        tracing::debug!(
                            target: OWN_TELEMETRY_INTERNAL_TARGET,
                            job_id = %job_id_str,
                            error = %err,
                            "Runner OTLP span export failed"
                        );
                    }
                    let (sev_num, sev_txt, msg) = if outcome == "success" {
                        (
                            9u8,
                            "INFO",
                            format!("Runner completed runbook/{subtype} job {job_id_str}"),
                        )
                    } else {
                        (
                            17u8,
                            "ERROR",
                            format!(
                                "Runner failed runbook/{subtype} job {job_id_str}: {}",
                                err_msg.as_deref().unwrap_or("Runner job failed")
                            ),
                        )
                    };
                    let _ = exporter
                        .export_log_event(
                            sev_num,
                            sev_txt,
                            &msg,
                            &[
                                ("job.kind", "runbook"),
                                ("job.subtype", subtype),
                                ("runner.job.id", job_id_str.as_str()),
                                ("runner.job.outcome", outcome),
                            ],
                        )
                        .await;
                }
            }
            .instrument(span),
        );
    }

    fn spawn_code_fix_poll_if_ready(
        &self,
        standing: &Arc<RunnerStanding>,
        code_fix_sem: &Arc<Semaphore>,
    ) {
        if !standing.capabilities().can_run_code_fix_tasks {
            return;
        }
        let Ok(permit) = code_fix_sem.clone().try_acquire_owned() else {
            return;
        };
        if let Some(client) = self.code_fix_client.clone() {
            let cfg = self.config.clone();
            let st = standing.clone();
            let metrics = self.metrics.clone();
            let otlp = self.otlp_exporter.clone();
            tokio::spawn(async move {
                let _permit = permit;
                let start_time = Utc::now();
                metrics.active_jobs.fetch_add(1, Ordering::Relaxed);
                let ran = poll_code_fix_work_once(&client, &cfg, &st).await;
                let end_time = Utc::now();
                metrics.active_jobs.fetch_sub(1, Ordering::Relaxed);
                match ran {
                    Ok(Some(outcome)) => {
                        metrics.completed_jobs.fetch_add(1, Ordering::Relaxed);
                        let is_err = outcome.reported_status == "Error";
                        if is_err {
                            metrics.failed_jobs.fetch_add(1, Ordering::Relaxed);
                        }
                        if let Some(exporter) = otlp {
                            let subtype = serde_json::to_value(outcome.task_type)
                                .ok()
                                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                                .unwrap_or_else(|| format!("{:?}", outcome.task_type));
                            let status_label = match outcome.reported_status.as_str() {
                                "Error" => "error",
                                "NoFixFound" => "no_fix_found",
                                _ => "success",
                            };
                            let _ = exporter
                                .export_job_span(
                                    "code_fix",
                                    &subtype,
                                    &outcome.task_id,
                                    status_label,
                                    outcome.error_message.as_deref(),
                                    start_time,
                                    end_time,
                                )
                                .await;
                        }
                    }
                    Ok(None) => {}
                    Err(err) => {
                        tracing::warn!(error = %err, "Runner code-fix poll failed");
                    }
                }
            });
        }
    }
}

/// What the loop keeps from one heartbeat to the next.
struct HeartbeatLoopState {
    last_error: Option<String>,
    /// The refusal after which the Runner's ID and key were last tried as an AI agent's.
    tried_as_ai_agent_after: Option<String>,
    log_lines: CheckInLines,
}

#[derive(Default)]
struct ClaimLoopState {
    last_claim_error: Option<String>,
    consecutive_claim_failures: u32,
    consecutive_empty_polls: u32,
}

async fn drain_background_tasks(
    otlp_metrics_task: Option<tokio::task::JoinHandle<()>>,
    prometheus_task: &mut Option<tokio::task::JoinHandle<()>>,
    metrics_task: &mut tokio::task::JoinHandle<()>,
    temp_dir: &Path,
    ingest_client: Option<&RunnerIngestClient>,
) {
    if let Some(mut task) = otlp_metrics_task {
        if tokio::time::timeout(Duration::from_millis(METRICS_SERVER_DRAIN_MS), &mut task)
            .await
            .is_err()
        {
            task.abort();
        }
    }
    if let Some(ref mut prom_task) = prometheus_task {
        if tokio::time::timeout(Duration::from_millis(METRICS_SERVER_DRAIN_MS), prom_task)
            .await
            .is_err()
        {
            if let Some(t) = prometheus_task.take() {
                t.abort();
            }
        }
    }
    // Every step's secrets go at the stop, a step's still running too.
    remove_step_dirs(temp_dir);
    // Clean shutdown sign-off (`/runner-ingest/disconnect`).
    if let Some(client) = ingest_client {
        let _ = client.disconnect().await;
    }
    // The server took no connection after the stop, and closes each one as
    // its answer goes out. One that has not sent a whole request is never
    // answered (axum sets no time for a request's head to come), and would
    // hold the stop for ever: what is left at the drain's end is cut.
    if tokio::time::timeout(
        Duration::from_millis(METRICS_SERVER_DRAIN_MS),
        &mut *metrics_task,
    )
    .await
    .is_err()
    {
        metrics_task.abort();
    }
}

/// Whether a heartbeat failed because OneUptime, or what stands before it, does not take the
/// Runner's key (Node's `CREDENTIAL_REJECTION_STATUS_CODES`). No answer, or a server that is
/// restarting, says nothing about the key.
fn is_key_refused(error: &RunnerRuntimeError) -> bool {
    matches!(
        error,
        RunnerRuntimeError::Refused {
            status: 400 | 401 | 403,
            ..
        }
    )
}

/// What `registration` is answered. A Runner that is told to stop meanwhile waits a moment for
/// it: OneUptime may have made it the cluster's Runner by then, and signing off with the key it
/// is given lets the pod after it register at once (Node's `HeartbeatLoop.stop`).
async fn answer_or_stop<T>(
    mut registration: BoxedFuture<'_, T>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Option<T> {
    tokio::select! {
        biased;
        answer = &mut registration => Some(answer),
        () = wait_for_shutdown(shutdown_rx) => {
            tokio::time::timeout(REGISTRATION_ANSWER_WAIT, registration).await.ok()
        }
    }
}

pub(super) async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow_and_update() {
            return;
        }
        if rx.changed().await.is_err() {
            return;
        }
    }
}
