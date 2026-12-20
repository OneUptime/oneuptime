//! Native Rust Probe daemon orchestrator (`ProbeDaemon`).
//!
//! Coordinates:
//! - Startup secret validation & probe registration (`/register` or `/alive`), tried again
//!   until OneUptime answers (`registration`)
//! - Control HTTP server (`/status/live`, `/status/ready`, `/metrics/queue-size`, `/metrics/network-device-poll`)
//! - Optional `IncomingRequestIngress` HTTP listener (`PROBE_INGRESS_PORT`)
//! - Separate concurrency limits for lightweight monitors and synthetic browser monitors, the
//!   synthetic ones held to their slots and a bounded queue (`check_slots`)
//! - Monitor polling (`/monitor/list`), interactive test polling (`/monitor-test/list`),
//!   batched result delivery (`ProbeResponseBatcher`), periodic `/alive` heartbeats,
//!   and optional passive receivers (SNMP Trap, Syslog, NetFlow/IPFIX/sFlow)
//! - The log level a master admin raised for the global probes, as each `/alive` answer
//!   says it (#12835)
//! - Clean graceful drain via `ou_runtime::ShutdownSignal`.

use crate::agentless::AgentlessCoordinator;
use crate::batcher::{BatcherConfig, ProbeResponseBatcher};
use crate::check_slots::{Reservation, SyntheticLane, SyntheticPlace, SyntheticRejection};
use crate::client::{MonitorsDueHint, ProbeApiClient, ProbeClientError};
use crate::config::ProbeConfig;
use crate::cron_runs;
use crate::ingress::{
    build_incoming_request_ingress_router, build_probe_control_router, IngressState,
    NetworkDevicePollTracker, ProbeControlState,
};
use crate::interface_addresses::{
    for_check_in as combine_interface_addresses, list_local_interface_addresses,
    PROBE_INTERFACE_ADDRESSES_FIELD,
};
use crate::monitors::check_budget;
use crate::monitors::icmp_capability::ICMP_RECHECK_INTERVAL;
use crate::monitors::probe_egress::{self, PROBE_EGRESS_CHECK_INTERVAL};
use crate::monitors::MonitorExecutor;
use crate::network_device::{
    poll_network_device, run_network_device_diagnostic, DevicePollBatch, DeviceReachabilityCheck,
    NetworkDeviceBatcherConfig, NetworkDevicePollReport, NetworkDeviceResponseBatcher,
    DIAGNOSTIC_CONCURRENCY, NETWORK_DEVICE_DIAGNOSTIC_CLAIM_LIMIT,
};
use crate::packet_capture::describe_packet_capture_settings;
use crate::pending_work::{AnswerDueHint, ProbePendingWorkFeature, ProbePendingWorkGate};
use crate::receivers::flow_address_namer::FlowAddressNamer;
use crate::receivers::netflow::{bind_flow_port, NetFlowReceiver};
use crate::receivers::snmp_trap::{
    bind_trap_port, parse_v3_users_from_receiver_response, SnmpTrapReceiver,
};
use crate::receivers::syslog::{bind_syslog_port, SyslogReceiver};
use crate::recent_problems::{
    ProbeRecentLogLevel, ProbeRecentProblemsTracker, CHECK_IN_LOG_LINES_FIELD,
    PROBE_RECENT_PROBLEMS_FIELD,
};
use crate::registration::{self, ProbeReadiness};
use crate::self_telemetry::{ProbeSelfTelemetry, SelfMonitoringChange};
use crate::server_busy::{
    ServerBusyTracker, WORK_MONITORS, WORK_MONITOR_TESTS, WORK_NETWORK_DEVICES,
    WORK_NETWORK_DEVICE_DIAGNOSTICS, WORK_PENDING_WORK,
};
use axum::routing::get as axum_get;
use chrono::{DateTime, SecondsFormat, Utc};
use futures::stream::{self, StreamExt};
use http::{header, HeaderName, HeaderValue, StatusCode};
use ou_runtime::log_level::{apply_raised_log_level, LogLevelSwitch, RaiseApplied, RaisedLogLevel};
use ou_runtime::own_telemetry::describe_serve_failure;
use ou_runtime::{read_process_rss_bytes, RuntimeState, ShutdownSignal};
use rand::Rng;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::MissedTickBehavior;
use tracing::instrument::WithSubscriber;
use tracing::{Dispatch, Instrument as _};
use uuid::Uuid;

/// Per-subsystem wake-up handles used by `/alive` and `/pending-work` to trigger
/// independent daemon tasks without blocking the heartbeat loop.
#[derive(Clone, Default)]
struct DaemonWakeups {
    monitors: Arc<Notify>,
    monitor_tests: Arc<Notify>,
    network_devices: Arc<Notify>,
    fast_aux: Arc<Notify>,
    slow_aux: Arc<Notify>,
    packet_captures: Arc<Notify>,
    /// The timer of each feature woken when its work comes due (`arm_due_wakes`).
    due_wakes: Arc<parking_lot::Mutex<BTreeMap<ProbePendingWorkFeature, JoinHandle<()>>>>,
}

impl DaemonWakeups {
    /// Arms the timers the gate's latest hints call for, each in place of the one an earlier
    /// answer set (Node's `armDueWakes`, #12511): a job that ticks less often than its work
    /// comes due - Data Security's scans, Data Observability's collections - is woken at the
    /// due time, while its hints say nothing is waiting. Its tick then polls. Hints that say
    /// nothing of it, or none at all, leave it no timer.
    fn arm_due_wakes(&self, gate: &ProbePendingWorkGate, now_ms: u64) {
        let wakes = gate.due_wakes(now_ms);
        let mut timers = self.due_wakes.lock();
        for (_, timer) in std::mem::take(&mut *timers) {
            timer.abort();
        }
        for (feature, delay_ms) in wakes {
            let wakeups = self.clone();
            let timer = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                wakeups.notify_features(&[feature]);
            });
            timers.insert(feature, timer);
        }
    }

    fn notify_features(&self, features: &[ProbePendingWorkFeature]) {
        for &feature in features {
            match feature {
                ProbePendingWorkFeature::Monitors => self.monitors.notify_one(),
                ProbePendingWorkFeature::MonitorTests => self.monitor_tests.notify_one(),
                ProbePendingWorkFeature::NetworkDevices
                | ProbePendingWorkFeature::DiscoveryScans => self.network_devices.notify_one(),
                ProbePendingWorkFeature::PacketCaptures => self.packet_captures.notify_one(),
                ProbePendingWorkFeature::NetworkDeviceDiagnostics
                | ProbePendingWorkFeature::HostCollection
                | ProbePendingWorkFeature::VMware
                | ProbePendingWorkFeature::XcpNg
                | ProbePendingWorkFeature::StorageArray
                | ProbePendingWorkFeature::OpenStackWork
                | ProbePendingWorkFeature::OpenStackChecks => self.fast_aux.notify_one(),
                ProbePendingWorkFeature::DataSecurity
                | ProbePendingWorkFeature::DataObservability => self.slow_aux.notify_one(),
            }
        }
    }
}

/// Where a claimed monitor's check runs: in a lightweight slot, or in the synthetic lane,
/// with its place there and its slot, or its place in the queue until one comes free.
enum CheckLane {
    Lightweight,
    Synthetic {
        place: SyntheticPlace,
        reservation: Reservation,
    },
}

/// Whether `monitor` is checked in the synthetic lane (`laneForMonitorType`).
fn is_synthetic_monitor(monitor: &Value) -> bool {
    monitor.get("monitorType").and_then(Value::as_str) == Some("Synthetic Monitor")
}

/// A monitor's id, plain or wrapped (`{ "_type": "ObjectID", "value": ... }`).
fn monitor_id_of(monitor: &Value) -> Option<String> {
    ["_id", "id"].iter().find_map(|key| {
        let id = monitor.get(*key)?;
        id.as_str()
            .or_else(|| id.get("value").and_then(Value::as_str))
            .filter(|id| !id.is_empty())
            .map(str::to_string)
    })
}

/// The least time between two warnings that a monitor was handed out while its last check
/// still ran (`MONITOR_WAIT_WARNING_EVERY_MS`, 10 minutes).
const CHECK_OVERLAP_WARNING_EVERY: Duration = Duration::from_secs(10 * 60);

/// ONE CHECK OF A MONITOR AT A TIME (#12298, the TS probe's `FetchList.ts`). The server moves
/// a claimed monitor to its next check time whether or not its check has ended, so a check
/// that runs past its interval was handed out again while it ran, and several checks of one
/// dead target held several slots and could report out of order. Now a monitor handed out
/// while a check of it is still running - or waiting for a synthetic slot - waits for that
/// check, and starts in its slot when it ends. Only the newest hand-out waits: one handed
/// out before it is superseded, and the newest carries the monitor as it is now. Both are
/// counted (`probe.monitor.check.overlap.count`) and said.
#[derive(Debug, Default)]
struct RunningChecks {
    /// By the monitor's id: the newest hand-out that waits for its running check, if any.
    by_monitor: parking_lot::Mutex<HashMap<String, Option<Value>>>,
    /// Hand-outs that waited for their monitor's running check.
    deferred: AtomicU64,
    /// Of those, the ones a newer hand-out superseded while they waited.
    superseded: AtomicU64,
    last_warned_at: parking_lot::Mutex<Option<Instant>>,
}

impl RunningChecks {
    /// A hand-out of the monitor `id`: it starts now (handed back) unless a check of the
    /// monitor runs, in which case it waits for that check to end, in place of any hand-out
    /// of it that waited before.
    fn start_or_defer(&self, id: &str, monitor: Value) -> Option<Value> {
        let monitor_type = monitor
            .get("monitorType")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let superseding = {
            let mut by_monitor = self.by_monitor.lock();
            match by_monitor.get_mut(id) {
                None => {
                    by_monitor.insert(id.to_string(), None);
                    return Some(monitor);
                }
                Some(waiting) => waiting.replace(monitor).is_some(),
            }
        };
        let deferred = self.deferred.fetch_add(1, Ordering::Relaxed) + 1;
        let superseded = if superseding {
            self.superseded.fetch_add(1, Ordering::Relaxed) + 1
        } else {
            self.superseded.load(Ordering::Relaxed)
        };
        let overlap = &ou_runtime::app_metrics::probe::MONITOR_CHECK_OVERLAP_COUNT;
        overlap.add(
            1.0,
            &[("monitor.type", &monitor_type), ("outcome", "deferred")],
        );
        if superseding {
            overlap.add(
                1.0,
                &[("monitor.type", &monitor_type), ("outcome", "superseded")],
            );
        }
        if self.is_time_to_warn() {
            tracing::warn!(
                "Monitor {id} ({monitor_type}) was handed out while its last check is still \
                 running: it is checked once that check ends, not twice at once ({deferred} such \
                 hand-outs on this probe so far, {superseded} of them superseded by a newer one \
                 while they waited). A check that runs past its monitor's interval puts the \
                 monitor's next check late: lower the step's timeout or retries, or lengthen the \
                 interval."
            );
        } else {
            tracing::debug!(
                "Monitor {id} ({monitor_type}) was handed out while its last check is still \
                 running: it is checked once that check ends."
            );
        }
        None
    }

    /// The check of the monitor `id` has ended (or the hand-out meant to follow it could not
    /// start): the newest hand-out that waited for it starts now, and the monitor stays
    /// running; with none, it is running no more.
    fn end(&self, id: &str) -> Option<Value> {
        let mut by_monitor = self.by_monitor.lock();
        let next = by_monitor.get_mut(id).and_then(Option::take);
        if next.is_none() {
            by_monitor.remove(id);
        }
        next
    }

    fn is_time_to_warn(&self) -> bool {
        let mut last = self.last_warned_at.lock();
        let now = Instant::now();
        if last.is_some_and(|at| now.saturating_duration_since(at) < CHECK_OVERLAP_WARNING_EVERY) {
            return false;
        }
        *last = Some(now);
        true
    }

    /// The monitors a check of which runs now.
    #[cfg(test)]
    fn running(&self) -> Vec<String> {
        let mut running: Vec<String> = self.by_monitor.lock().keys().cloned().collect();
        running.sort();
        running
    }

    /// The monitors handed out again that wait for their running check.
    #[cfg(test)]
    fn waiting(&self) -> Vec<String> {
        let mut waiting: Vec<String> = self
            .by_monitor
            .lock()
            .iter()
            .filter(|(_, next)| next.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        waiting.sort();
        waiting
    }
}

/// The hand-out of the monitor `id` that waited for its check to end, and where it starts:
/// a lightweight one in the slot that check leaves, a synthetic one in its place in the
/// synthetic lane (`kept_place`, the check's, or one taken) with a slot or a place in the
/// queue (`endCheck`). One that finds no room in the lane is skipped and counted, as a
/// synthetic monitor handed out then would be, and a hand-out that came since is tried.
fn next_check_of(
    id: &str,
    running_checks: &RunningChecks,
    synthetic_lane: &Arc<SyntheticLane>,
    mut kept_place: Option<SyntheticPlace>,
) -> Option<(Value, CheckLane)> {
    loop {
        let next = running_checks.end(id)?;
        if !is_synthetic_monitor(&next) {
            return Some((next, CheckLane::Lightweight));
        }
        let place = kept_place
            .take()
            .unwrap_or_else(|| synthetic_lane.take_place());
        match synthetic_lane.try_reserve() {
            Some(reservation) => return Some((next, CheckLane::Synthetic { place, reservation })),
            None => {
                drop(place);
                synthetic_lane.note_rejected(SyntheticRejection::WaiterQueueFull);
            }
        }
    }
}

const SYSLOG_BIND_FAILED: &str = "syslog receiver could not bind UDP/TCP port";
/// Interval between SNMPv3 trap receiver user syncs (`SyncSnmpTrapReceiver.ts`: 30 seconds).
const DEFAULT_SNMP_TRAP_SYNC_INTERVAL: Duration = Duration::from_secs(30);

/// Default per-device poll deadline (`DEVICE_POLL_DEADLINE_MS` in `FetchList.ts`: 10 minutes).
pub const NETWORK_DEVICE_POLL_DEADLINE: Duration = Duration::from_secs(10 * 60);
/// Maximum random minute-tick jitter before network device fetches (`PROBE_CRON_JITTER_1M_MAX_MS`).
const NETWORK_DEVICE_MINUTE_JITTER_MAX_MS: u64 = 15_000;

/// Native Rust Probe daemon instance.
#[derive(Debug, Clone)]
pub struct ProbeDaemon {
    config: ProbeConfig,
    client: ProbeApiClient,
    batcher: ProbeResponseBatcher,
    network_device_batcher: NetworkDeviceResponseBatcher,
    executor: MonitorExecutor,
    lightweight_sem: Arc<Semaphore>,
    /// The synthetic checks' slots and bounded queue, and the room claims hold in them.
    synthetic_lane: Arc<SyntheticLane>,
    /// Whether the server the last monitor list came from held its claim to the synthetic
    /// room this probe sent (#12299). Until an answer says so, and whenever one does not
    /// (a server from before #12299, which hands out synthetic monitors whatever room the
    /// probe has), the probe asks for no monitors while its synthetic lane is full.
    server_holds_synthetic_limit: Arc<AtomicBool>,
    /// The check of each monitor running now, and the hand-out of each that waits for it.
    running_checks: Arc<RunningChecks>,
    network_device_sem: Arc<Semaphore>,
    network_device_poll: NetworkDevicePollTracker,
    pending_work: ProbePendingWorkGate,
    server_busy: ServerBusyTracker,
    recent_problems: ProbeRecentProblemsTracker,
    agentless: AgentlessCoordinator,
    snmp_trap_receiver: Arc<SnmpTrapReceiver>,
    poll_interval: Duration,
    alive_interval: Duration,
    snmp_trap_sync_interval: Duration,
    auxiliary_fast_interval: Duration,
    auxiliary_minute_interval: Duration,
    auxiliary_slow_interval: Duration,
    network_device_poll_deadline: Duration,
    start_passive_receivers: bool,
    /// This process among the probe's replicas (`PROBE_INSTANCE_ID`).
    instance_id: String,
    /// When it started, for its uptime.
    started_at: Instant,
    /// How long it waits before trying to register again (`registration::wait`).
    registration_wait: fn(u32, &ProbeClientError, DateTime<Utc>) -> Duration,
    /// The logs a raise for the global probes reaches: this process's (`None`), or a
    /// test's.
    raised_logs: Option<LogLevelSwitch>,
    /// OTLP traces, metrics, and logs exporter (env-configured or dynamic `/alive` self-monitoring).
    self_telemetry: ProbeSelfTelemetry,
}

impl ProbeDaemon {
    /// Builds a `ProbeDaemon` from a validated `ProbeConfig`.
    pub fn new(config: ProbeConfig) -> Result<Self, ProbeClientError> {
        let recent_problems = ProbeRecentProblemsTracker::new(
            config.send_recent_logs,
            Some(config.probe_key.clone()),
        );
        recent_problems.record_startup_settings(&config.startup_settings_json());
        let client = ProbeApiClient::new(&config)?.with_recent_problems(recent_problems.clone());
        let batcher_cfg = BatcherConfig::from_probe_config(&config);
        let batcher = ProbeResponseBatcher::new(client.clone(), batcher_cfg);
        let nd_batcher_cfg = NetworkDeviceBatcherConfig::from_probe_config(&config);
        let network_device_batcher =
            NetworkDeviceResponseBatcher::new(client.clone(), nd_batcher_cfg);
        let executor = MonitorExecutor::from_config(&config);
        let lightweight_sem = Arc::new(Semaphore::new(config.max_concurrent_monitor_checks()));
        let synthetic_lane = SyntheticLane::new(
            config.synthetic_max_concurrency.max(1),
            config.synthetic_max_queue_size,
        );
        synthetic_lane.observe_slots();
        let nd_conc = config.network_device_poll_concurrency.max(1);
        let network_device_sem = Arc::new(Semaphore::new(nd_conc));
        let network_device_poll = NetworkDevicePollTracker::new(nd_conc);
        network_device_poll.observe_slots();
        let pending_work = ProbePendingWorkGate::new();
        let server_busy = ServerBusyTracker::new();
        let agentless = AgentlessCoordinator::new(
            config.clone(),
            client.clone(),
            executor.clone(),
            pending_work.clone(),
            server_busy.clone(),
        );
        let snmp_trap_receiver = Arc::new(SnmpTrapReceiver::new(
            client.clone(),
            config.snmp_trap_rate_limit_per_minute,
        ));
        let started_at = Instant::now();
        let batcher_for_telemetry = batcher.clone();
        let self_telemetry = ProbeSelfTelemetry::new(
            &config,
            started_at,
            Arc::new(move || batcher_for_telemetry.pending_count()),
        )
        .map_err(ProbeClientError::Config)?;

        Ok(Self {
            config,
            client,
            batcher,
            network_device_batcher,
            executor,
            lightweight_sem,
            synthetic_lane,
            server_holds_synthetic_limit: Arc::new(AtomicBool::new(false)),
            running_checks: Arc::default(),
            network_device_sem,
            network_device_poll,
            pending_work,
            server_busy,
            recent_problems,
            agentless,
            snmp_trap_receiver,
            poll_interval: Duration::from_secs(5),
            alive_interval: Duration::from_secs(60),
            snmp_trap_sync_interval: DEFAULT_SNMP_TRAP_SYNC_INTERVAL,
            auxiliary_fast_interval: Duration::from_secs(10),
            auxiliary_minute_interval: Duration::from_secs(60),
            auxiliary_slow_interval: Duration::from_secs(5 * 60),
            network_device_poll_deadline: NETWORK_DEVICE_POLL_DEADLINE,
            start_passive_receivers: true,
            instance_id: Uuid::new_v4().to_string(),
            started_at,
            registration_wait: registration::wait,
            raised_logs: None,
            self_telemetry,
        })
    }

    /// What this replica says of itself with each heartbeat (`collectProbeReplicaDiagnostics`):
    /// which process it is, config/deployment metadata, slot usage, batcher health, whether
    /// it pings, and whether it reaches the internet.
    fn diagnostics(&self, now: DateTime<Utc>) -> Value {
        let icmp = self.executor.icmp_status();
        let (playwright_ready, playwright_error) = self.executor.playwright_status();
        let (rss_bytes, heap_used_bytes) = read_process_memory_bytes();
        let monitor_total = self.config.max_concurrent_monitor_checks();
        let monitor_used = monitor_total.saturating_sub(self.lightweight_sem.available_permits());
        let synthetic_total = if playwright_ready {
            self.config.synthetic_max_concurrency.max(1)
        } else {
            0
        };
        let synthetic_used = if playwright_ready {
            self.synthetic_lane.running()
        } else {
            0
        };
        let nd_snap = self.network_device_poll.snapshot();
        let mut diagnostics = json!({
            "instanceId": self.instance_id,
            "hostname": self.config.hostname,
            "reportedVersion": Some(&self.config.probe_version).filter(|version| !version.is_empty()),
            "reportedAt": now.to_rfc3339_opts(SecondsFormat::Millis, true),
            "uptimeSeconds": self.started_at.elapsed().as_secs_f64().round() as u64,
            "monitoringWorkers": self.config.monitoring_workers,
            "monitorFetchLimit": self.config.monitor_fetch_limit,
            "invertedBatching": self.config.inverted_monitor_batching_warning().is_some(),
            "monitorSlotsUsed": monitor_used,
            "monitorSlotsTotal": monitor_total,
            "syntheticSlotsUsed": synthetic_used,
            "syntheticSlotsTotal": synthetic_total,
            "syntheticWaiterCount": self.synthetic_lane.waiting(),
            "syntheticRejectedCount": self.synthetic_lane.rejected_count(),
            "devicePollSlotsUsed": nd_snap.in_flight,
            "devicePollSlotsTotal": nd_snap.limit,
            "devicePollSaturated": nd_snap.saturated,
            "monitorBatcherQueueSize": self.batcher.pending_count(),
            "monitorBatcherDroppedCount": self.batcher.dropped_count(),
            "deviceBatcherQueueSize": self.network_device_batcher.pending_count(),
            "deviceBatcherDroppedCount": self.network_device_batcher.dropped_count(),
            "eventLoopMaxDriftMs": 0,
            "rssBytes": rss_bytes,
            "heapUsedBytes": heap_used_bytes,
            "icmpCapable": icmp.icmp_capable,
            "icmpError": icmp.icmp_error,
            "icmpFallbackActive": icmp.icmp_fallback_active,
            "playwrightReady": playwright_ready,
            "playwrightError": playwright_error,
            "devShmFreeBytes": Value::Null,
        });
        if let Some(ref prefix) = self.config.config_env_prefix {
            diagnostics["configEnvPrefix"] = Value::String(prefix.clone());
        }
        if let Some(ref helm) = self.config.helm_deployment {
            if let Ok(val) = serde_json::to_value(helm) {
                diagnostics["helmDeployment"] = val;
            }
        }
        if let Some(egress) = self
            .executor
            .egress_report()
            .and_then(|report| serde_json::to_value(report).ok())
        {
            diagnostics["egress"] = egress;
        }
        diagnostics
    }

    /// Builds the full `POST /alive` check-in body (`hostname`, `probeInterfaceAddresses`,
    /// `diagnostics`, and optional `recentProblems`).
    pub fn build_alive_check_in(&self, now: DateTime<Utc>) -> Value {
        let local_addrs = list_local_interface_addresses();
        let combined_addrs =
            combine_interface_addresses(&local_addrs, &self.config.host_ip_addresses);
        let mut check_in = json!({
            "hostname": self.config.hostname,
            PROBE_INTERFACE_ADDRESSES_FIELD: combined_addrs,
            "diagnostics": self.diagnostics(now),
        });
        if let Some(problems) =
            self.recent_problems
                .read_for_check_in(&self.instance_id, &self.config.hostname, now)
        {
            if let Ok(val) = serde_json::to_value(problems) {
                check_in[PROBE_RECENT_PROBLEMS_FIELD] = val;
            }
        }
        if self.config.register_probe_key.is_some() {
            if let Some(fleet_logs) = self
                .recent_problems
                .read_fleet_log_lines_for_check_in(&self.config.hostname)
            {
                if let Ok(val) = serde_json::to_value(fleet_logs) {
                    check_in[CHECK_IN_LOG_LINES_FIELD] = val;
                }
            }
        }
        check_in
    }

    /// Overrides the monitor executor (useful for injecting custom SSRF policy in tests).
    pub fn with_executor(mut self, executor: MonitorExecutor) -> Self {
        self.executor = executor.clone();
        self.agentless = AgentlessCoordinator::new(
            self.config.clone(),
            self.client.clone(),
            executor,
            self.pending_work.clone(),
            self.server_busy.clone(),
        );
        self
    }

    /// Overrides polling and heartbeat intervals (useful in tests).
    pub fn with_intervals(mut self, poll_interval: Duration, alive_interval: Duration) -> Self {
        self.poll_interval = poll_interval;
        self.alive_interval = alive_interval;
        self
    }

    /// Returns a handle to the daemon's [`ProbePendingWorkGate`].
    pub fn pending_work(&self) -> &ProbePendingWorkGate {
        &self.pending_work
    }

    /// Returns a handle to the daemon's [`ServerBusyTracker`].
    pub fn server_busy(&self) -> &ServerBusyTracker {
        &self.server_busy
    }

    /// Returns a handle to the daemon's [`ProbeRecentProblemsTracker`].
    pub fn recent_problems(&self) -> &ProbeRecentProblemsTracker {
        &self.recent_problems
    }

    /// Returns a handle to the daemon's [`AgentlessCoordinator`].
    pub fn agentless(&self) -> &AgentlessCoordinator {
        &self.agentless
    }

    /// Returns a handle to the daemon's [`ProbeSelfTelemetry`] exporter.
    pub fn self_telemetry(&self) -> &ProbeSelfTelemetry {
        &self.self_telemetry
    }

    /// Overrides the self-telemetry flush intervals (for fast tests).
    #[cfg(test)]
    fn with_self_telemetry_intervals(
        mut self,
        metric_interval: Duration,
        log_span_interval: Duration,
    ) -> Self {
        self.self_telemetry = self
            .self_telemetry
            .with_flush_intervals(metric_interval, log_span_interval);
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

    /// Applies the raises to `switch`'s logs rather than this process's (for tests).
    #[cfg(test)]
    fn with_raised_logs(mut self, switch: LogLevelSwitch) -> Self {
        self.raised_logs = Some(switch);
        self
    }

    /// Logs at the level an `/alive` answer says now (Node's `Alive.ts`, #12835): one a
    /// master admin raised for the global probes, until it ends, or `LOG_LEVEL`.
    fn follow_raised_log_level(&self, answer: &Value) -> RaiseApplied {
        let raise = RaisedLogLevel::from_answer(answer);
        match &self.raised_logs {
            Some(switch) => switch.apply(raise.as_ref()),
            None => apply_raised_log_level(raise.as_ref()),
        }
    }

    /// Switches dynamic global-probe self-monitoring on, updates its key, or stops it as an
    /// `/alive` answer says (Node's `ProbeSelfMonitoring.applyAliveAnswer`, `#12833`, `#14225`).
    fn follow_self_monitoring(&self, answer: &Value) -> SelfMonitoringChange {
        self.self_telemetry.apply_alive_answer(answer)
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

    /// The synthetic room this probe may claim now: none whenever Playwright / the browser
    /// runner is not ready, so the probe never claims synthetic monitors it cannot execute;
    /// otherwise the free slots and places of its synthetic lane.
    fn synthetic_room(&self) -> usize {
        if self.executor.playwright_status().0 {
            self.synthetic_lane.room()
        } else {
            0
        }
    }

    /// Spawns one claimed monitor check onto `tasks`, in its slot of `lane`, notifying
    /// `slot_freed` (when supplied) upon completion. When it ends, the hand-out of its monitor
    /// that waited for it, if any, runs next in the same slot (#12298).
    fn spawn_monitor_check(
        &self,
        tasks: &mut JoinSet<()>,
        monitor: Value,
        probe_id: String,
        lane: CheckLane,
        slot_freed: Option<Arc<Notify>>,
    ) {
        let lightweight_sem = Arc::clone(&self.lightweight_sem);
        let synthetic_lane = Arc::clone(&self.synthetic_lane);
        let running_checks = Arc::clone(&self.running_checks);
        let exec = self.executor.clone();
        let batcher = self.batcher.clone();
        let deadline_ms = self.config.monitor_check_timeout_ms;
        let monitor_id = monitor_id_of(&monitor);

        tasks.spawn(
            async move {
                let mut next = Some((monitor, lane));
                // A lightweight slot passes to the monitor's next check when it is one.
                let mut lightweight_permit: Option<OwnedSemaphorePermit> = None;
                while let Some((monitor, lane)) = next.take() {
                    // Its slot: a lightweight one (the semaphore is never closed, so this
                    // always holds a permit), or a synthetic one once one comes free. A
                    // synthetic check keeps its place in the lane until it ends.
                    let synthetic_slot = match lane {
                        CheckLane::Lightweight => {
                            if lightweight_permit.is_none() {
                                lightweight_permit =
                                    Arc::clone(&lightweight_sem).acquire_owned().await.ok();
                            }
                            None
                        }
                        CheckLane::Synthetic { place, reservation } => {
                            lightweight_permit = None;
                            Some((place, reservation.slot().await))
                        }
                    };
                    run_monitor_check(&exec, &batcher, &monitor, &probe_id, deadline_ms).await;
                    // A check has ended (#12298): the newest hand-out of its monitor that
                    // waited for it starts now, in its slot. A synthetic check's slot goes
                    // back to the checks waiting for one, and its place in the lane passes on.
                    let kept_place = synthetic_slot.map(|(place, slot)| {
                        drop(slot);
                        place
                    });
                    next = monitor_id.as_deref().and_then(|id| {
                        next_check_of(id, &running_checks, &synthetic_lane, kept_place)
                    });
                }
                drop(lightweight_permit);
                if let Some(notify) = slot_freed {
                    notify.notify_one();
                }
            }
            .with_current_subscriber(),
        );
    }

    /// Claims one batch of due monitors and spawns them onto `in_flight` without waiting for
    /// them to complete, so slow monitors never head-of-line block faster monitors or refill.
    async fn claim_and_dispatch_monitors_once(
        &self,
        in_flight: &mut JoinSet<()>,
        slot_freed: Option<Arc<Notify>>,
    ) -> Result<(usize, MonitorsDueHint), ProbeClientError> {
        let now_ms = now_epoch_ms();
        if !self
            .pending_work
            .should_poll(ProbePendingWorkFeature::Monitors, false, None, now_ms)
        {
            return Ok((0, MonitorsDueHint::Unknown));
        }
        if self.server_busy.is_backing_off(WORK_MONITORS) {
            return Ok((0, MonitorsDueHint::Unknown));
        }
        // Back-pressure (#12027), against a server that does not hold its claim to the
        // synthetic room this probe sends: with the synthetic lane full - no free slot and
        // its queue full - every synthetic monitor it handed out would be skipped, so the
        // probe asks for nothing, and leaves the work to replicas with room. A server that
        // holds its claim to that room (#12299) is asked on with none: it hands out the
        // probe's other monitors and leaves its synthetic ones due, so a full synthetic lane
        // does not hold up the probe's Website, API, Ping and Port checks.
        if self.synthetic_lane.is_saturated() {
            if !self.server_holds_synthetic_limit.load(Ordering::Relaxed) {
                self.synthetic_lane
                    .note_rejected(SyntheticRejection::ClaimBackpressure);
                return Ok((0, MonitorsDueHint::Unknown));
            }
            self.synthetic_lane.warn_lane_full();
        }
        let probe_id = self
            .client
            .probe_id()
            .ok_or_else(|| ProbeClientError::Config("probe not registered".to_string()))?;
        let synthetic_room = self.synthetic_room();
        let light_avail = self.lightweight_sem.available_permits();
        if light_avail == 0 && synthetic_room == 0 {
            return Ok((0, MonitorsDueHint::Unknown));
        }
        let limit = self.config.monitor_fetch_limit.min(light_avail.max(1));
        // Room in the synthetic lane for this batch - free slots and free places in its
        // queue - held while the claim is out, and sent as `syntheticLimit`, so claims made
        // at once never take more than the lane has (#12299).
        let mut synthetic_hold =
            self.synthetic_lane
                .hold_room(if synthetic_room == 0 { 0 } else { limit });

        self.pending_work
            .mark_polled(ProbePendingWorkFeature::Monitors, now_ms);
        let resp = match self
            .client
            .fetch_monitor_list(limit, Some(synthetic_hold.count()))
            .await
        {
            Ok(resp) => resp,
            Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                self.server_busy.note(WORK_MONITORS, &err);
                self.pending_work.note_answer(
                    ProbePendingWorkFeature::Monitors,
                    now_ms,
                    AnswerDueHint::WorkMayRemain,
                );
                return Ok((0, MonitorsDueHint::Unknown));
            }
            Err(err) => {
                self.pending_work.note_answer(
                    ProbePendingWorkFeature::Monitors,
                    now_ms,
                    AnswerDueHint::WorkMayRemain,
                );
                return Err(err);
            }
        };
        let answer_hint = match resp.monitors_due_hint {
            MonitorsDueHint::Unknown => AnswerDueHint::WorkMayRemain,
            MonitorsDueHint::NoneDue => AnswerDueHint::NoneDue,
            MonitorsDueHint::DueInMs(ms) => AnswerDueHint::DueInMs(ms),
        };
        self.pending_work
            .note_answer(ProbePendingWorkFeature::Monitors, now_ms, answer_hint);
        self.server_holds_synthetic_limit
            .store(resp.synthetic_limit_applied.is_some(), Ordering::Relaxed);
        let count = resp.list.data.len();

        for monitor in resp.list.data {
            // A check of this monitor is still running (#12298): this hand-out waits for it,
            // and starts in its slot when it ends. It takes no slot, and no place in the
            // synthetic lane: the room held for it goes back with the batch's.
            let monitor_id = monitor_id_of(&monitor);
            let monitor = match &monitor_id {
                Some(id) => match self.running_checks.start_or_defer(id, monitor) {
                    Some(monitor) => monitor,
                    None => continue,
                },
                None => monitor,
            };
            let lane = if is_synthetic_monitor(&monitor) {
                // Its place in the lane: one held for this batch, or, past those (a server
                // that does not hold its claim to the room sent), one taken all the same.
                let place = synthetic_hold.take_place();
                match self.synthetic_lane.try_reserve() {
                    Some(reservation) => CheckLane::Synthetic { place, reservation },
                    None => {
                        // No free slot and no place in the queue. Not while the server holds
                        // its claim to the room the probe sends: each synthetic monitor then
                        // comes with the place held for it. One past the lane's last place
                        // is skipped and counted: the server has moved it on, so it goes
                        // unchecked for this interval.
                        drop(place);
                        self.synthetic_lane
                            .note_rejected(SyntheticRejection::WaiterQueueFull);
                        // A hand-out of it deferred meanwhile starts instead.
                        let deferred = monitor_id.as_deref().and_then(|id| {
                            next_check_of(id, &self.running_checks, &self.synthetic_lane, None)
                        });
                        if let Some((monitor, lane)) = deferred {
                            self.spawn_monitor_check(
                                in_flight,
                                monitor,
                                probe_id.clone(),
                                lane,
                                slot_freed.clone(),
                            );
                        }
                        continue;
                    }
                }
            } else {
                CheckLane::Lightweight
            };
            self.spawn_monitor_check(
                in_flight,
                monitor,
                probe_id.clone(),
                lane,
                slot_freed.clone(),
            );
        }
        // The room held for synthetic monitors the server did not hand out goes back.
        drop(synthetic_hold);
        Ok((count, resp.monitors_due_hint))
    }

    /// Polls `/monitor/list` once, executes every claimed monitor under the appropriate
    /// concurrency semaphore (lightweight vs. synthetic), and enqueues responses into `ProbeResponseBatcher`.
    /// Respects [`ProbePendingWorkGate`] and HTTP 429 [`ServerBusyTracker`] backoff.
    pub async fn poll_and_execute_monitors_once(
        &self,
    ) -> Result<(usize, MonitorsDueHint), ProbeClientError> {
        let mut tasks = JoinSet::new();
        let (count, hint) = self
            .claim_and_dispatch_monitors_once(&mut tasks, None)
            .await?;
        while tasks.join_next().await.is_some() {}
        Ok((count, hint))
    }

    /// Polls `/monitor-test/list` once and posts each result to `/probe/response/monitor-test-ingest/:testId`.
    /// Respects [`ProbePendingWorkGate`] and HTTP 429 [`ServerBusyTracker`] backoff.
    pub async fn poll_and_execute_monitor_tests_once(&self) -> Result<usize, ProbeClientError> {
        let now_ms = now_epoch_ms();
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::MonitorTests,
            false,
            None,
            now_ms,
        ) {
            return Ok(0);
        }
        if self.server_busy.is_backing_off(WORK_MONITOR_TESTS) {
            return Ok(0);
        }
        let probe_id = self
            .client
            .probe_id()
            .ok_or_else(|| ProbeClientError::Config("probe not registered".to_string()))?;
        self.pending_work
            .mark_polled(ProbePendingWorkFeature::MonitorTests, now_ms);
        let resp = match self.client.fetch_monitor_test_list(10).await {
            Ok(resp) => resp,
            Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                self.server_busy.note(WORK_MONITOR_TESTS, &err);
                return Ok(0);
            }
            Err(err) => return Err(err),
        };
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

    /// Refreshes pending-work hints (`POST /probe/pending-work`), stopping on HTTP 404 until
    /// `/alive` re-advertises `pendingWorkRefreshInMs`, and waking newly active features.
    pub async fn refresh_pending_work_once(
        &self,
    ) -> Result<Vec<ProbePendingWorkFeature>, ProbeClientError> {
        let now_ms = now_epoch_ms();
        if !self.pending_work.should_refresh(now_ms) {
            return Ok(Vec::new());
        }
        if self.server_busy.is_backing_off(WORK_PENDING_WORK) {
            return Ok(Vec::new());
        }
        self.pending_work.mark_refresh_asked(now_ms);
        match self.client.fetch_pending_work().await {
            Ok(body) => {
                let woken = self
                    .pending_work
                    .update_from_alive_response(&body, now_epoch_ms());
                self.wake_features(&woken).await;
                Ok(woken)
            }
            Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                self.server_busy.note(WORK_PENDING_WORK, &err);
                Ok(Vec::new())
            }
            Err(ProbeClientError::HttpStatus { status, .. }) if status == StatusCode::NOT_FOUND => {
                self.pending_work.stop_refreshing();
                Ok(Vec::new())
            }
            Err(err) => Err(err),
        }
    }

    /// Claims due network devices (`POST /probe/network-device/list`), polls them concurrently
    /// (ping + optional SNMP walk) up to `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, updates
    /// `/metrics/network-device-poll`, and batches results via [`NetworkDeviceResponseBatcher`].
    pub async fn poll_and_execute_network_devices_once(&self) -> Result<usize, ProbeClientError> {
        let now_ms = now_epoch_ms();
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::NetworkDevices,
            false,
            None,
            now_ms,
        ) {
            return Ok(0);
        }
        if self.server_busy.is_backing_off(WORK_NETWORK_DEVICES) {
            return Ok(0);
        }
        self.pending_work
            .mark_polled(ProbePendingWorkFeature::NetworkDevices, now_ms);

        let mut total_polled = 0usize;
        loop {
            if self.server_busy.is_backing_off(WORK_NETWORK_DEVICES) {
                break;
            }
            let concurrency = self.config.network_device_poll_concurrency.max(1);
            // Match Node's `DEVICE_ROOM_TO_ASK = Math.max(1, Math.ceil(DEVICE_POLLS_AT_ONCE / 2))`.
            let target_batch = concurrency.div_ceil(2);
            let room = self
                .network_device_sem
                .available_permits()
                .min(target_batch)
                .max(1);
            let body = match self.client.fetch_network_device_list(room).await {
                Ok(b) => b,
                Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                    self.server_busy.note(WORK_NETWORK_DEVICES, &err);
                    break;
                }
                Err(err) => return Err(err),
            };
            let batch = DevicePollBatch::from_json(&body, room);
            if batch.devices.is_empty() {
                break;
            }
            let batch_len = batch.devices.len();
            self.network_device_poll.set_queued(batch_len);
            let deadline = self.network_device_poll_deadline;
            let mut tasks = JoinSet::new();
            for device in batch.devices {
                let sem = Arc::clone(&self.network_device_sem);
                let tracker = self.network_device_poll.clone();
                let exec = self.executor.clone();
                let batcher = self.network_device_batcher.clone();
                tasks.spawn(async move {
                    tracker.inc_waiting();
                    let _permit = sem.acquire_owned().await;
                    tracker.dec_waiting();
                    tracker.inc_in_flight();
                    let started = Instant::now();
                    let report = match tokio::time::timeout(
                        deadline,
                        poll_network_device(&exec, &device),
                    )
                    .await
                    {
                        Ok(report) => {
                            if let Some(report) = &report {
                                let outcome = if report.is_online {
                                    "online"
                                } else {
                                    "offline"
                                };
                                record_device_poll(&report.poll_mode, outcome, started.elapsed());
                            }
                            report
                        }
                        Err(_) => {
                            tracing::warn!(
                                device_id = %device.network_device_id,
                                deadline_secs = deadline.as_secs(),
                                "network device poll exceeded per-device deadline; releasing slot"
                            );
                            let mode = device.poll_mode.clone().unwrap_or_else(|| {
                                if device.snmp_monitor.is_some() {
                                    "snmp".to_string()
                                } else {
                                    "ping".to_string()
                                }
                            });
                            record_device_poll(&mode, "timeout", started.elapsed());
                            Some(NetworkDevicePollReport {
                                network_device_id: device.network_device_id.clone(),
                                is_online: false,
                                poll_mode: mode,
                                ping_response: DeviceReachabilityCheck {
                                    is_online: false,
                                    avg_rtt_ms: None,
                                    packet_loss_percent: Some(100.0),
                                    failure_cause: Some(format!(
                                        "Network device poll exceeded {}s deadline.",
                                        deadline.as_secs()
                                    )),
                                    resolved_host: None,
                                    resolved_address: None,
                                    packets_sent: None,
                                    packets_received: None,
                                },
                                snmp_response: None,
                                monitored_at: Utc::now()
                                    .to_rfc3339_opts(SecondsFormat::Millis, true),
                            })
                        }
                    };
                    if let Some(report) = report {
                        if let Err(err) = batcher.enqueue(report).await {
                            tracing::warn!(error = %err, "failed to report network device poll");
                        }
                    }
                    tracker.dec_in_flight();
                });
            }
            while tasks.join_next().await.is_some() {}
            self.network_device_poll.set_queued(0);
            total_polled = total_polled.saturating_add(batch_len);
            if !batch.is_full_batch {
                break;
            }
        }
        Ok(total_polled)
    }

    /// Claims pending on-demand network device diagnostics (`Ping`, `Traceroute`, `SNMP Walk`),
    /// executes up to [`DIAGNOSTIC_CONCURRENCY`] in parallel, and posts each report back.
    pub async fn poll_and_execute_network_device_diagnostics_once(
        &self,
    ) -> Result<usize, ProbeClientError> {
        let now_ms = now_epoch_ms();
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::NetworkDeviceDiagnostics,
            false,
            None,
            now_ms,
        ) {
            return Ok(0);
        }
        if self
            .server_busy
            .is_backing_off(WORK_NETWORK_DEVICE_DIAGNOSTICS)
        {
            return Ok(0);
        }
        self.pending_work
            .mark_polled(ProbePendingWorkFeature::NetworkDeviceDiagnostics, now_ms);

        let body = match self
            .client
            .fetch_network_device_diagnostics(NETWORK_DEVICE_DIAGNOSTIC_CLAIM_LIMIT)
            .await
        {
            Ok(b) => b,
            Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                self.server_busy.note(WORK_NETWORK_DEVICE_DIAGNOSTICS, &err);
                return Ok(0);
            }
            Err(err) => return Err(err),
        };
        let jobs = body
            .get("diagnostics")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let count = jobs.len();
        stream::iter(jobs)
            .for_each_concurrent(DIAGNOSTIC_CONCURRENCY, |job| async move {
                if let Some(report) = run_network_device_diagnostic(&self.executor, &job).await {
                    if let Err(err) = self.client.ingest_network_device_diagnostic(report).await {
                        tracing::warn!(error = %err, "failed to report network device diagnostic");
                    }
                }
            })
            .await;
        Ok(count)
    }

    async fn wake_features(&self, woken: &[ProbePendingWorkFeature]) {
        let now_ms = now_epoch_ms();
        for &feature in woken {
            match feature {
                ProbePendingWorkFeature::Monitors => {
                    let _ = Box::pin(self.poll_and_execute_monitors_once()).await;
                }
                ProbePendingWorkFeature::MonitorTests => {
                    let _ = Box::pin(self.poll_and_execute_monitor_tests_once()).await;
                }
                ProbePendingWorkFeature::NetworkDevices => {
                    let _ = Box::pin(self.poll_and_execute_network_devices_once()).await;
                }
                ProbePendingWorkFeature::NetworkDeviceDiagnostics => {
                    let _ = Box::pin(self.poll_and_execute_network_device_diagnostics_once()).await;
                }
                ProbePendingWorkFeature::PacketCaptures => {
                    if let Err(err) = self.agentless.poll_packet_captures_once(now_ms).await {
                        tracing::debug!(error = %err, "packet capture poll failed");
                    }
                }
                ProbePendingWorkFeature::DiscoveryScans => {
                    if let Err(err) = self.agentless.poll_discovery_scans_once(now_ms).await {
                        tracing::debug!(error = %err, "discovery scan poll failed");
                    }
                }
                ProbePendingWorkFeature::HostCollection => {
                    if let Err(err) = self.agentless.poll_host_work_once(now_ms).await {
                        tracing::debug!(error = %err, "host collection poll failed");
                    }
                }
                ProbePendingWorkFeature::VMware => {
                    if let Err(err) = self.agentless.poll_vmware_work_once(now_ms).await {
                        tracing::debug!(error = %err, "VMware work poll failed");
                    }
                }
                ProbePendingWorkFeature::XcpNg => {
                    if let Err(err) = self.agentless.poll_xcp_ng_work_once(now_ms).await {
                        tracing::debug!(error = %err, "XCP-ng work poll failed");
                    }
                }
                ProbePendingWorkFeature::StorageArray => {
                    if let Err(err) = self.agentless.poll_storage_array_work_once(now_ms).await {
                        tracing::debug!(error = %err, "storage array work poll failed");
                    }
                }
                ProbePendingWorkFeature::OpenStackWork => {
                    if let Err(err) = self.agentless.poll_openstack_work_once(now_ms).await {
                        tracing::debug!(error = %err, "OpenStack work poll failed");
                    }
                }
                ProbePendingWorkFeature::OpenStackChecks => {
                    if let Err(err) = self.agentless.poll_openstack_checks_once(now_ms).await {
                        tracing::debug!(error = %err, "OpenStack checks poll failed");
                    }
                }
                ProbePendingWorkFeature::DataSecurity => {
                    if let Err(err) = self
                        .agentless
                        .poll_data_security_once(now_ms, &|k| std::env::var(k).ok())
                        .await
                    {
                        tracing::debug!(error = %err, "data security work poll failed");
                    }
                }
                ProbePendingWorkFeature::DataObservability => {
                    if let Err(err) = self
                        .agentless
                        .poll_data_observability_once(now_ms, &|k| std::env::var(k).ok())
                        .await
                    {
                        tracing::debug!(error = %err, "data observability work poll failed");
                    }
                }
            }
        }
    }

    async fn run_fast_auxiliary_tick(&self, wakeups: &DaemonWakeups) {
        let now_ms = now_epoch_ms();
        let refreshed = cron_runs::counted_carrying_on(
            true,
            cron_runs::PENDING_WORK_REFRESH,
            self.refresh_pending_work_flags_once(),
        )
        .await;
        if let Ok(woken) = refreshed {
            wakeups.notify_features(&woken);
            wakeups.arm_due_wakes(&self.pending_work, now_epoch_ms());
        }
        let _ = cron_runs::counted_carrying_on(
            true,
            cron_runs::NETWORK_DEVICE_DIAGNOSTICS,
            Box::pin(self.poll_and_execute_network_device_diagnostics_once()),
        )
        .await;
        let collects = self.agentless.is_agentless_allowed();
        let _ = cron_runs::counted_carrying_on(
            collects,
            cron_runs::HOST_WORK,
            self.agentless.poll_host_work_once(now_ms),
        )
        .await;
        let _ = cron_runs::counted_carrying_on(
            collects,
            cron_runs::VMWARE_WORK,
            self.agentless.poll_vmware_work_once(now_ms),
        )
        .await;
        let _ = cron_runs::counted_carrying_on(
            collects,
            cron_runs::XCP_NG_WORK,
            self.agentless.poll_xcp_ng_work_once(now_ms),
        )
        .await;
        let _ = cron_runs::counted_carrying_on(
            collects,
            cron_runs::STORAGE_ARRAY_WORK,
            self.agentless.poll_storage_array_work_once(now_ms),
        )
        .await;
        let _ = cron_runs::counted_carrying_on(
            collects,
            cron_runs::OPENSTACK_WORK,
            self.agentless.poll_openstack_work_once(now_ms),
        )
        .await;
        let _ = cron_runs::counted_carrying_on(
            collects,
            cron_runs::OPENSTACK_CHECKS,
            self.agentless.poll_openstack_checks_once(now_ms),
        )
        .await;
    }

    /// Fetches `/probe/pending-work` and returns newly active features without executing them
    /// inline, so the caller can dispatch notifications to independent daemon tasks.
    async fn refresh_pending_work_flags_once(
        &self,
    ) -> Result<Vec<ProbePendingWorkFeature>, ProbeClientError> {
        let now_ms = now_epoch_ms();
        if !self.pending_work.should_refresh(now_ms) {
            return Ok(Vec::new());
        }
        if self.server_busy.is_backing_off(WORK_PENDING_WORK) {
            return Ok(Vec::new());
        }
        self.pending_work.mark_refresh_asked(now_ms);
        match self.client.fetch_pending_work().await {
            Ok(body) => Ok(self
                .pending_work
                .update_from_alive_response(&body, now_epoch_ms())),
            Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                self.server_busy.note(WORK_PENDING_WORK, &err);
                Ok(Vec::new())
            }
            Err(ProbeClientError::HttpStatus { status, .. }) if status == StatusCode::NOT_FOUND => {
                self.pending_work.stop_refreshing();
                Ok(Vec::new())
            }
            Err(err) => Err(err),
        }
    }

    async fn run_minute_auxiliary_tick(&self, shutdown: &ShutdownSignal) {
        // Apply minute cron jitter (`ProbeCronJitter`, up to 15s) on real 1-minute schedules
        // so fleets of probes do not thundering-herd `/probe/network-device/list`.
        if self.auxiliary_minute_interval >= Duration::from_secs(30) {
            let jitter_ms = rand::thread_rng().gen_range(0..=NETWORK_DEVICE_MINUTE_JITTER_MAX_MS);
            if jitter_ms > 0 {
                tokio::select! {
                    () = shutdown.clone().wait() => return,
                    () = tokio::time::sleep(Duration::from_millis(jitter_ms)) => {}
                }
            }
        }
        let now_ms = now_epoch_ms();
        let _ = cron_runs::counted_carrying_on(
            true,
            cron_runs::NETWORK_DEVICE_FETCH_LIST,
            Box::pin(self.poll_and_execute_network_devices_once()),
        )
        .await;
        let _ = cron_runs::counted_carrying_on(
            true,
            cron_runs::DISCOVERY_SCAN_FETCH,
            self.agentless.poll_discovery_scans_once(now_ms),
        )
        .await;
    }

    /// Syncs `/probe/snmp-trap/receiver` once and loads the returned SNMPv3 users into the
    /// shared [`SnmpTrapReceiver`]. Keeps existing users unchanged if the server cannot be reached.
    pub async fn sync_snmp_trap_receiver_users_once(&self) -> Result<usize, ProbeClientError> {
        let body = self
            .agentless
            .sync_snmp_trap_receiver_with_report(
                Some(self.snmp_trap_receiver.v3_user_count()),
                Some(&self.instance_id),
            )
            .await?;
        if self.config.snmp_trap_receiver_enabled {
            let users = parse_v3_users_from_receiver_response(&body);
            let count = users.len();
            self.snmp_trap_receiver.set_v3_users(users);
            return Ok(count);
        }
        Ok(0)
    }

    async fn run_slow_auxiliary_tick(&self) {
        let now_ms = now_epoch_ms();
        let _ = self.executor.sync_browser_runner_concurrency().await;
        let collects = self.agentless.is_agentless_allowed();
        let env = |k: &str| std::env::var(k).ok();
        if let Err(err) = cron_runs::counted_carrying_on(
            collects,
            cron_runs::DATA_SECURITY_SCAN_DATABASES,
            self.agentless.poll_data_security_once(now_ms, &env),
        )
        .await
        {
            tracing::debug!(error = %err, "data security work poll failed");
        }
        if let Err(err) = cron_runs::counted_carrying_on(
            collects,
            cron_runs::DATA_OBSERVABILITY_COLLECT_TABLE_HEALTH,
            self.agentless.poll_data_observability_once(now_ms, &env),
        )
        .await
        {
            tracing::debug!(error = %err, "data observability work poll failed");
        }
    }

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
                let prom_addr = format!("{}:{prom_port}", self.config.prometheus_host);
                match TcpListener::bind(&prom_addr).await {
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
            let ingress_addr = format!("{}:{ingress_port}", self.config.bind_host);
            match TcpListener::bind(&ingress_addr).await {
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

        runtime_state.gate().open();

        let Some(probe_id) = self.register_until_answered(&readiness, &shutdown).await? else {
            while bg_tasks.join_next().await.is_some() {}
            return Ok(format!("stopped probe {local_control_addr}"));
        };
        tracing::info!(%probe_id, "native Rust probe registered");

        // Discover browser-runner concurrency early without blocking startup.
        let runner_exec = self.executor.clone();
        bg_tasks.spawn(
            async move {
                let _ = runner_exec.sync_browser_runner_concurrency().await;
            }
            .with_current_subscriber(),
        );

        // Optional passive receivers (non-fatal bind warnings matching Config.ts)
        if self.start_passive_receivers {
            self.spawn_passive_receivers(&mut bg_tasks, &shutdown).await;
        }

        // Dedicated SNMPv3 trap receiver user sync task: runs immediately on startup and
        // every 30s (`SyncSnmpTrapReceiver.ts`), pushing users into `self.snmp_trap_receiver`.
        if self.config.snmp_trap_receiver_enabled {
            let daemon = self.clone();
            let stop_sig = shutdown.clone();
            bg_tasks.spawn(
                async move {
                    let mut tick = tokio::time::interval(daemon.snmp_trap_sync_interval);
                    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
                    let mut stop = Box::pin(stop_sig.wait());
                    loop {
                        tokio::select! {
                            () = &mut stop => break,
                            _ = tick.tick() => {}
                        }
                        if let Err(err) = cron_runs::counted_carrying_on(
                            true,
                            cron_runs::SYNC_SNMP_TRAP_RECEIVER,
                            daemon.sync_snmp_trap_receiver_users_once(),
                        )
                        .await
                        {
                            tracing::debug!(
                                error = %err,
                                "SNMP trap receiver sync failed; keeping existing SNMPv3 users"
                            );
                        }
                    }
                }
                .with_current_subscriber(),
            );
        }

        // Whether Ping and IP monitors are pinged or checked over TCP port 80: decided while
        // monitors already run, as the TS probe's `Register.reportIfOffline` is, and again
        // every ten minutes while they are not pinged.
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

        tracing::info!(%local_control_addr, "native Rust probe daemon ready");

        let wakeups = DaemonWakeups::default();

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

        // 5. Dedicated minute auxiliary task (network devices & discovery scans).
        {
            let daemon = self.clone();
            let wake = Arc::clone(&wakeups.network_devices);
            let stop_sig = shutdown.clone();
            bg_tasks.spawn(
                async move {
                    let mut tick = tokio::time::interval(daemon.auxiliary_minute_interval);
                    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
                    tick.tick().await;
                    let mut stop = Box::pin(stop_sig.clone().wait());
                    loop {
                        tokio::select! {
                            () = &mut stop => break,
                            _ = tick.tick() => {}
                            () = wake.notified() => {}
                        }
                        daemon.run_minute_auxiliary_tick(&stop_sig).await;
                    }
                }
                .with_current_subscriber(),
            );
        }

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

        shutdown.wait().await;
        tracing::info!("probe shutdown triggered; draining in-flight work and batcher");

        // Wait for all daemon loops & in-flight checks to finish, then flush both batchers so
        // no completed monitor or network-device response is lost on exit.
        while bg_tasks.join_next().await.is_some() {}
        self.batcher.flush().await;
        self.network_device_batcher.flush().await;

        Ok(format!("stopped probe {local_control_addr}"))
    }

    async fn spawn_passive_receivers(&self, tasks: &mut JoinSet<()>, shutdown: &ShutdownSignal) {
        if self.config.snmp_trap_receiver_enabled {
            let port = self.config.snmp_trap_receiver_port;
            let bind_addr = format!("{}:{port}", self.config.bind_host);
            match bind_trap_port(&self.config.bind_host, port).await {
                Ok(sockets) => {
                    let recv = (*self.snmp_trap_receiver).clone();
                    let sig = shutdown.clone();
                    tasks.spawn(async move {
                        recv.run_on_sockets(sockets, Duration::from_secs(5), sig)
                            .await;
                    });
                }
                Err(err) => {
                    tracing::warn!(%bind_addr, error = %err, "SNMP trap receiver could not bind UDP port");
                }
            }
        }

        if self.config.syslog_receiver_enabled {
            let port = self.config.syslog_receiver_port;
            let bind_addr = format!("{}:{port}", self.config.bind_host);
            let (udp, tcp) = bind_syslog_port(&self.config.bind_host, port).await;
            if udp.is_err() || tcp.is_err() {
                let (udp_err, tcp_err) = (udp.as_ref().err(), tcp.as_ref().err());
                tracing::warn!(%bind_addr, ?udp_err, ?tcp_err, "{SYSLOG_BIND_FAILED}");
            }
            // Either half alone still receives what is sent to it.
            let (udp, tcp) = (udp.unwrap_or_default(), tcp.unwrap_or_default());
            if !udp.is_empty() || !tcp.is_empty() {
                let recv = SyslogReceiver::new(
                    self.client.clone(),
                    self.config.syslog_rate_limit_per_minute,
                );
                let sig = shutdown.clone();
                tasks.spawn(async move {
                    recv.run_on(udp, tcp, Duration::from_secs(5), sig).await;
                });
            }
        }

        if self.config.netflow_receiver_enabled {
            // One collector for every port: its limit, templates and buffer are the probe's,
            // not a port's.
            let namer = FlowAddressNamer::new(self.config.flow_names.clone());
            if let Some(lookups) = self.config.flow_names.describe() {
                tracing::info!("{lookups}");
            }
            let collector = NetFlowReceiver::new(
                self.client.clone(),
                self.config.netflow_rate_limit_per_minute,
                namer,
            );
            for port in self.config.netflow_listening_ports() {
                let bind_addr = format!("{}:{port}", self.config.bind_host);
                match bind_flow_port(&self.config.bind_host, port).await {
                    Ok(sockets) => {
                        let recv = collector.clone();
                        let sig = shutdown.clone();
                        tasks.spawn(async move {
                            recv.run_on_sockets(sockets, Duration::from_secs(5), sig)
                                .await;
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

/// Reads the current process RSS and data/heap memory usage in bytes from `/proc/self/status`
/// on Linux (`VmRSS` and `VmData`, converted from KiB to bytes). Returns `(0, 0)` when
/// unavailable so heartbeat diagnostics never block or fail.
fn read_process_memory_bytes() -> (u64, u64) {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return (0, 0);
    };
    let mut rss_bytes = 0u64;
    let mut heap_bytes = 0u64;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            if let Some(kb) = rest
                .split_whitespace()
                .next()
                .and_then(|n| n.parse::<u64>().ok())
            {
                rss_bytes = kb.saturating_mul(1024);
            }
        } else if let Some(rest) = line.strip_prefix("VmData:") {
            if let Some(kb) = rest
                .split_whitespace()
                .next()
                .and_then(|n| n.parse::<u64>().ok())
            {
                heap_bytes = kb.saturating_mul(1024);
            }
        }
    }
    (rss_bytes, heap_bytes)
}

/// Current Unix timestamp in milliseconds (clamped at 0 for pre-epoch clocks).
fn now_epoch_ms() -> u64 {
    u64::try_from(Utc::now().timestamp_millis()).unwrap_or(0)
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
/// Checks `monitor` within its time budget: 90% of its interval, at most the deadline. Every
/// attempt, retry and traceroute of the check fits in it; the deadline stays, for a check
/// that never settles, which is abandoned there reporting nothing, as the TS probe's
/// `probeMonitorWithDeadline` does.
async fn run_monitor_check(
    exec: &MonitorExecutor,
    batcher: &ProbeResponseBatcher,
    monitor: &Value,
    probe_id: &str,
    deadline_ms: u64,
) {
    let monitor_type = monitor_label(monitor, &["monitorType"]);
    let span = tracing::info_span!("probe.monitor.check", monitor_type = %monitor_type);
    let budget = check_budget::budget_for(
        monitor.get("monitoringInterval").and_then(Value::as_str),
        Duration::from_millis(deadline_ms),
        Utc::now(),
    );
    let check = async {
        let results = probe_egress::run_scheduled(check_budget::run(
            budget,
            exec.execute_monitor_json(monitor, probe_id),
        ))
        .await;
        for result in results {
            let label = format!("monitor {}", result.monitor_id.as_str());
            if let Err(err) = batcher.enqueue(result, label).await {
                tracing::warn!(error = %err, "failed to enqueue probe monitor response");
            }
        }
    }
    .instrument(span);
    if tokio::time::timeout(Duration::from_millis(deadline_ms), check)
        .await
        .is_err()
    {
        let message = format!(
            "Monitor {} ({}) did not finish probing within {deadline_ms}ms. Abandoning this \
             check \u{2014} the monitor implementation is not settling. Raise \
             PROBE_MONITOR_CHECK_TIMEOUT_IN_MS if this monitor legitimately needs longer.",
            monitor_label(monitor, &["_id", "id"]),
            monitor_label(monitor, &["monitorType"]),
        );
        tracing::error!("{message}");
    }
}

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

/// Records a network device poll as the TS probe's `recordDevicePollMetrics` does.
fn record_device_poll(poll_mode: &str, outcome: &str, took: Duration) {
    let attributes = [("poll_mode", poll_mode), ("outcome", outcome)];
    ou_runtime::app_metrics::probe::NETWORK_DEVICE_POLL_COUNT.add(1.0, &attributes);
    ou_runtime::app_metrics::probe::NETWORK_DEVICE_POLL_DURATION
        .record(took.as_secs_f64() * 1000.0, &attributes);
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::icmp_capability::IcmpCapability;
    use crate::monitors::online_check::OnlineCheck;
    use crate::monitors::probe_egress::ReferenceSitesVerdict;
    use crate::monitors::snmp::{
        encode_snmp_v3_priv_pdu_message, localize_snmp_v3_key, localize_snmp_v3_priv_key,
        SnmpV3AuthProtocol, SnmpV3PrivProtocol, SnmpValue, SnmpVarbind, PDU_TRAP_V2,
    };
    use crate::receivers::snmp_trap::SNMP_TRAP_OID_VARBIND;
    use crate::test_support::{
        capture_logs, dns_reply, joined, serve, wait_until, FakeDns, FakeResolver,
    };
    use axum::body::Bytes;
    use axum::extract::Path;
    use axum::http::{HeaderValue, StatusCode};
    use axum::response::IntoResponse;
    use axum::{
        extract::State,
        routing::{get, post},
        Json, Router,
    };
    use flate2::read::GzDecoder;
    use ou_config::EnvSource;
    use ou_http_kit::{AllowlistEntry, SsrfPolicy};
    use ou_runtime::app_metrics::cron;
    use ou_runtime::ShutdownController;
    use parking_lot::Mutex;
    use std::io::Read as _;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tracing::level_filters::LevelFilter;

    /// A scan whose work comes due between its five-minute ticks is woken when it comes due,
    /// as Node's probe woke it (#12511, #14298): the slow auxiliary task's wake-up fires at the
    /// due time the hints give and the margin, not at the next tick; a later answer moves the
    /// timer, and one with work waiting, or with no hints, leaves none.
    #[tokio::test(start_paused = true)]
    async fn a_scan_is_woken_when_its_work_comes_due() {
        let wakeups = DaemonWakeups::default();
        let gate = ProbePendingWorkGate::new();
        let slow = Arc::clone(&wakeups.slow_aux);
        let woken = |wait: Duration| {
            let slow = Arc::clone(&slow);
            async move { tokio::time::timeout(wait, slow.notified()).await.is_ok() }
        };
        let hints = |due_in_ms: u64| {
            json!({
                "pendingWork": { "dataSecurity": false },
                "pendingWorkDueInMs": { "dataSecurity": due_in_ms }
            })
        };

        gate.update_from_alive_response(&hints(90_000), 0);
        wakeups.arm_due_wakes(&gate, 0);
        assert!(
            !woken(Duration::from_millis(90_000)).await,
            "not before it is due"
        );
        assert!(
            woken(Duration::from_millis(
                crate::pending_work::DUE_WAKE_MARGIN_MS + 10
            ))
            .await,
            "woken at its due time and the margin"
        );

        // A later answer moves the timer: the earlier one never fires.
        let now = 100_000;
        gate.update_from_alive_response(&hints(30_000), now);
        wakeups.arm_due_wakes(&gate, now);
        gate.update_from_alive_response(&hints(200_000), now);
        wakeups.arm_due_wakes(&gate, now);
        assert!(
            !woken(Duration::from_millis(60_000)).await,
            "the moved timer is gone"
        );
        assert!(woken(Duration::from_millis(150_000)).await);

        // Work waiting, or no hints: no timer.
        gate.update_from_alive_response(&json!({ "pendingWork": { "dataSecurity": true } }), now);
        wakeups.arm_due_wakes(&gate, now);
        assert!(wakeups.due_wakes.lock().is_empty());
        gate.update_from_alive_response(&hints(10_000), now);
        wakeups.arm_due_wakes(&gate, now);
        assert_eq!(wakeups.due_wakes.lock().len(), 1);
        gate.update_from_alive_response(&json!({}), now);
        wakeups.arm_due_wakes(&gate, now);
        assert!(wakeups.due_wakes.lock().is_empty());
        assert!(!woken(Duration::from_millis(60_000)).await);
    }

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
        assert!(diagnostics["rssBytes"].is_u64());
        assert!(diagnostics["heapUsedBytes"].is_u64());
        #[cfg(target_os = "linux")]
        assert!(
            diagnostics["rssBytes"].as_u64().unwrap_or(0) > 0,
            "Linux heartbeat diagnostics should report positive rssBytes"
        );
        assert!(diagnostics["playwrightReady"].is_boolean());
        assert!(diagnostics["syntheticWaiterCount"].is_u64());
        assert!(diagnostics["syntheticRejectedCount"].is_u64());
        assert!(diagnostics["eventLoopMaxDriftMs"].is_u64());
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

    /// A heartbeat answered with a raise for the global probes logs at it, and one answered
    /// without logs at `LOG_LEVEL` again, as Node's `Alive.ts` (#12835).
    #[tokio::test]
    async fn a_heartbeat_answered_with_a_raise_logs_at_it() -> TestResult {
        let now = Utc::now();
        let raise = RaisedLogLevel::new("probe", "DEBUG", now, 30, None);
        let raised = Arc::new(AtomicBool::new(true));
        let answered = Arc::new(AtomicUsize::new(0));
        let app = Router::new().route(
            "/probe-ingest/alive",
            post({
                let raised = Arc::clone(&raised);
                let answered = Arc::clone(&answered);
                let answer = raise.answer();
                move || async move {
                    answered.fetch_add(1, Ordering::SeqCst);
                    if raised.load(Ordering::SeqCst) {
                        Json(json!({ "status": "ok", "raisedLogLevel": answer }))
                    } else {
                        Json(json!({ "status": "ok" }))
                    }
                }
            }),
        );
        let base = format!("http://{}", serve(app).await?);
        let cfg = daemon_config(&base, &[])?;
        let exec = executor_asking(&cfg, Vec::new());
        let (logs, _filter) = LogLevelSwitch::new("info");
        let daemon = ProbeDaemon::new(cfg)?
            .with_executor(exec)
            .with_intervals(Duration::from_secs(60), Duration::from_millis(30))
            .with_passive_receivers(false)
            .with_raised_logs(logs.clone());
        let (runtime, shutdown) = runtime_and_shutdown();
        let gate = runtime.gate().clone();
        let run = tokio::spawn(daemon.run_with_shutdown(runtime, shutdown.subscribe()));

        wait_until(&|| logs.current_level() == LevelFilter::DEBUG).await?;
        assert_eq!(
            logs.applied().map(|held| held.service),
            Some("probe".to_string())
        );
        raised.store(false, Ordering::SeqCst);
        let seen = answered.load(Ordering::SeqCst);
        wait_until(&|| answered.load(Ordering::SeqCst) > seen + 1).await?;
        assert_eq!(logs.current_level(), LevelFilter::INFO);
        assert_eq!(logs.applied(), None);

        shutdown.trigger(&gate);
        let stopped = joined(run).await??;
        assert!(stopped.starts_with("stopped probe 127.0.0.1:"), "{stopped}");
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

    /// What the stand-in for OneUptime heard about packet captures.
    #[derive(Clone, Default)]
    struct CaptureRoutes {
        capabilities: Arc<Mutex<Vec<Value>>>,
        lists: Arc<AtomicUsize>,
    }

    async fn heard_capability(
        State(routes): State<CaptureRoutes>,
        Json(body): Json<Value>,
    ) -> Json<Value> {
        routes
            .capabilities
            .lock()
            .push(body["packetCaptureCapability"].clone());
        Json(json!({ "isPacketCaptureAvailable": false }))
    }

    async fn heard_capture_list(State(routes): State<CaptureRoutes>) -> Json<Value> {
        routes.lists.fetch_add(1, Ordering::SeqCst);
        Json(json!({ "packetCaptures": [], "stopPacketCaptureIds": [] }))
    }

    /// Node's probe ran both packet capture jobs on start (`runOnStartup`): what it can capture
    /// on is reported at once, captures on or off, and with captures on the first request for
    /// work comes at once too - not ten seconds, or five minutes, later.
    #[tokio::test]
    async fn packet_capture_is_reported_and_asked_for_as_the_probe_starts() -> TestResult {
        for enabled in [true, false] {
            let routes = CaptureRoutes::default();
            let app = Router::new()
                .route("/probe-ingest/alive", post(|| async { Json(json!({})) }))
                .route(
                    "/probe-ingest/probe/packet-capture/capability",
                    post(heard_capability),
                )
                .route(
                    "/probe-ingest/probe/packet-capture/list",
                    post(heard_capture_list),
                )
                .with_state(routes.clone());
            let base = format!("http://{}", serve(app).await?);
            let cfg = daemon_config(
                &base,
                &[(
                    "PROBE_PACKET_CAPTURE_ENABLED",
                    if enabled { "true" } else { "false" },
                )],
            )?;
            let exec = executor_asking(&cfg, Vec::new());
            let daemon = ProbeDaemon::new(cfg)?
                .with_executor(exec)
                .with_passive_receivers(false);
            let (runtime, shutdown) = runtime_and_shutdown();
            let gate = runtime.gate().clone();
            let started = Instant::now();
            let run = tokio::spawn(daemon.run_with_shutdown(runtime, shutdown.subscribe()));

            wait_until(&|| {
                !routes.capabilities.lock().is_empty()
                    && (!enabled || routes.lists.load(Ordering::SeqCst) > 0)
            })
            .await?;
            assert!(
                started.elapsed() < Duration::from_secs(8),
                "took {:?}",
                started.elapsed()
            );
            let reported = routes.capabilities.lock().first().cloned();
            assert_eq!(
                reported.map(|capability| capability["isEnabled"].clone()),
                Some(json!(enabled))
            );
            if !enabled {
                // With captures off, nothing is asked for.
                tokio::time::sleep(Duration::from_millis(300)).await;
                assert_eq!(routes.lists.load(Ordering::SeqCst), 0);
            }

            shutdown.trigger(&gate);
            let stopped = joined(run).await??;
            assert!(stopped.starts_with("stopped probe 127.0.0.1:"), "{stopped}");
        }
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
        // Each failed heartbeat is a failed run of `Basic:Alive`, as the page's
        // OneUptimeCronFailing alert reads it.
        let runs = |job: &str, outcome: &str| {
            cron::RUN_COUNT.sum_of(&[
                ("cron.job", job),
                ("cron.runner", "node_cron"),
                ("outcome", outcome),
            ])
        };
        assert!(runs("Basic:Alive", "error") >= 3.0);

        // A heartbeat answered makes it ready again.
        cp.failing.store(false, Ordering::SeqCst);
        let answered = cp.check_ins.load(Ordering::SeqCst) + 2;
        wait_until(&|| cp.check_ins.load(Ordering::SeqCst) >= answered).await?;
        let ready = http.get(format!("{control}/status/ready")).send().await?;
        assert_eq!(ready.status(), StatusCode::OK);
        assert!(runs("Basic:Alive", "success") >= 1.0);
        // This OneUptime hands out no monitors: the fetch logs its failure and carries on, a
        // success, as Node counted it.
        assert!(runs("Probe:MonitorFetchList", "success") >= 1.0);
        assert_eq!(runs("Probe:MonitorFetchList", "error"), 0.0);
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

    #[tokio::test]
    async fn alive_check_in_carries_host_ips_deployment_metadata_and_recent_problems() -> TestResult
    {
        let cfg = daemon_config(
            "http://127.0.0.1:1",
            &[
                ("PROBE_HOST_IP_ADDRESSES", "10.99.0.5/24, fd00::7"),
                ("PROBE_CONFIG_ENV_PREFIX", "GLOBAL_PROBE_3"),
                ("PROBE_DEPLOYED_BY", "helm"),
                ("PROBE_HELM_VALUES_PATH", "probes.eu_west"),
                ("PROBE_AUTOSCALER", "hpa"),
                ("PROBE_AUTOSCALER_MAX_REPLICAS", "8"),
                ("PROBE_SEND_RECENT_LOGS", "true"),
            ],
        )?;
        let daemon = ProbeDaemon::new(cfg)?;
        daemon.recent_problems().record_log(
            ProbeRecentLogLevel::Error,
            "simulated probe error",
            Utc::now(),
        );
        let check_in = daemon.build_alive_check_in(Utc::now());

        let addrs = check_in[PROBE_INTERFACE_ADDRESSES_FIELD]
            .as_array()
            .ok_or("expected probeInterfaceAddresses array")?;
        assert!(addrs.iter().any(|v| v == "10.99.0.5"));
        assert!(addrs.iter().any(|v| v == "fd00::7"));
        assert_eq!(check_in["diagnostics"]["configEnvPrefix"], "GLOBAL_PROBE_3");
        assert_eq!(
            check_in["diagnostics"]["helmDeployment"]["valuesPath"],
            "probes.eu_west"
        );
        assert_eq!(
            check_in["diagnostics"]["helmDeployment"]["autoscaler"],
            "hpa"
        );
        assert_eq!(check_in["diagnostics"]["helmDeployment"]["maxReplicas"], 8);
        assert_eq!(
            check_in[PROBE_RECENT_PROBLEMS_FIELD]["lines"][0]["message"],
            "simulated probe error"
        );
        assert!(check_in[PROBE_RECENT_PROBLEMS_FIELD]["startupSettings"].is_string());

        // Confirming check-in drains recentProblems.
        daemon.recent_problems().mark_check_in_answered();
        let next = daemon.build_alive_check_in(Utc::now());
        assert!(next.get(PROBE_RECENT_PROBLEMS_FIELD).is_none());
        Ok(())
    }

    #[tokio::test]
    async fn daemon_handles_429_busy_backoff_pending_work_refresh_and_network_devices() -> TestResult
    {
        use crate::monitors::snmp::{
            decode_snmp_message, encode_snmp_v1_v2c_message, SnmpValue, SnmpVarbind,
            PDU_GET_RESPONSE,
        };
        use axum::http::{header, HeaderValue};
        use axum::response::IntoResponse;

        // Start a local mock SNMP agent.
        let snmp_sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        let snmp_port = snmp_sock.local_addr()?.port();
        let (stop_snmp, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
        let snmp_task = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    recv = snmp_sock.recv_from(&mut buf) => {
                        let Ok((len, peer)) = recv else { break };
                        let Ok(req) = decode_snmp_message(&buf[..len]) else { continue };
                        let vbs = vec![SnmpVarbind {
                            oid: "1.3.6.1.2.1.1.1.0".to_string(),
                            value: SnmpValue::OctetString(b"Switch-01".to_vec()),
                        }];
                        if let Ok(pkt) = encode_snmp_v1_v2c_message(
                            req.version,
                            req.community.as_deref().unwrap_or("public"),
                            PDU_GET_RESPONSE,
                            req.request_id,
                            0,
                            0,
                            &vbs,
                        ) {
                            let _ = snmp_sock.send_to(&pkt, peer).await;
                        }
                    }
                }
            }
        });

        #[derive(Clone, Default)]
        struct CpState {
            snmp_port: u16,
            monitor_list_hits: Arc<AtomicUsize>,
            device_reports: Arc<Mutex<Vec<Value>>>,
            diagnostic_reports: Arc<Mutex<Vec<Value>>>,
            pending_work_hits: Arc<AtomicUsize>,
        }
        let cp = CpState {
            snmp_port,
            ..Default::default()
        };
        let app = Router::new()
            .route(
                "/probe-ingest/monitor/list",
                post(|State(s): State<CpState>| async move {
                    s.monitor_list_hits.fetch_add(1, Ordering::SeqCst);
                    let mut resp = (
                        StatusCode::TOO_MANY_REQUESTS,
                        Json(json!({ "error": "server busy" })),
                    )
                        .into_response();
                    resp.headers_mut()
                        .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
                    resp
                }),
            )
            .route(
                "/probe-ingest/probe/pending-work",
                post(|State(s): State<CpState>| async move {
                    s.pending_work_hits.fetch_add(1, Ordering::SeqCst);
                    Json(json!({
                        "pendingWork": { "networkDevices": true, "networkDeviceDiagnostics": true },
                        "pendingWorkRefreshInMs": 10_000
                    }))
                }),
            )
            .route(
                "/probe-ingest/probe/network-device/list",
                post(|State(s): State<CpState>| async move {
                    Json(json!({
                        "devices": [{
                            "networkDeviceId": "nd-1",
                            "hostname": "127.0.0.1",
                            "pollMode": "snmp",
                            "snmpMonitor": {
                                "snmpVersion": "2c",
                                "hostname": "127.0.0.1",
                                "port": s.snmp_port,
                                "communityString": "public",
                                "timeout": 1500
                            }
                        }],
                        "isFullBatch": false
                    }))
                }),
            )
            .route(
                "/probe-ingest/probe/network-device/response/ingest-batch",
                post(
                    |State(s): State<CpState>, Json(body): Json<Value>| async move {
                        if let Some(arr) = body["responses"].as_array() {
                            s.device_reports.lock().extend(arr.iter().cloned());
                        }
                        Json(json!({ "ok": true }))
                    },
                ),
            )
            .route(
                "/probe-ingest/probe/network-device-diagnostic/list",
                post(|State(s): State<CpState>| async move {
                    Json(json!({
                        "diagnostics": [{
                            "id": "diag-snmp-1",
                            "hostname": "127.0.0.1",
                            "diagnosticType": "SNMP Walk",
                            "snmpMonitor": {
                                "snmpVersion": "2c",
                                "port": s.snmp_port,
                                "communityString": "public"
                            },
                            "snmpWalk": {
                                "rootOid": "1.3.6.1.2.1.1",
                                "maxOids": 10,
                                "timeBudgetInMs": 3000,
                                "requestTimeoutInMs": 1000,
                                "maxRepetitions": 5,
                                "pauseBetweenRequestsInMs": 0
                            }
                        }]
                    }))
                }),
            )
            .route(
                "/probe-ingest/probe/network-device-diagnostic/response/ingest",
                post(
                    |State(s): State<CpState>, Json(body): Json<Value>| async move {
                        s.diagnostic_reports.lock().push(body);
                        Json(json!({ "ok": true }))
                    },
                ),
            )
            .with_state(cp.clone());

        let base = format!("http://{}", serve(app).await?);
        let cfg = daemon_config(
            &base,
            &[
                ("PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS", "0"),
                ("PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS", "100"),
            ],
        )?;
        let daemon = ProbeDaemon::new(cfg)?;

        // 1. 429 on /monitor/list sets ServerBusy backoff so a second immediate poll skips HTTP.
        let _ = daemon.poll_and_execute_monitors_once().await?;
        let _ = daemon.poll_and_execute_monitors_once().await?;
        assert_eq!(cp.monitor_list_hits.load(Ordering::SeqCst), 1);
        assert!(daemon.server_busy().is_backing_off(WORK_MONITORS));

        // 2. Pending-work refresh transitions false -> true and wakes network device + diagnostic pollers!
        daemon.pending_work().update_from_alive_response(
            &json!({
                "pendingWork": { "networkDevices": false, "networkDeviceDiagnostics": false },
                "pendingWorkRefreshInMs": 5000
            }),
            now_epoch_ms(),
        );
        let woken = daemon.refresh_pending_work_once().await?;
        assert!(woken.contains(&ProbePendingWorkFeature::NetworkDevices));
        assert!(woken.contains(&ProbePendingWorkFeature::NetworkDeviceDiagnostics));
        daemon.network_device_batcher.flush().await;
        assert_eq!(cp.pending_work_hits.load(Ordering::SeqCst), 1);
        assert_eq!(cp.device_reports.lock().len(), 1);
        assert_eq!(cp.device_reports.lock()[0]["networkDeviceId"], "nd-1");
        assert_eq!(cp.device_reports.lock()[0]["isOnline"], true);
        assert_eq!(cp.diagnostic_reports.lock().len(), 1);
        assert_eq!(cp.diagnostic_reports.lock()[0]["status"], "Completed");

        let _ = stop_snmp.send(());
        let _ = snmp_task.await;
        Ok(())
    }

    #[tokio::test]
    async fn daemon_work_fetches_back_off_on_http_429() -> TestResult {
        #[derive(Clone, Default)]
        struct BusyHits {
            monitor_list: Arc<AtomicUsize>,
            monitor_test_list: Arc<AtomicUsize>,
            pending_work: Arc<AtomicUsize>,
            network_devices: Arc<AtomicUsize>,
            network_device_diagnostics: Arc<AtomicUsize>,
        }

        fn busy_429(counter: &AtomicUsize) -> axum::response::Response {
            counter.fetch_add(1, Ordering::SeqCst);
            let mut resp = (StatusCode::TOO_MANY_REQUESTS, "busy").into_response();
            resp.headers_mut().insert(
                axum::http::header::RETRY_AFTER,
                HeaderValue::from_static("30"),
            );
            resp
        }

        let hits = BusyHits::default();
        let app =
            Router::new()
                .route(
                    "/probe-ingest/monitor/list",
                    post(|State(h): State<BusyHits>| async move { busy_429(&h.monitor_list) }),
                )
                .route(
                    "/probe-ingest/monitor-test/list",
                    post(|State(h): State<BusyHits>| async move { busy_429(&h.monitor_test_list) }),
                )
                .route(
                    "/probe-ingest/probe/pending-work",
                    post(|State(h): State<BusyHits>| async move { busy_429(&h.pending_work) }),
                )
                .route(
                    "/probe-ingest/probe/network-device/list",
                    post(|State(h): State<BusyHits>| async move { busy_429(&h.network_devices) }),
                )
                .route(
                    "/probe-ingest/probe/network-device-diagnostic/list",
                    post(|State(h): State<BusyHits>| async move {
                        busy_429(&h.network_device_diagnostics)
                    }),
                )
                .with_state(hits.clone());

        let base = format!("http://{}", serve(app).await?);
        let cfg = daemon_config(&base, &[])?;
        let daemon = ProbeDaemon::new(cfg)?;
        // Enable pending-work refresh so refresh_pending_work_once issues HTTP.
        daemon.pending_work().update_from_alive_response(
            &json!({
                "pendingWork": {
                    "monitors": true,
                    "monitorTests": true,
                    "networkDevices": true,
                    "networkDeviceDiagnostics": true
                },
                "pendingWorkRefreshInMs": 5000
            }),
            0,
        );

        assert_eq!(daemon.poll_and_execute_monitors_once().await?.0, 0);
        assert_eq!(daemon.poll_and_execute_monitors_once().await?.0, 0);
        assert_eq!(hits.monitor_list.load(Ordering::SeqCst), 1);
        assert!(daemon.server_busy().is_backing_off(WORK_MONITORS));

        assert_eq!(daemon.poll_and_execute_monitor_tests_once().await?, 0);
        assert_eq!(daemon.poll_and_execute_monitor_tests_once().await?, 0);
        assert_eq!(hits.monitor_test_list.load(Ordering::SeqCst), 1);
        assert!(daemon.server_busy().is_backing_off(WORK_MONITOR_TESTS));

        assert!(daemon.refresh_pending_work_once().await?.is_empty());
        // Reset the pending-work gate's own refresh timer so only ServerBusy prevents a second HTTP call.
        daemon
            .pending_work()
            .update_from_alive_response(&json!({ "pendingWorkRefreshInMs": 5000 }), 0);
        assert!(daemon.refresh_pending_work_once().await?.is_empty());
        assert_eq!(hits.pending_work.load(Ordering::SeqCst), 1);
        assert!(daemon.server_busy().is_backing_off(WORK_PENDING_WORK));

        assert_eq!(daemon.poll_and_execute_network_devices_once().await?, 0);
        assert_eq!(daemon.poll_and_execute_network_devices_once().await?, 0);
        assert_eq!(hits.network_devices.load(Ordering::SeqCst), 1);
        assert!(daemon.server_busy().is_backing_off(WORK_NETWORK_DEVICES));

        assert_eq!(
            daemon
                .poll_and_execute_network_device_diagnostics_once()
                .await?,
            0
        );
        assert_eq!(
            daemon
                .poll_and_execute_network_device_diagnostics_once()
                .await?,
            0
        );
        assert_eq!(hits.network_device_diagnostics.load(Ordering::SeqCst), 1);
        assert!(daemon
            .server_busy()
            .is_backing_off(WORK_NETWORK_DEVICE_DIAGNOSTICS));

        Ok(())
    }

    #[tokio::test]
    async fn global_probe_emits_recent_log_lines_and_otlp_exporter_pushes_metrics() -> TestResult {
        // 1. Global probe (REGISTER_PROBE_KEY set) emits recentLogLines on check-in; custom probe does not.
        let global_cfg = daemon_config(
            "http://127.0.0.1:9",
            &[("REGISTER_PROBE_KEY", "a-strong-random-register-key")],
        )?;
        let global_daemon = ProbeDaemon::new(global_cfg)?;
        let sub = global_daemon.recent_problems().tee_current_subscriber();
        tracing::subscriber::with_default(sub, || {
            tracing::warn!("global warning captured by tracing layer");
            tracing::error!("global error captured by tracing layer");
        });
        let check_in = global_daemon.build_alive_check_in(Utc::now());
        assert!(check_in[PROBE_RECENT_PROBLEMS_FIELD]["lines"]
            .as_array()
            .is_some_and(|a| a.len() == 2));
        let fleet = &check_in[CHECK_IN_LOG_LINES_FIELD];
        assert_eq!(fleet["hostname"], global_daemon.config.hostname);
        assert_eq!(fleet["lines"].as_array().map(Vec::len), Some(2));
        global_daemon.recent_problems().mark_check_in_answered();
        let next = global_daemon.build_alive_check_in(Utc::now());
        assert!(next.get(CHECK_IN_LOG_LINES_FIELD).is_none());

        // Custom probe (no REGISTER_PROBE_KEY) never attaches recentLogLines.
        let custom_cfg = daemon_config("http://127.0.0.1:9", &[])?;
        let custom_daemon = ProbeDaemon::new(custom_cfg)?;
        custom_daemon.recent_problems().record_log(
            ProbeRecentLogLevel::Error,
            "custom probe error",
            Utc::now(),
        );
        let custom_check_in = custom_daemon.build_alive_check_in(Utc::now());
        assert!(custom_check_in.get(CHECK_IN_LOG_LINES_FIELD).is_none());

        // 2. OTLP HTTP/JSON metrics export carries OPENTELEMETRY_EXPORTER_OTLP_HEADERS.
        let seen_token = Arc::new(Mutex::new(None::<String>));
        let seen_body = Arc::new(Mutex::new(Value::Null));
        let tok_ref = Arc::clone(&seen_token);
        let body_ref = Arc::clone(&seen_body);
        let otlp_app = Router::new().route(
            "/v1/metrics",
            post(
                move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
                    let tok = Arc::clone(&tok_ref);
                    let out = Arc::clone(&body_ref);
                    async move {
                        *tok.lock() = headers
                            .get("x-oneuptime-token")
                            .and_then(|v| v.to_str().ok())
                            .map(ToString::to_string);
                        *out.lock() = body;
                        StatusCode::OK
                    }
                },
            ),
        );
        let otlp_addr = serve(otlp_app).await?;
        let otlp_endpoint = format!("http://{otlp_addr}");
        let otlp_cfg = daemon_config(
            "http://127.0.0.1:9",
            &[
                (
                    "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
                    otlp_endpoint.as_str(),
                ),
                (
                    "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
                    "x-oneuptime-token=otlp-secret-123",
                ),
            ],
        )?;
        ou_runtime::app_metrics::probe::MONITOR_CHECK_COUNT
            .add(1.0, &[("monitor.type", "Ping"), ("outcome", "online")]);
        export_otlp_metrics_once(&otlp_cfg, &otlp_endpoint, 42.5, 3)
            .await
            .map_err(|e| format!("otlp export failed: {e}"))?;
        assert_eq!(seen_token.lock().as_deref(), Some("otlp-secret-123"));
        let body = seen_body.lock().clone();
        let metrics = body["resourceMetrics"][0]["scopeMetrics"][0]["metrics"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            metrics[3]["name"],
            "oneuptime.probe.monitor_batcher_queue_size"
        );
        // With the probe's four, OneUptime's own metrics it recorded, as Node's probe sends
        // them, and those it reads now.
        let named = |name: &str| {
            metrics
                .iter()
                .find(|metric| metric["name"] == name)
                .cloned()
                .unwrap_or_default()
        };
        let checks = named("probe.monitor.check.count");
        assert_eq!(checks["sum"]["isMonotonic"], true);
        assert_eq!(checks["sum"]["dataPoints"][0]["asDouble"], 1.0);
        assert_eq!(
            named("probe.ingest.queue.size")["gauge"]["dataPoints"][0]["asDouble"],
            0.0
        );
        Ok(())
    }

    #[tokio::test]
    async fn network_device_poll_uses_ceil_half_batch_limit_and_enforces_per_device_deadline(
    ) -> TestResult {
        let requested_limits = Arc::new(Mutex::new(Vec::<u64>::new()));
        let reported_batches = Arc::new(Mutex::new(Vec::<Value>::new()));
        let limits_c = Arc::clone(&requested_limits);
        let reports_c = Arc::clone(&reported_batches);

        // Silent UDP socket so the SNMP poll hangs until the per-device deadline fires.
        let silent_udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        let silent_port = silent_udp.local_addr()?.port();

        let app = Router::new()
            .route(
                "/probe-ingest/probe/network-device/list",
                post(move |Json(body): Json<Value>| {
                    let limits = Arc::clone(&limits_c);
                    async move {
                        let first = {
                            let mut g = limits.lock();
                            if let Some(lim) = body.get("limit").and_then(Value::as_u64) {
                                g.push(lim);
                            }
                            g.len() == 1
                        };
                        if first {
                            Json(json!({
                                "devices": [{
                                    "networkDeviceId": "nd-deadline-1",
                                    "hostname": "127.0.0.1",
                                    "pollMode": "snmp",
                                    "snmpMonitor": {
                                        "snmpVersion": "2c",
                                        "hostname": "127.0.0.1",
                                        "port": silent_port,
                                        "communityString": "public",
                                        "timeout": 10000,
                                        "retries": 2,
                                        "oids": [{ "oid": "1.3.6.1.2.1.1.1.0" }]
                                    }
                                }],
                                "isFullBatch": false
                            }))
                        } else {
                            Json(json!({ "devices": [], "isFullBatch": false }))
                        }
                    }
                }),
            )
            .route(
                "/probe-ingest/probe/network-device/response/ingest-batch",
                post(move |Json(body): Json<Value>| {
                    let reports = Arc::clone(&reports_c);
                    async move {
                        reports.lock().push(body);
                        Json(json!({ "ok": true }))
                    }
                }),
            );
        let addr = serve(app).await?;
        let cfg = daemon_config(
            &format!("http://{addr}"),
            &[("PROBE_NETWORK_DEVICE_POLL_CONCURRENCY", "25")],
        )?;
        let mut daemon = ProbeDaemon::new(cfg)?;
        // Override 10-minute deadline in test to 200ms so deadline enforcement executes fast.
        daemon.network_device_poll_deadline = Duration::from_millis(200);

        let started = Instant::now();
        let polled = daemon.poll_and_execute_network_devices_once().await?;
        assert_eq!(polled, 1);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "per-device deadline must abort stalled SNMP poll promptly"
        );
        // ceil(25 / 2) == 13!
        assert_eq!(*requested_limits.lock(), vec![13]);

        daemon.network_device_batcher.flush().await;
        let reports = reported_batches.lock().clone();
        assert_eq!(reports.len(), 1);
        let first_report = &reports[0]["responses"][0];
        assert_eq!(first_report["networkDeviceId"], "nd-deadline-1");
        assert_eq!(first_report["isOnline"], false);
        assert!(first_report["pingResponse"]["failureCause"]
            .as_str()
            .unwrap_or_default()
            .contains("deadline"));

        // OneUptime's own metrics of the poll, its slots and the batch that reported it.
        use ou_runtime::app_metrics::probe;
        let timed_out = [("poll_mode", "snmp"), ("outcome", "timeout")];
        assert_eq!(probe::NETWORK_DEVICE_POLL_COUNT.sum_of(&timed_out), 1.0);
        assert_eq!(probe::NETWORK_DEVICE_POLL_DURATION.count_of(&timed_out), 1);
        assert_eq!(
            probe::NETWORK_DEVICE_POLL_SLOTS_CAPACITY.read_now(),
            vec![(25.0, Vec::new())]
        );
        assert_eq!(
            probe::NETWORK_DEVICE_POLL_SLOTS_IN_USE.read_now(),
            vec![(0.0, Vec::new())]
        );
        assert_eq!(
            probe::NETWORK_DEVICE_POLL_SLOTS_WAITING.read_now(),
            vec![(0.0, Vec::new())]
        );
        let success = [("outcome", "success")];
        assert_eq!(
            probe::NETWORK_DEVICE_INGEST_BATCH_COUNT.sum_of(&success),
            1.0
        );
        assert_eq!(
            probe::NETWORK_DEVICE_INGEST_BATCH_SIZE.sum_of(&success),
            1.0
        );
        assert!(probe::NETWORK_DEVICE_INGEST_BATCH_BYTES.sum_of(&success) > 0.0);
        assert_eq!(
            probe::NETWORK_DEVICE_INGEST_QUEUE_SIZE.read_now(),
            vec![(0.0, Vec::new())]
        );
        Ok(())
    }

    /// A browser runner that holds each run until the test lets one end, and counts the
    /// runs at once.
    #[derive(Clone)]
    struct HeldRunner {
        running: Arc<AtomicUsize>,
        peak: Arc<AtomicUsize>,
        ended: Arc<AtomicUsize>,
        gate: Arc<Semaphore>,
    }

    impl Default for HeldRunner {
        fn default() -> Self {
            Self {
                running: Arc::default(),
                peak: Arc::default(),
                ended: Arc::default(),
                gate: Arc::new(Semaphore::new(0)),
            }
        }
    }

    impl HeldRunner {
        async fn serve(&self) -> Result<String, Box<dyn std::error::Error>> {
            let app = Router::new()
                .route(
                    "/healthz",
                    get(|| async { Json(json!({ "concurrency": 8 })) }),
                )
                .route(
                    "/run",
                    post(|State(runner): State<HeldRunner>| async move {
                        let now = runner.running.fetch_add(1, Ordering::SeqCst) + 1;
                        runner.peak.fetch_max(now, Ordering::SeqCst);
                        if let Ok(permit) = runner.gate.acquire().await {
                            permit.forget();
                        }
                        runner.running.fetch_sub(1, Ordering::SeqCst);
                        runner.ended.fetch_add(1, Ordering::SeqCst);
                        Json(json!({ "result": "ok", "executionTimeInMS": 1.0 }))
                    }),
                )
                .with_state(self.clone());
            Ok(format!("http://{}", serve(app).await?))
        }

        /// Lets `runs` of the held runs end.
        fn end(&self, runs: usize) {
            self.gate.add_permits(runs);
        }
    }

    /// A server with `due` synthetic monitors for the probe: one that holds its claim to the
    /// synthetic room the probe sends (#12299), or one from before, which hands out a batch
    /// of `limit` whatever that room is, and says nothing of it.
    #[derive(Clone, Default)]
    struct SyntheticMonitorServer {
        due: Arc<Mutex<Vec<Value>>>,
        holds_synthetic_limit: bool,
        lists_asked: Arc<AtomicUsize>,
        synthetic_limits_sent: Arc<Mutex<Vec<u64>>>,
    }

    impl SyntheticMonitorServer {
        fn with_due(count: usize, holds_synthetic_limit: bool) -> Self {
            let due = (0..count)
                .map(|n| {
                    json!({
                        "_id": format!("mon-syn-{n:02}"),
                        "projectId": "proj-1",
                        "monitorType": "Synthetic Monitor",
                        "monitorSteps": { "monitorStepsInstanceArray": [{
                            "id": "step-s1",
                            "customCode": "return 1;"
                        }] }
                    })
                })
                .collect();
            Self {
                due: Arc::new(Mutex::new(due)),
                holds_synthetic_limit,
                ..Self::default()
            }
        }

        async fn serve(&self) -> Result<String, Box<dyn std::error::Error>> {
            let app =
                Router::new()
                    .route(
                        "/probe-ingest/monitor/list",
                        post(
                            |State(server): State<SyntheticMonitorServer>,
                             Json(body): Json<Value>| async move {
                                server.lists_asked.fetch_add(1, Ordering::SeqCst);
                                let limit = body["limit"].as_u64().unwrap_or(10) as usize;
                                let synthetic_limit = body["syntheticLimit"].as_u64();
                                server
                                    .synthetic_limits_sent
                                    .lock()
                                    .push(synthetic_limit.unwrap_or(u64::MAX));
                                let handed = if server.holds_synthetic_limit {
                                    limit.min(synthetic_limit.unwrap_or(0) as usize)
                                } else {
                                    limit
                                };
                                let batch: Vec<Value> = {
                                    let mut due = server.due.lock();
                                    let handed = handed.min(due.len());
                                    due.drain(..handed).collect()
                                };
                                let mut answer = Json(json!({ "data": batch })).into_response();
                                if server.holds_synthetic_limit {
                                    answer.headers_mut().insert(
                                        crate::wire::PROBE_SYNTHETIC_LIMIT_APPLIED_HEADER,
                                        HeaderValue::from(synthetic_limit.unwrap_or(0)),
                                    );
                                }
                                answer
                            },
                        ),
                    )
                    .route(
                        "/probe-ingest/probe/response/ingest-batch",
                        post(|| async { Json(json!({ "ok": true })) }),
                    )
                    .with_state(self.clone());
            Ok(format!("http://{}", serve(app).await?))
        }

        fn lists_asked(&self) -> usize {
            self.lists_asked.load(Ordering::SeqCst)
        }

        fn still_due(&self) -> usize {
            self.due.lock().len()
        }
    }

    fn rejected(reason: &str) -> f64 {
        ou_runtime::app_metrics::probe::SYNTHETIC_REJECTED_COUNT.sum_of(&[("reason", reason)])
    }

    /// A daemon with two synthetic slots and a queue of three behind them, asking for ten
    /// monitors at a time, that runs synthetic checks on `runner`.
    fn synthetic_lane_daemon(
        server: &str,
        runner: &str,
    ) -> Result<ProbeDaemon, Box<dyn std::error::Error>> {
        let config = daemon_config(
            server,
            &[
                ("PROBE_MONITOR_FETCH_LIMIT", "10"),
                ("PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY", "2"),
                ("PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE", "3"),
                ("PROBE_BROWSER_RUNNER_URL", runner),
            ],
        )?;
        Ok(ProbeDaemon::new(config)?)
    }

    #[tokio::test]
    async fn synthetic_checks_are_held_to_their_slots_and_queue_and_a_full_lane_asks_for_nothing(
    ) -> TestResult {
        // A server from before #12299: twenty synthetic monitors due, handed out ten at a
        // time whatever room the probe sends.
        let server = SyntheticMonitorServer::with_due(20, false);
        let runner = HeldRunner::default();
        let daemon = synthetic_lane_daemon(&server.serve().await?, &runner.serve().await?)?;
        let (queue_full, backpressure) = (
            rejected("waiter_queue_full"),
            rejected("claim_backpressure"),
        );
        let mut in_flight = JoinSet::new();

        let (claimed, _) = daemon
            .claim_and_dispatch_monitors_once(&mut in_flight, None)
            .await?;
        assert_eq!(claimed, 10);
        // Its room went out with the claim: two slots and three places in the queue.
        assert_eq!(*server.synthetic_limits_sent.lock(), [5]);
        wait_until(&|| runner.running.load(Ordering::SeqCst) == 2).await?;
        // Two run, three wait for a slot, and five found no place: skipped, and counted.
        assert_eq!(
            (
                daemon.synthetic_lane.running(),
                daemon.synthetic_lane.waiting()
            ),
            (2, 3)
        );
        assert_eq!(rejected("waiter_queue_full") - queue_full, 5.0);
        assert_eq!(
            ou_runtime::app_metrics::probe::SYNTHETIC_SLOTS_RUNNING.read_now(),
            vec![(2.0, Vec::new())]
        );
        assert_eq!(
            ou_runtime::app_metrics::probe::SYNTHETIC_SLOTS_WAITING.read_now(),
            vec![(3.0, Vec::new())]
        );

        // The lane is full and the server does not hold its claim to the room: the probe
        // asks for nothing, every time, and says why.
        for _ in 0..2 {
            let (claimed, _) = daemon
                .claim_and_dispatch_monitors_once(&mut in_flight, None)
                .await?;
            assert_eq!(claimed, 0);
        }
        assert_eq!(server.lists_asked(), 1);
        assert_eq!(server.still_due(), 10);
        assert_eq!(rejected("claim_backpressure") - backpressure, 2.0);
        let diagnostics = daemon.diagnostics(Utc::now());
        assert_eq!(diagnostics["syntheticSlotsUsed"], json!(2));
        assert_eq!(diagnostics["syntheticWaiterCount"], json!(3));
        assert_eq!(diagnostics["syntheticRejectedCount"], json!(7));

        // A check ends: the first waiting takes its slot, and with a place free in the queue
        // the probe asks again.
        runner.end(1);
        wait_until(&|| {
            runner.ended.load(Ordering::SeqCst) == 1 && daemon.synthetic_lane.waiting() == 2
        })
        .await?;
        wait_until(&|| runner.running.load(Ordering::SeqCst) == 2).await?;
        let (claimed, _) = daemon
            .claim_and_dispatch_monitors_once(&mut in_flight, None)
            .await?;
        assert_eq!(claimed, 10);
        assert_eq!(server.lists_asked(), 2);
        assert_eq!(server.still_due(), 0);
        assert_eq!(daemon.synthetic_lane.waiting(), 3);

        // Every check let in runs - two at first, three queued, one more queued - never
        // more than two at once.
        runner.end(usize::from(u16::MAX));
        while in_flight.join_next().await.is_some() {}
        assert_eq!(runner.ended.load(Ordering::SeqCst), 6);
        assert_eq!(runner.peak.load(Ordering::SeqCst), 2);
        assert_eq!(
            (
                daemon.synthetic_lane.running(),
                daemon.synthetic_lane.held()
            ),
            (0, 0)
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_server_that_holds_its_claim_to_the_room_is_asked_on_while_the_lane_is_full(
    ) -> TestResult {
        let server = SyntheticMonitorServer::with_due(10, true);
        let runner = HeldRunner::default();
        let daemon = synthetic_lane_daemon(&server.serve().await?, &runner.serve().await?)?;
        let (queue_full, backpressure) = (
            rejected("waiter_queue_full"),
            rejected("claim_backpressure"),
        );
        let mut in_flight = JoinSet::new();

        // Handed as many synthetic monitors as the lane has room for: none is skipped.
        let (claimed, _) = daemon
            .claim_and_dispatch_monitors_once(&mut in_flight, None)
            .await?;
        assert_eq!(claimed, 5);
        wait_until(&|| runner.running.load(Ordering::SeqCst) == 2).await?;
        assert_eq!(daemon.synthetic_lane.waiting(), 3);

        // Full, but the server leaves the synthetic monitors due: the probe asks on, with no
        // synthetic room, so its other monitors are still handed out.
        let (claimed, _) = daemon
            .claim_and_dispatch_monitors_once(&mut in_flight, None)
            .await?;
        assert_eq!(claimed, 0);
        assert_eq!(*server.synthetic_limits_sent.lock(), [5, 0]);
        assert_eq!(server.still_due(), 5);
        assert_eq!(rejected("waiter_queue_full") - queue_full, 0.0);
        assert_eq!(rejected("claim_backpressure") - backpressure, 0.0);

        runner.end(usize::from(u16::MAX));
        while in_flight.join_next().await.is_some() {}
        assert_eq!(runner.ended.load(Ordering::SeqCst), 5);
        assert_eq!(daemon.synthetic_lane.held(), 0);
        Ok(())
    }

    /// A monitored website that holds each request until the test lets one end, and counts
    /// the requests at once, and which hand-out each came from (`?v=`).
    #[derive(Clone)]
    struct HeldWebsite {
        running: Arc<AtomicUsize>,
        peak: Arc<AtomicUsize>,
        versions: Arc<Mutex<Vec<String>>>,
        gate: Arc<Semaphore>,
    }

    impl HeldWebsite {
        fn new() -> Self {
            Self {
                running: Arc::default(),
                peak: Arc::default(),
                versions: Arc::default(),
                gate: Arc::new(Semaphore::new(0)),
            }
        }

        async fn serve(&self) -> Result<String, Box<dyn std::error::Error>> {
            let app = Router::new()
                .route(
                    "/held",
                    get(
                        |State(site): State<HeldWebsite>,
                         axum::extract::Query(query): axum::extract::Query<
                            std::collections::HashMap<String, String>,
                        >| async move {
                            site.versions
                                .lock()
                                .push(query.get("v").cloned().unwrap_or_default());
                            let now = site.running.fetch_add(1, Ordering::SeqCst) + 1;
                            site.peak.fetch_max(now, Ordering::SeqCst);
                            if let Ok(permit) = site.gate.acquire().await {
                                permit.forget();
                            }
                            site.running.fetch_sub(1, Ordering::SeqCst);
                            "ok"
                        },
                    ),
                )
                .with_state(self.clone());
            Ok(format!("http://{}/held", serve(app).await?))
        }

        fn end(&self, requests: usize) {
            self.gate.add_permits(requests);
        }
    }

    /// The `version`th hand-out of the Website monitor `id`, checking `url` with the version
    /// in its query, as an edit made between hand-outs would change it.
    fn website_hand_out(id: &str, url: &str, version: usize) -> Value {
        json!({
            "_id": id,
            "projectId": "proj-1",
            "monitorType": "Website",
            "monitorSteps": { "monitorStepsInstanceArray": [{
                "id": "step-1",
                "monitorDestination": { "_type": "URL", "value": format!("{url}?v={version}") }
            }] }
        })
    }

    fn overlaps(monitor_type: &str, outcome: &str) -> f64 {
        ou_runtime::app_metrics::probe::MONITOR_CHECK_OVERLAP_COUNT
            .sum_of(&[("monitor.type", monitor_type), ("outcome", outcome)])
    }

    #[tokio::test]
    async fn a_monitor_handed_out_while_its_check_runs_is_checked_once_that_check_ends(
    ) -> TestResult {
        let site = HeldWebsite::new();
        let url = site.serve().await?;
        // Each claim hands out the same monitor, edited in between: version 1, 2, 3, 4.
        let handed = Arc::new(AtomicUsize::new(0));
        let hand_out = {
            let handed = Arc::clone(&handed);
            let url = url.clone();
            move || {
                let version = handed.fetch_add(1, Ordering::SeqCst) + 1;
                async move { Json(json!({ "data": [website_hand_out("mon-dead", &url, version)] })) }
            }
        };
        let app = Router::new()
            .route("/probe-ingest/monitor/list", post(hand_out))
            .route(
                "/probe-ingest/probe/response/ingest-batch",
                post(|| async { Json(json!({ "ok": true })) }),
            );
        let config = daemon_config(&format!("http://{}", serve(app).await?), &[])?;
        let exec = MonitorExecutor::from_config(&config)
            .with_ssrf_policy(crate::test_support::loopback_ssrf_policy());
        let daemon = ProbeDaemon::new(config)?.with_executor(exec);
        let (deferred, superseded) = (
            overlaps("Website", "deferred"),
            overlaps("Website", "superseded"),
        );
        let (logs, _guard) = capture_logs();
        let mut in_flight = JoinSet::new();

        // The first hand-out is checked; its check hangs.
        daemon
            .claim_and_dispatch_monitors_once(&mut in_flight, None)
            .await?;
        wait_until(&|| site.running.load(Ordering::SeqCst) == 1).await?;

        // Handed out three times more while it runs: each waits, the newest in place of the
        // one before it.
        for _ in 0..3 {
            let (claimed, _) = daemon
                .claim_and_dispatch_monitors_once(&mut in_flight, None)
                .await?;
            assert_eq!(claimed, 1);
        }
        assert_eq!(daemon.running_checks.running(), ["mon-dead"]);
        assert_eq!(daemon.running_checks.waiting(), ["mon-dead"]);
        assert_eq!(
            site.versions.lock().len(),
            1,
            "never two checks of it at once"
        );
        assert_eq!(overlaps("Website", "deferred") - deferred, 3.0);
        assert_eq!(overlaps("Website", "superseded") - superseded, 2.0);
        assert_eq!(
            logs.count(
                "WARN message=Monitor mon-dead (Website) was handed out while its last check is \
                 still running"
            ),
            1,
            "said once, at warn, however often it happens"
        );

        // The check ends: the newest hand-out, as the monitor is now, is checked next, in the
        // slot the check leaves.
        site.end(1);
        wait_until(&|| site.versions.lock().len() == 2).await?;
        assert_eq!(*site.versions.lock(), ["1", "4"]);
        assert!(daemon.running_checks.waiting().is_empty());
        site.end(1);
        while in_flight.join_next().await.is_some() {}

        assert_eq!(site.peak.load(Ordering::SeqCst), 1);
        assert_eq!(
            site.versions.lock().len(),
            2,
            "two checks for four hand-outs"
        );
        assert!(daemon.running_checks.running().is_empty());
        assert_eq!(
            daemon.lightweight_sem.available_permits(),
            daemon.config.max_concurrent_monitor_checks()
        );
        Ok(())
    }

    #[tokio::test]
    async fn checks_that_end_before_their_monitor_is_handed_out_again_never_wait() -> TestResult {
        let site = HeldWebsite::new();
        let url = site.serve().await?;
        site.end(usize::from(u16::MAX));
        let handed = Arc::new(AtomicUsize::new(0));
        let hand_out = {
            let handed = Arc::clone(&handed);
            move || {
                let version = handed.fetch_add(1, Ordering::SeqCst) + 1;
                let url = url.clone();
                async move { Json(json!({ "data": [website_hand_out("mon-fine", &url, version)] })) }
            }
        };
        let app = Router::new()
            .route("/probe-ingest/monitor/list", post(hand_out))
            .route(
                "/probe-ingest/probe/response/ingest-batch",
                post(|| async { Json(json!({ "ok": true })) }),
            );
        let config = daemon_config(&format!("http://{}", serve(app).await?), &[])?;
        let exec = MonitorExecutor::from_config(&config)
            .with_ssrf_policy(crate::test_support::loopback_ssrf_policy());
        let daemon = ProbeDaemon::new(config)?.with_executor(exec);
        let deferred = overlaps("Website", "deferred");
        for _ in 0..3 {
            daemon.poll_and_execute_monitors_once().await?;
        }
        assert_eq!(*site.versions.lock(), ["1", "2", "3"]);
        assert_eq!(overlaps("Website", "deferred") - deferred, 0.0);
        assert!(daemon.running_checks.running().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_synthetic_check_that_runs_past_its_interval_hands_its_place_on() -> TestResult {
        // Handed out again and again whatever room is sent: a server from before #12299.
        let server = SyntheticMonitorServer::default();
        let monitor = json!({
            "_id": "mon-syn",
            "projectId": "proj-1",
            "monitorType": "Synthetic Monitor",
            "monitorSteps": { "monitorStepsInstanceArray": [{
                "id": "step-s1",
                "customCode": "return 1;"
            }] }
        });
        *server.due.lock() = vec![monitor.clone(); 4];
        let runner = HeldRunner::default();
        let daemon = synthetic_lane_daemon(&server.serve().await?, &runner.serve().await?)?;
        let deferred = overlaps("Synthetic Monitor", "deferred");
        let mut in_flight = JoinSet::new();

        // Four hand-outs of one synthetic monitor in one batch: one check, one place held.
        let (claimed, _) = daemon
            .claim_and_dispatch_monitors_once(&mut in_flight, None)
            .await?;
        assert_eq!(claimed, 4);
        wait_until(&|| runner.running.load(Ordering::SeqCst) == 1).await?;
        assert_eq!(daemon.synthetic_lane.held(), 1);
        assert_eq!(overlaps("Synthetic Monitor", "deferred") - deferred, 3.0);

        // It ends: the newest hand-out runs in its place, then nothing is held.
        runner.end(1);
        wait_until(&|| runner.ended.load(Ordering::SeqCst) == 1).await?;
        wait_until(&|| runner.running.load(Ordering::SeqCst) == 1).await?;
        assert_eq!(daemon.synthetic_lane.held(), 1);
        runner.end(1);
        while in_flight.join_next().await.is_some() {}
        assert_eq!(runner.ended.load(Ordering::SeqCst), 2);
        assert_eq!(runner.peak.load(Ordering::SeqCst), 1);
        assert_eq!(daemon.synthetic_lane.held(), 0);
        assert!(daemon.running_checks.running().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn daemon_heartbeats_and_fast_monitors_never_block_behind_a_slow_monitor() -> TestResult {
        #[derive(Clone, Default)]
        struct St {
            alive_count: Arc<AtomicUsize>,
            monitor_list_calls: Arc<AtomicUsize>,
            synthetic_slots_seen: Arc<Mutex<Vec<u64>>>,
            ingested: Arc<Mutex<Vec<Value>>>,
            slow_target: String,
            fast_target: String,
        }

        // Slow target pauses 700ms; fast target answers immediately.
        let target_app = Router::new()
            .route(
                "/slow",
                axum_get(|| async {
                    tokio::time::sleep(Duration::from_millis(700)).await;
                    "slow-ok"
                }),
            )
            .route("/fast", axum_get(|| async { "fast-ok" }));
        let target_addr = serve(target_app).await?;
        let st = St {
            slow_target: format!("http://{target_addr}/slow"),
            fast_target: format!("http://{target_addr}/fast"),
            ..St::default()
        };

        let control_app = Router::new()
            .route(
                "/probe-ingest/alive",
                post(|State(s): State<St>| async move {
                    s.alive_count.fetch_add(1, Ordering::SeqCst);
                    Json(json!({ "status": "ok" }))
                }),
            )
            .route(
                "/probe-ingest/monitor/list",
                post(|State(s): State<St>, Json(body): Json<Value>| async move {
                    if let Some(slots) = body.get("syntheticLimit").and_then(Value::as_u64) {
                        s.synthetic_slots_seen.lock().push(slots);
                    }
                    let call = s.monitor_list_calls.fetch_add(1, Ordering::SeqCst);
                    let list = match call {
                        0 => vec![json!({
                            "_id": "mon-slow",
                            "projectId": "proj-1",
                            "monitorType": "Website",
                            "monitorSteps": { "monitorStepsInstanceArray": [{
                                "id": "step-1",
                                "monitorDestination": { "_type": "URL", "value": s.slow_target }
                            }] }
                        })],
                        1 => vec![json!({
                            "_id": "mon-fast",
                            "projectId": "proj-1",
                            "monitorType": "Website",
                            "monitorSteps": { "monitorStepsInstanceArray": [{
                                "id": "step-1",
                                "monitorDestination": { "_type": "URL", "value": s.fast_target }
                            }] }
                        })],
                        _ => Vec::new(),
                    };
                    Json(json!({ "data": list }))
                }),
            )
            .route(
                "/probe-ingest/monitor-test/list",
                post(|| async { Json(json!({ "data": [] })) }),
            )
            .route(
                "/probe-ingest/probe/response/ingest-batch",
                post(|State(s): State<St>, Json(body): Json<Value>| async move {
                    if let Some(arr) = body["probeMonitorResponses"].as_array() {
                        s.ingested.lock().extend(arr.iter().cloned());
                    }
                    Json(json!({ "ok": true }))
                }),
            )
            .with_state(st.clone());

        let control_addr = serve(control_app).await?;
        let mut cfg = daemon_config(
            &format!("http://{control_addr}"),
            &[
                ("PROBE_MONITORING_WORKERS", "2"),
                ("PROBE_MONITOR_FETCH_LIMIT", "1"),
                ("PROBE_INGEST_FLUSH_INTERVAL_MS", "20"),
            ],
        )?;
        cfg.port = 0;

        let exec = MonitorExecutor::from_config(&cfg).with_ssrf_policy(SsrfPolicy {
            allow_private_networks: true,
            allowlist: AllowlistEntry::parse("127.0.0.1/32").into_iter().collect(),
            ..SsrfPolicy::default()
        });
        let daemon = ProbeDaemon::new(cfg)?
            .with_executor(exec)
            .with_intervals(Duration::from_millis(40), Duration::from_millis(60))
            .with_passive_receivers(false);

        let rt = RuntimeState::new("probe", "OneUptime", "18.7.0", "dev");
        let shutdown = ShutdownController::new();
        let sig = shutdown.subscribe();
        let gate = rt.gate().clone();
        let run = tokio::spawn(async move { daemon.run_with_shutdown(rt, sig).await });

        let mon_id = |r: &Value| {
            r["monitorId"]
                .as_str()
                .or_else(|| r["monitorId"]["value"].as_str())
                .unwrap_or_default()
                .to_string()
        };

        // Wait until mon-fast is ingested AND multiple /alive heartbeats fired WHILE mon-slow
        // is still in flight (mon-fast completes before mon-slow!).
        wait_until(&|| {
            st.alive_count.load(Ordering::SeqCst) >= 4
                && st.ingested.lock().iter().any(|r| mon_id(r) == "mon-fast")
        })
        .await?;

        // Wait for mon-slow too before clean shutdown.
        wait_until(&|| st.ingested.lock().iter().any(|r| mon_id(r) == "mon-slow")).await?;

        shutdown.trigger(&gate);
        let _ = joined(run).await??;

        let order: Vec<String> = st.ingested.lock().iter().map(mon_id).collect();
        assert_eq!(
            order.first().map(String::as_str),
            Some("mon-fast"),
            "fast monitor must finish without waiting for slow monitor; order={order:?}"
        );
        // Without a browser runner configured, syntheticLimit must be advertised as 0.
        let synth_slots = st.synthetic_slots_seen.lock().clone();
        assert!(!synth_slots.is_empty());
        assert!(
            synth_slots.iter().all(|&n| n == 0),
            "expected syntheticLimit=0 when browser runner is not ready, got {synth_slots:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn daemon_syncs_snmp_trap_v3_users_and_accepts_encrypted_traps_on_shared_receiver(
    ) -> TestResult {
        let received_traps: Arc<Mutex<Vec<Value>>> = Arc::default();
        let recv_c = Arc::clone(&received_traps);
        let sync_hits = Arc::new(AtomicUsize::new(0));
        let sync_c = Arc::clone(&sync_hits);

        let app = Router::new()
            .route(
                "/probe-ingest/probe/snmp-trap/receiver",
                post(move |Json(body): Json<Value>| {
                    let sync_c = Arc::clone(&sync_c);
                    async move {
                        assert_eq!(body["snmpTrapReceiver"]["isEnabled"], json!(true));
                        sync_c.fetch_add(1, Ordering::SeqCst);
                        Json(json!({
                            "probeId": "probe-sync-v3",
                            "isReportKept": true,
                            "users": [{
                                "username": "synced-v3-user",
                                "projectId": "proj-synced",
                                "securityLevel": "authPriv",
                                "authProtocol": "SHA-512",
                                "authKey": "synced-auth-key",
                                "privProtocol": "DES",
                                "privKey": "synced-priv-key"
                            }]
                        }))
                    }
                }),
            )
            .route(
                "/probe-ingest/probe/snmp-trap/batch",
                post(move |Json(body): Json<Value>| {
                    let recv_c = Arc::clone(&recv_c);
                    async move {
                        if let Some(arr) = body.get("snmpTraps").and_then(Value::as_array) {
                            recv_c.lock().extend(arr.iter().cloned());
                        }
                        Json(json!({ "ok": true }))
                    }
                }),
            );
        let addr = serve(app).await?;
        let base_url = format!("http://{addr}");

        let cfg = daemon_config(
            &base_url,
            &[
                ("PROBE_ID", "probe-sync-v3"),
                ("PROBE_SNMP_TRAP_RECEIVER_ENABLED", "true"),
                ("PROBE_SNMP_TRAP_RECEIVER_PORT", "0"),
            ],
        )?;
        let daemon = ProbeDaemon::new(cfg)?;
        assert_eq!(daemon.snmp_trap_receiver.v3_user_count(), 0);

        let synced_count = daemon.sync_snmp_trap_receiver_users_once().await?;
        assert_eq!(synced_count, 1);
        assert_eq!(sync_hits.load(Ordering::SeqCst), 1);
        assert_eq!(daemon.snmp_trap_receiver.v3_user_count(), 1);

        // Now send a DES+SHA512 encrypted SNMPv3 trap directly into the daemon's shared receiver!
        let eng = [0x80, 0x00, 0x1f, 0x88, 0x42];
        let auth_key = localize_snmp_v3_key("synced-auth-key", &eng, SnmpV3AuthProtocol::Sha512);
        let priv_key = localize_snmp_v3_priv_key(
            "synced-priv-key",
            &eng,
            SnmpV3AuthProtocol::Sha512,
            SnmpV3PrivProtocol::Des,
        );
        let pkt = encode_snmp_v3_priv_pdu_message(
            123,
            &eng,
            2,
            500,
            "synced-v3-user",
            "",
            Some((SnmpV3AuthProtocol::Sha512, &auth_key)),
            Some((SnmpV3PrivProtocol::Des, &priv_key, [0, 0, 0, 2, 9, 8, 7, 6])),
            PDU_TRAP_V2,
            123,
            0,
            0,
            &[SnmpVarbind {
                oid: SNMP_TRAP_OID_VARBIND.to_string(),
                value: SnmpValue::ObjectIdentifier("1.3.6.1.6.3.1.1.5.3".to_string()),
            }],
        )?;
        let _ = daemon
            .snmp_trap_receiver
            .ingest_datagram(&pkt, "10.9.8.7:162".parse()?);
        assert_eq!(daemon.snmp_trap_receiver.buffered_count(), 1);
        let flushed = daemon.snmp_trap_receiver.flush().await?;
        assert_eq!(flushed, 1);

        let got = received_traps.lock().clone();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["securityName"], json!("synced-v3-user"));
        assert_eq!(got[0]["securityLevel"], json!("authPriv"));
        assert_eq!(got[0]["signedBy"], json!({ "projectIds": ["proj-synced"] }));
        Ok(())
    }

    #[tokio::test]
    async fn daemon_dynamically_switches_self_monitoring_from_alive_answers_even_when_telemetry_disabled(
    ) -> TestResult {
        #[derive(Clone)]
        struct CapturedMetricRequest {
            token: Option<String>,
            self_telemetry: Option<String>,
            body: Value,
        }

        #[derive(Clone)]
        struct SelfMonState {
            self_monitoring_on: Arc<AtomicBool>,
            metrics_tokens: Arc<Mutex<Vec<CapturedMetricRequest>>>,
            traces_count: Arc<AtomicUsize>,
        }

        fn gunzip_json(headers: &axum::http::HeaderMap, body: &Bytes) -> Option<Value> {
            let is_gzip = headers
                .get(header::CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.eq_ignore_ascii_case("gzip"));
            let bytes = if is_gzip {
                let mut dec = GzDecoder::new(body.as_ref());
                let mut out = Vec::new();
                dec.read_to_end(&mut out).ok()?;
                out
            } else {
                body.to_vec()
            };
            serde_json::from_slice(&bytes).ok()
        }

        let state = SelfMonState {
            self_monitoring_on: Arc::new(AtomicBool::new(true)),
            metrics_tokens: Arc::default(),
            traces_count: Arc::default(),
        };
        let app =
            Router::new()
                .route(
                    "/probe-ingest/register",
                    post(|| async { Json(json!({ "_id": "probe-dyn-self-mon" })) }),
                )
                .route(
                    "/probe-ingest/alive",
                    post(|State(s): State<SelfMonState>| async move {
                        if s.self_monitoring_on.load(Ordering::SeqCst) {
                            Json(json!({
                                "pendingWork": {},
                                "selfMonitoring": { "ingestionKey": "dynamic-watch-key" }
                            }))
                        } else {
                            Json(json!({ "pendingWork": {} }))
                        }
                    }),
                )
                .route(
                    "/probe-ingest/probe/packet-capture/capability",
                    post(|| async { Json(json!({ "ok": true })) }),
                )
                .route(
                    "/probe-ingest/probe/monitor/list",
                    post(|| async { Json(json!([])) }),
                )
                .route(
                    "/probe-ingest/probe/monitor-test/list",
                    post(|| async { Json(json!([])) }),
                )
                .route(
                    "/probe-ingest/probe/pending-work",
                    post(|| async { Json(json!({ "pendingWork": {} })) }),
                )
                .route(
                    "/otlp/v1/metrics",
                    post(
                        |State(s): State<SelfMonState>,
                         headers: axum::http::HeaderMap,
                         body: Bytes| async move {
                            let tok = headers
                                .get("x-oneuptime-token")
                                .and_then(|v| v.to_str().ok())
                                .map(ToString::to_string);
                            let self_hdr = headers
                                .get("x-oneuptime-self-telemetry")
                                .and_then(|v| v.to_str().ok())
                                .map(ToString::to_string);
                            if let Some(body) = gunzip_json(&headers, &body) {
                                s.metrics_tokens.lock().push(CapturedMetricRequest {
                                    token: tok,
                                    self_telemetry: self_hdr,
                                    body,
                                });
                            }
                            StatusCode::OK
                        },
                    ),
                )
                .route(
                    "/otlp/v1/traces",
                    post(
                        |State(s): State<SelfMonState>,
                         headers: axum::http::HeaderMap,
                         body: Bytes| async move {
                            if gunzip_json(&headers, &body).is_some() {
                                s.traces_count.fetch_add(1, Ordering::SeqCst);
                            }
                            StatusCode::OK
                        },
                    ),
                )
                .route("/otlp/v1/logs", post(|| async { StatusCode::OK }))
                .with_state(state.clone());

        let base = format!("http://{}", serve(app).await?);
        let cfg = daemon_config(
            &base,
            &[
                (
                    "REGISTER_PROBE_KEY",
                    "a-strong-random-register-key-for-selfmon",
                ),
                ("DISABLE_TELEMETRY", "true"),
            ],
        )?;
        let daemon = ProbeDaemon::new(cfg)?
            .with_passive_receivers(false)
            .with_intervals(Duration::from_secs(60), Duration::from_millis(60))
            .with_self_telemetry_intervals(Duration::from_millis(50), Duration::from_millis(40));
        let daemon_handle = daemon.clone();
        let runtime = RuntimeState::new("probe", "OneUptime", "18.8.0", "test");
        let shutdown = ShutdownController::new();
        let task = tokio::spawn(daemon.run_with_shutdown(runtime.clone(), shutdown.subscribe()));

        // Wait until /alive turned self-monitoring ON and metrics + traces reached /otlp/v1/*.
        wait_until(&|| {
            !state.metrics_tokens.lock().is_empty() && state.traces_count.load(Ordering::SeqCst) > 0
        })
        .await?;

        let captured = state
            .metrics_tokens
            .lock()
            .first()
            .cloned()
            .ok_or("no metrics delivered")?;
        assert_eq!(captured.token.as_deref(), Some("dynamic-watch-key"));
        assert_eq!(captured.self_telemetry.as_deref(), Some("true"));
        let res_attrs = captured.body["resourceMetrics"][0]["resource"]["attributes"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(res_attrs.contains(&json!({
            "key": "oneuptime.self",
            "value": { "boolValue": true }
        })));

        // Now turn self-monitoring OFF in `/alive` and verify the daemon stops exporting without restart.
        state.self_monitoring_on.store(false, Ordering::SeqCst);
        wait_until(&|| {
            daemon_handle
                .self_telemetry()
                .active_self_monitoring_target()
                .is_none()
        })
        .await?;

        shutdown.trigger(runtime.gate());
        let _ = joined(task).await?;
        Ok(())
    }
}
