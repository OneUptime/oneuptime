//! Probe daemon runtime lifecycle, HTTP/OTLP listeners, polling loops, and passive receivers.

use super::*;
use ou_config::EVERY_ADDRESS;
use ou_runtime::app_metrics::process;
use ou_runtime::listen::{address, listen};

/// Opens a port the probe answers HTTP on. On every IPv4 address (`0.0.0.0`, the default) it
/// answers over IPv6 too, as its receivers listen ([`crate::receivers::ListenAddresses`]).
async fn listen_for_http(host: &str, port: u16) -> std::io::Result<TcpListener> {
    let is_default = host.trim() == "0.0.0.0";
    listen(if is_default { EVERY_ADDRESS } else { host }, port).await
}

impl ProbeDaemon {
    /// Runs the full probe daemon lifecycle until `shutdown` fires, then drains cleanly.
    pub async fn run_with_shutdown(
        self,
        runtime_state: RuntimeState,
        shutdown: ShutdownSignal,
    ) -> Result<String, String> {
        let recent_sub = self.recent_problems.tee_current_subscriber();
        let subscriber = self
            .self_telemetry
            .collector()
            .tee_subscriber(Dispatch::new(recent_sub));
        Box::pin(
            self.run_with_shutdown_inner(runtime_state, shutdown)
                .with_subscriber(subscriber),
        )
        .await
    }

    async fn run_with_shutdown_inner(
        self,
        runtime_state: RuntimeState,
        shutdown: ShutdownSignal,
    ) -> Result<String, String> {
        // Each setting that fell back to its default is said once at start.
        for warning in &self.config.warnings {
            tracing::warn!("{}: {}", warning.key, warning.message);
        }
        self.config.private_network.log();
        if let Some(warning) = self.config.inverted_monitor_batching_warning() {
            tracing::warn!("{warning}");
        }
        // Whether this probe may capture packets is its operator's call, so say which it is at
        // every start, with any setting it could not use (`Index.ts`).
        tracing::info!(
            "{}",
            describe_packet_capture_settings(&self.config.packet_capture)
        );
        for warning in &self.config.packet_capture.warnings {
            tracing::warn!("{warning}");
        }
        // What to send with a report, as the docs ask (Custom Probes, Diagnosing a Disconnected
        // Probe).
        tracing::info!(
            "Settings of this probe: {}",
            self.config.startup_settings_json()
        );

        // `/status/ready` says the probe is not ready until it is registered, nor while its
        // last three heartbeats failed (`ProbeReadiness`).
        let readiness = ProbeReadiness::default();
        let ready = readiness.clone();
        let runtime_state = runtime_state.with_ready_check(Arc::new(move || ready.check()));

        let mut bg_tasks: JoinSet<()> = JoinSet::new();
        let _measuring = process::measure();
        let local_control_addr = self
            .spawn_http_listeners_and_telemetry(&runtime_state, &mut bg_tasks, &shutdown)
            .await?;

        runtime_state.gate().open();

        // Before the probe is registered: a device sends a trap once, also while the OneUptime
        // that was started with this probe is not there yet.
        if self.start_passive_receivers {
            self.spawn_passive_receivers(&mut bg_tasks, &shutdown).await;
        }

        let Some(probe_id) = self.register_until_answered(&readiness, &shutdown).await? else {
            while bg_tasks.join_next().await.is_some() {}
            return Ok(format!("stopped probe {local_control_addr}"));
        };
        tracing::info!(%probe_id, "native Rust probe registered");

        self.spawn_post_register_support_tasks(&mut bg_tasks, &shutdown)
            .await;

        tracing::info!(%local_control_addr, "native Rust probe daemon ready");

        let wakeups = DaemonWakeups::default();

        self.spawn_heartbeat_and_monitor_loops(&readiness, &wakeups, &mut bg_tasks, &shutdown);
        self.spawn_auxiliary_and_capture_loops(&wakeups, &mut bg_tasks, &shutdown);

        if let Err(why) = until_shutdown_or_lost_loop(&mut bg_tasks, shutdown).await {
            return Err(self.stop_after_fault(why).await);
        }
        tracing::info!("probe shutdown triggered; draining in-flight work and batcher");

        // Wait for all daemon loops & in-flight checks to finish, then flush both batchers so
        // no completed monitor or network-device response is lost on exit.
        let drained = async {
            while bg_tasks.join_next().await.is_some() {}
            self.batcher.flush().await;
            self.network_device_batcher.flush().await;
        };
        tokio::select! {
            () = drained => Ok(format!("stopped probe {local_control_addr}")),
            why = faults::stopping() => Err(self.stop_after_fault(why).await),
        }
    }

    /// Reports the checks that have ended and gives `why` the probe stops: it ends with that
    /// error, and its supervisor starts it again.
    async fn stop_after_fault(&self, why: String) -> String {
        tracing::error!("{why}. It exits with code 1, so that it is started again.");
        faults::exit_when_overdue();
        let reported = async {
            self.batcher.flush().await;
            self.network_device_batcher.flush().await;
        };
        if tokio::time::timeout(faults::FAULT_EXIT_DEADLINE, reported)
            .await
            .is_err()
        {
            tracing::warn!("The last checks could not be reported before the probe stopped.");
        }
        why
    }

    /// Has the receivers listen that are turned on. A port that does not open keeps no other
    /// one from opening.
    pub(super) async fn spawn_passive_receivers(
        &self,
        tasks: &mut JoinSet<()>,
        shutdown: &ShutdownSignal,
    ) {
        // A trap opens incidents, so it waits only a moment for others to go with it.
        const FLUSH_TRAPS_EVERY: Duration = Duration::from_secs(1);
        const FLUSH_EVERY: Duration = Duration::from_secs(5);
        let (config, closed) = (&self.config, &self.closed_ports);
        let port = |receiver, transport, port| ReceiverPort {
            receiver,
            transport,
            port,
        };

        if config.snmp_trap_receiver_enabled {
            let port = port(
                Receiver::SnmpTraps,
                Transport::Udp,
                config.snmp_trap_receiver_port,
            );
            let receiver = (*self.snmp_trap_receiver).clone();
            let run = |sockets, stop| receiver.run_on_sockets(sockets, FLUSH_TRAPS_EVERY, stop);
            closed
                .listen(tasks, shutdown, config, port, bind_udp, run)
                .await;
        }

        if config.syslog_receiver_enabled {
            let receiver =
                SyslogReceiver::new(self.client.clone(), config.syslog_rate_limit_per_minute);
            let port = |transport| port(Receiver::Syslog, transport, config.syslog_receiver_port);
            let over_udp = receiver.clone();
            let run = |udp, stop| over_udp.run_on(udp, Vec::new(), FLUSH_EVERY, stop);
            closed
                .listen(tasks, shutdown, config, port(Transport::Udp), bind_udp, run)
                .await;
            let run = |tcp, stop| receiver.run_on(Vec::new(), tcp, FLUSH_EVERY, stop);
            closed
                .listen(tasks, shutdown, config, port(Transport::Tcp), bind_tcp, run)
                .await;
        }

        if config.netflow_receiver_enabled {
            // One collector for every port: its limit, templates and buffer are the probe's,
            // not a port's.
            let namer = FlowAddressNamer::new(config.flow_names.clone());
            if let Some(lookups) = config.flow_names.describe() {
                tracing::info!("{lookups}");
            }
            let collector = NetFlowReceiver::new(
                self.client.clone(),
                config.netflow_rate_limit_per_minute,
                namer,
            );
            for listens_on in config.netflow_listening_ports() {
                let port = port(Receiver::Flows, Transport::Udp, listens_on);
                let collector = collector.clone();
                let run = |sockets, stop| collector.run_on_sockets(sockets, FLUSH_EVERY, stop);
                closed
                    .listen(tasks, shutdown, config, port, bind_udp, run)
                    .await;
            }
        }
    }

    async fn spawn_http_listeners_and_telemetry(
        &self,
        runtime_state: &RuntimeState,
        bg_tasks: &mut JoinSet<()>,
        shutdown: &ShutdownSignal,
    ) -> Result<String, String> {
        // Control HTTP server: listening before the probe registers, as the Node probe's was,
        // so it answers while registration is tried again.
        let control_router = build_probe_control_router(
            runtime_state.clone(),
            ProbeControlState {
                client: self.client.clone(),
                device_poll_places: Arc::clone(&self.device_poll_places),
            },
        );
        let control_addr = address(&self.config.bind_host, self.config.port);
        let control_listener = listen_for_http(&self.config.bind_host, self.config.port)
            .await
            .map_err(|e| format!("failed to bind probe control server {control_addr}: {e}"))?;
        let local_control_addr = control_listener
            .local_addr()
            .map_or(control_addr, |a| a.to_string());

        // Spawn control HTTP server
        let control_shutdown = shutdown.clone();
        bg_tasks.spawn(
            async move {
                let _ = axum::serve(control_listener, control_router)
                    .with_graceful_shutdown(control_shutdown.wait())
                    .await;
            }
            .with_current_subscriber(),
        );

        // Optional dedicated Prometheus scrape listener (`OPENTELEMETRY_PROMETHEUS_PORT`).
        if !self.config.disable_telemetry {
            if let Some(prom_port) = self
                .config
                .prometheus_port
                .filter(|&p| p != self.config.port)
            {
                let prom_addr = address(&self.config.prometheus_host, prom_port);
                match listen_for_http(&self.config.prometheus_host, prom_port).await {
                    Ok(listener) => {
                        let prom_state = runtime_state.clone();
                        let prom_router = axum::Router::new().route(
                            "/metrics",
                            axum_get(move || {
                                let body = prom_state.render_prometheus_metrics();
                                async move {
                                    (
                                        [(
                                            header::CONTENT_TYPE,
                                            "text/plain; version=0.0.4; charset=utf-8",
                                        )],
                                        body,
                                    )
                                }
                            }),
                        );
                        let prom_shutdown = shutdown.clone();
                        bg_tasks.spawn(
                            async move {
                                let _ = axum::serve(listener, prom_router)
                                    .with_graceful_shutdown(prom_shutdown.wait())
                                    .await;
                            }
                            .with_current_subscriber(),
                        );
                        tracing::info!(%prom_addr, "probe Prometheus metrics endpoint listening");
                    }
                    Err(err) => {
                        tracing::warn!("{}", describe_serve_failure(prom_port, &err));
                    }
                }
            }
        }
        self.self_telemetry.log_profiling_status();

        // OTLP self-telemetry exporter (env-configured OTLP traces/metrics/logs, or dynamic
        // global-probe self-monitoring from `/alive` answers even when DISABLE_TELEMETRY=true).
        {
            let telemetry = self.self_telemetry.clone();
            let otlp_shutdown = shutdown.clone();
            bg_tasks.spawn(
                async move {
                    telemetry.run(otlp_shutdown).await;
                }
                .with_current_subscriber(),
            );
        }

        // Optional IncomingRequestIngress server
        if let Some(ingress_port) = self.config.ingress_port {
            let ingress_state = IngressState::new(&self.config, self.client.clone())?;
            let ingress_router = build_incoming_request_ingress_router(ingress_state);
            let ingress_addr = address(&self.config.bind_host, ingress_port);
            match listen_for_http(&self.config.bind_host, ingress_port).await {
                Ok(listener) => {
                    let ing_shutdown = shutdown.clone();
                    bg_tasks.spawn(
                        async move {
                            let _ = axum::serve(listener, ingress_router)
                                .with_graceful_shutdown(ing_shutdown.wait())
                                .await;
                        }
                        .with_current_subscriber(),
                    );
                    tracing::info!(%ingress_addr, "probe incoming-request ingress listening");
                }
                Err(err) => {
                    tracing::error!(%ingress_addr, error = %err, "failed to bind incoming-request ingress");
                }
            }
        }

        Ok(local_control_addr)
    }

    /// Reports what the receivers have to say and loads the SNMPv3 users to take traps from, at
    /// once and every 30 seconds (`SyncSnmpTrapReceiver.ts`). Why OneUptime did not answer is
    /// said once.
    pub(super) async fn keep_snmp_trap_receiver_in_sync(&self, shutdown: ShutdownSignal) {
        let mut tick = tokio::time::interval(self.snmp_trap_sync_interval);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut stop = Box::pin(shutdown.wait());
        let mut problem_before = None;
        loop {
            tokio::select! {
                () = &mut stop => break,
                _ = tick.tick() => {}
            }
            let synced = cron_runs::counted_carrying_on(
                true,
                cron_runs::SYNC_SNMP_TRAP_RECEIVER,
                self.sync_snmp_trap_receiver_users_once(),
            )
            .await;
            let problem = synced.err().map(|error| trap_receiver_sync_problem(&error));
            if problem != problem_before {
                if let Some(problem) = &problem {
                    tracing::warn!("{problem}");
                }
                problem_before = problem;
            }
            self.snmp_trap_receiver.prepare_v3_keys().await;
        }
    }

    async fn spawn_post_register_support_tasks(
        &self,
        bg_tasks: &mut JoinSet<()>,
        shutdown: &ShutdownSignal,
    ) {
        // Whether the browser runner answers: it may start after the probe does, and it restarts by
        // itself.
        let runner_executor = self.executor.clone();
        let runner_shutdown = shutdown.clone();
        let interval = self.poll_interval;
        bg_tasks.spawn(
            async move {
                tokio::select! {
                    () = runner_shutdown.wait() => {}
                    () = runner_executor.watch_browser_runner(interval) => {}
                }
            }
            .with_current_subscriber(),
        );

        let daemon = self.clone();
        let stop_sig = shutdown.clone();
        bg_tasks.spawn(
            async move { daemon.keep_snmp_trap_receiver_in_sync(stop_sig).await }
                .with_current_subscriber(),
        );

        // Whether Ping and IP monitors are pinged or checked over TCP port 80. That a probe cannot
        // ping is known before its first checks, which would report hosts offline that are up;
        // whether its pings get out is decided while they run, and both again every ten minutes
        // while it does not ping.
        self.executor.ping_itself().await;
        let icmp_executor = self.executor.clone();
        let icmp_shutdown = shutdown.clone();
        bg_tasks.spawn(
            async move {
                tokio::select! {
                    () = icmp_shutdown.wait() => {}
                    () = icmp_executor.watch_icmp_capability(ICMP_RECHECK_INTERVAL) => {}
                }
            }
            .with_current_subscriber(),
        );

        // Whether this probe reaches the internet: asked now and every ten minutes, so one that
        // loses the access it had says so and holds the failed checks of public addresses
        // (`ProbeEgress.start`).
        let egress_executor = self.executor.clone();
        let egress_shutdown = shutdown.clone();
        bg_tasks.spawn(
            async move {
                tokio::select! {
                    () = egress_shutdown.wait() => {}
                    () = egress_executor.watch_egress(PROBE_EGRESS_CHECK_INTERVAL) => {}
                }
            }
            .with_current_subscriber(),
        );
    }

    fn spawn_heartbeat_and_monitor_loops(
        &self,
        readiness: &ProbeReadiness,
        wakeups: &DaemonWakeups,
        bg_tasks: &mut JoinSet<()>,
        shutdown: &ShutdownSignal,
    ) {
        // 1. Dedicated `/alive` heartbeat task — NEVER blocked by slow monitors, network
        // device polls, discovery scans, or auxiliary ticks (`#14425`).
        {
            let daemon = self.clone();
            let readiness = readiness.clone();
            let wakeups = wakeups.clone();
            let stop_sig = shutdown.clone();
            bg_tasks.spawn(
                async move {
                    let mut alive_tick = tokio::time::interval(daemon.alive_interval);
                    alive_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
                    // Startup registration already checked in; wait one interval before next heartbeat.
                    alive_tick.tick().await;
                    let mut stop = Box::pin(stop_sig.wait());
                    loop {
                        tokio::select! {
                            () = &mut stop => break,
                            _ = alive_tick.tick() => {
                                let now = Utc::now();
                                let check_in = daemon.build_alive_check_in(now);
                                let alive_span = tracing::info_span!("probe.alive");
                                match cron_runs::counted(
                                    cron_runs::ALIVE,
                                    daemon.client.send_alive(check_in),
                                )
                                .instrument(alive_span)
                                .await
                                {
                                    Ok(resp) => {
                                        readiness.mark_alive_success();
                                        daemon.recent_problems.mark_check_in_answered();
                                        let now_ms = now_epoch_ms();
                                        let woken = daemon
                                            .pending_work
                                            .update_from_alive_response(&resp.json, now_ms);
                                        wakeups.notify_features(&woken);
                                        wakeups.arm_due_wakes(&daemon.pending_work, now_ms);
                                        daemon.follow_raised_log_level(&resp.json);
                                        daemon.follow_self_monitoring(&resp.json);
                                    }
                                    Err(err) => {
                                        let reason = alive_failure_reason(&err);
                                        readiness.mark_alive_failure(reason.clone());
                                        let seq_before = daemon.recent_problems.next_seq();
                                        tracing::warn!(error = %err, "probe /alive heartbeat failed");
                                        if daemon.recent_problems.next_seq() == seq_before {
                                            daemon.recent_problems.record_log(
                                                ProbeRecentLogLevel::Warn,
                                                format!("probe /alive heartbeat failed: {reason}"),
                                                Utc::now(),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                .with_current_subscriber(),
            );
        }

        // 2. Dedicated monitor claim + concurrent execution loop: spawns each claimed monitor
        // onto `in_flight` without blocking on the slowest check in a batch and refills free
        // slots while work remains.
        {
            let daemon = self.clone();
            let wake = Arc::clone(&wakeups.monitors);
            let stop_sig = shutdown.clone();
            bg_tasks.spawn(
                async move {
                    let mut poll_tick = tokio::time::interval(daemon.poll_interval);
                    poll_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
                    let mut in_flight: JoinSet<()> = JoinSet::new();
                    let slot_freed = Arc::new(Notify::new());
                    let mut stop = Box::pin(stop_sig.wait());
                    let mut may_have_more = false;
                    loop {
                        // Reap any completed checks without blocking.
                        while in_flight.try_join_next().is_some() {}
                        tokio::select! {
                            () = &mut stop => break,
                            _ = poll_tick.tick() => {}
                            () = wake.notified() => {}
                            () = slot_freed.notified(), if may_have_more => {}
                        }
                        while in_flight.try_join_next().is_some() {}
                        match cron_runs::counted_carrying_on(
                            true,
                            cron_runs::MONITOR_FETCH_LIST,
                            Box::pin(daemon.claim_and_dispatch_monitors_once(
                                &mut in_flight,
                                Some(Arc::clone(&slot_freed)),
                            )),
                        )
                        .await
                        {
                            Ok((count, hint)) => {
                                may_have_more =
                                    count > 0 && !matches!(hint, MonitorsDueHint::NoneDue);
                                // If we got a full batch and still have free permits, refill
                                // immediately without waiting for the next poll tick.
                                if count >= daemon.config.monitor_fetch_limit
                                    && daemon.lightweight_sem.available_permits() > 0
                                {
                                    wake.notify_one();
                                }
                            }
                            Err(err) => {
                                may_have_more = false;
                                tracing::debug!(error = %err, "monitor list poll failed");
                            }
                        }
                    }
                    // Drain in-flight monitor checks cleanly on shutdown.
                    while in_flight.join_next().await.is_some() {}
                }
                .with_current_subscriber(),
            );
        }

        // 3. Dedicated interactive monitor-test polling task.
        {
            let daemon = self.clone();
            let wake = Arc::clone(&wakeups.monitor_tests);
            let stop_sig = shutdown.clone();
            bg_tasks.spawn(
                async move {
                    let mut test_tick = tokio::time::interval(daemon.poll_interval);
                    test_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
                    let mut stop = Box::pin(stop_sig.wait());
                    loop {
                        tokio::select! {
                            () = &mut stop => break,
                            _ = test_tick.tick() => {}
                            () = wake.notified() => {}
                        }
                        if let Err(err) = cron_runs::counted_carrying_on(
                            true,
                            cron_runs::MONITOR_TEST,
                            Box::pin(daemon.poll_and_execute_monitor_tests_once()),
                        )
                        .await
                        {
                            tracing::debug!(error = %err, "monitor test poll failed");
                        }
                    }
                }
                .with_current_subscriber(),
            );
        }
    }

    fn spawn_auxiliary_and_capture_loops(
        &self,
        wakeups: &DaemonWakeups,
        bg_tasks: &mut JoinSet<()>,
        shutdown: &ShutdownSignal,
    ) {
        // 4. Dedicated fast auxiliary task (pending work, diagnostics, packet captures, agentless).
        {
            let daemon = self.clone();
            let wakeups = wakeups.clone();
            let wake = Arc::clone(&wakeups.fast_aux);
            let stop_sig = shutdown.clone();
            bg_tasks.spawn(
                async move {
                    let mut tick = tokio::time::interval(daemon.auxiliary_fast_interval);
                    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
                    tick.tick().await;
                    let mut stop = Box::pin(stop_sig.wait());
                    loop {
                        tokio::select! {
                            () = &mut stop => break,
                            _ = tick.tick() => {}
                            () = wake.notified() => {}
                        }
                        daemon.run_fast_auxiliary_tick(&wakeups).await;
                    }
                }
                .with_current_subscriber(),
            );
        }

        // 5. The polls of network devices, and the look for discovery scans.
        let daemon = self.clone();
        let wake = Arc::clone(&wakeups.network_devices);
        let stop_sig = shutdown.clone();
        bg_tasks.spawn(
            async move { daemon.keep_network_devices_polled(&wake, &stop_sig).await }
                .with_current_subscriber(),
        );
        let daemon = self.clone();
        let wake = Arc::clone(&wakeups.discovery_scans);
        let stop_sig = shutdown.clone();
        bg_tasks.spawn(
            async move { daemon.keep_discovery_scans_running(&wake, &stop_sig).await }
                .with_current_subscriber(),
        );

        // 6. Dedicated slow auxiliary task (SNMP trap sync, capability reports, data monitors).
        {
            let daemon = self.clone();
            let wake = Arc::clone(&wakeups.slow_aux);
            let stop_sig = shutdown.clone();
            bg_tasks.spawn(
                async move {
                    let mut tick = tokio::time::interval(daemon.auxiliary_slow_interval);
                    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
                    tick.tick().await;
                    let mut stop = Box::pin(stop_sig.wait());
                    loop {
                        tokio::select! {
                            () = &mut stop => break,
                            _ = tick.tick() => {}
                            () = wake.notified() => {}
                        }
                        daemon.run_slow_auxiliary_tick().await;
                    }
                }
                .with_current_subscriber(),
            );
        }

        // 7. Packet captures, on a schedule of their own as Node's `Probe:PacketCaptures` was:
        // every ten seconds while captures are on, at once at start, and when the pending-work
        // hints say one was asked for. Never behind other work: the list request names the
        // captures this probe runs, which is what keeps them alive on the server.
        if self.config.packet_capture.is_enabled {
            let daemon = self.clone();
            let wake = Arc::clone(&wakeups.packet_captures);
            let stop_sig = shutdown.clone();
            bg_tasks.spawn(
                async move {
                    let mut tick = tokio::time::interval(daemon.auxiliary_fast_interval);
                    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
                    let mut stop = Box::pin(stop_sig.wait());
                    loop {
                        tokio::select! {
                            () = &mut stop => break,
                            _ = tick.tick() => {}
                            () = wake.notified() => {}
                        }
                        let _ = cron_runs::counted_carrying_on(
                            true,
                            cron_runs::PACKET_CAPTURES,
                            daemon.agentless.poll_packet_captures_once(now_epoch_ms()),
                        )
                        .await;
                    }
                }
                .with_current_subscriber(),
            );
        }

        // 8. What this probe can capture on, at start and every five minutes, whether or not
        // captures are on (`Probe:ReportPacketCaptureCapability`): interfaces come and go, and
        // a probe with captures off says so, so the dashboard says "off", not "not reported".
        {
            let daemon = self.clone();
            let stop_sig = shutdown.clone();
            bg_tasks.spawn(
                async move {
                    let mut tick = tokio::time::interval(daemon.auxiliary_slow_interval);
                    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
                    let mut stop = Box::pin(stop_sig.wait());
                    loop {
                        tokio::select! {
                            () = &mut stop => break,
                            _ = tick.tick() => {}
                        }
                        let _ = cron_runs::counted_carrying_on(
                            true,
                            cron_runs::REPORT_PACKET_CAPTURE_CAPABILITY,
                            daemon.agentless.report_packet_capture_capability_once(),
                        )
                        .await;
                    }
                }
                .with_current_subscriber(),
            );
        }
    }
}

/// Waits for `shutdown` while the probe's `loops` run. An error in OneUptime's code that ends
/// one of them, or another task it cannot do without (`faults::essential`), is why the probe
/// stops: without it, it would look healthy and check less than it should. What a loop runs -
/// checks, polls, collections - ends alone (`faults::caught`).
pub(super) async fn until_shutdown_or_lost_loop(
    loops: &mut JoinSet<()>,
    shutdown: ShutdownSignal,
) -> Result<(), String> {
    let mut shutdown = std::pin::pin!(shutdown.wait());
    loop {
        tokio::select! {
            () = &mut shutdown => return Ok(()),
            why = faults::stopping() => return Err(why),
            Some(ended) = loops.join_next() => {
                if let Some(panicked) = ended.err().and_then(Panicked::of_task) {
                    return Err(format!(
                        "The probe cannot go on without a task that was ended by {panicked}"
                    ));
                }
            }
        }
    }
}

pub(super) fn alive_failure_reason(error: &ProbeClientError) -> String {
    match error {
        ProbeClientError::HttpStatus { status, .. } => format!("HTTP {}", status.as_u16()),
        ProbeClientError::Transport(text)
        | ProbeClientError::NotDelivered(text)
        | ProbeClientError::Json(text)
        | ProbeClientError::Config(text) => text.clone(),
        ProbeClientError::Panicked(panicked) => panicked.to_string(),
    }
}

/// The text of the first of `keys` a monitor carries (a plain or wrapped value), as the TS
/// probe printed it in its logs: "undefined" when it has none.
/// Checks `monitor` within its time budget: 90% of its interval, at most the deadline. Every
/// attempt, retry and traceroute of the check fits in it; the deadline stays, for a check
/// that never settles, which is abandoned there reporting nothing, as the TS probe's
/// `probeMonitorWithDeadline` does.
/// Exports a single OTLP HTTP/JSON metrics snapshot for probe self-telemetry
/// (`OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` + `OPENTELEMETRY_EXPORTER_OTLP_HEADERS`).
pub async fn export_otlp_metrics_once(
    config: &ProbeConfig,
    endpoint: &str,
    uptime_seconds: f64,
    batcher_queue_size: usize,
) -> Result<(), String> {
    let url = if endpoint.ends_with("/v1/metrics") {
        endpoint.to_string()
    } else {
        format!("{}/v1/metrics", endpoint.trim_end_matches('/'))
    };
    let client = config
        .proxy
        .for_oneuptime(config.trusted_cas.trusted_by(reqwest::Client::builder()))
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;
    let mut headers = http::HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    for (k, v) in &config.otlp_headers {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            headers.insert(name, val);
        }
    }
    let now_nanos = Utc::now().timestamp_nanos_opt().unwrap_or(0).to_string();
    let rss_bytes = read_process_rss_bytes();
    let mut payload = json!({
        "resourceMetrics": [{
            "resource": {
                "attributes": [
                    { "key": "service.name", "value": { "stringValue": "oneuptime-probe" } },
                    { "key": "service.version", "value": { "stringValue": config.probe_version } },
                    { "key": "host.name", "value": { "stringValue": config.hostname } },
                ]
            },
            "scopeMetrics": [{
                "scope": { "name": "ou-probe", "version": config.probe_version },
                "metrics": [
                    {
                        "name": "oneuptime.probe.up",
                        "gauge": { "dataPoints": [{ "timeUnixNano": now_nanos, "asInt": "1" }] }
                    },
                    {
                        "name": "oneuptime.probe.uptime_seconds",
                        "gauge": { "dataPoints": [{ "timeUnixNano": now_nanos, "asDouble": uptime_seconds }] }
                    },
                    {
                        "name": "oneuptime.probe.process_rss_bytes",
                        "gauge": { "dataPoints": [{ "timeUnixNano": now_nanos, "asInt": rss_bytes.to_string() }] }
                    },
                    {
                        "name": "oneuptime.probe.monitor_batcher_queue_size",
                        "gauge": { "dataPoints": [{ "timeUnixNano": now_nanos, "asInt": batcher_queue_size.to_string() }] }
                    }
                ]
            }]
        }]
    });
    // With them, OneUptime's own metrics of the probe, as Node's probe sends them.
    if let Some(metrics) = payload
        .pointer_mut("/resourceMetrics/0/scopeMetrics/0/metrics")
        .and_then(Value::as_array_mut)
    {
        metrics.extend(ou_runtime::app_metrics::otlp_metrics(
            std::time::SystemTime::now(),
        ));
    }
    let resp = client
        .post(&url)
        .headers(headers)
        .json(&payload)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!(
            "OTLP metrics endpoint answered HTTP {}",
            resp.status()
        ));
    }
    Ok(())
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
