//! Agentless and auxiliary probe pollers covering the full Node probe polling contract:
//! - SNMP trap receiver sync (`POST /probe/snmp-trap/receiver`)
//! - Packet capture capability reporting & work (`POST /probe/packet-capture/{capability,list,response/ingest}`),
//!   run by [`crate::packet_capture`]
//! - Network discovery scans (`POST /probe/discovery-scan/{list,result}`)
//! - Agentless host collection & connection tests (`POST /probe/host/{work,collection,test}`)
//! - Data Observability table-health collection (`POST /probe/data-observability/{work,result}`)
//! - Data Security database & search store scans (`POST /probe/data-security/{work,result}`)
//! - Cloud / Virtualization / Storage Array work:
//!   - VMware (`POST /probe/vmware/{work,collection,test}`)
//!   - XCP-ng (`POST /probe/xcp-ng/{work,collection,test}`)
//!   - Storage Array (`POST /probe/storage-array/{work,collection,test}`)
//!   - OpenStack (`POST /probe/openstack/{work,collection,test}` & `/probe/openstack/checks/{work,report}`)
//!
//! Every claimed job is always answered so no control-plane row is ever left stuck `Running`.
//! Every poller respects [`ProbePendingWorkGate`] and [`ServerBusyTracker`], and refuses
//! customer-credential work on multi-tenant billing-enabled global probes.

use crate::client::{ProbeApiClient, ProbeClientError};
use crate::config::ProbeConfig;
use crate::data_observability;
use crate::data_security;
use crate::discovery::{
    execute_and_report_discovery_scan, expand_scan_targets_bounded, DiscoveryRunOverrides,
};
use crate::host::{
    parse_collection_job as parse_host_collection_job,
    parse_connection_test_job as parse_host_connection_test_job, HostCollectorDeps,
    HostCollectorRouter, HostCollectorState, HOST_PROBE_COLLECTION_CONCURRENCY,
};
use crate::monitors::MonitorExecutor;
use crate::openstack::checks::OpenStackCheckDeps;
use crate::openstack::types::{
    normalize_openstack_auth_url, OpenStackApiCheckJob, OpenStackApiCheckResult,
    OpenStackApiTokenResult, OpenStackCheckFault, OpenStackCheckReport,
    OpenStackCollectionErrorCode, OpenStackCollectionJob, OpenStackCollectionReport,
    OpenStackConnectionTestJob, OpenStackConnectionTestReport, OpenStackLifecycleCheckJob,
    OpenStackLifecycleRun, OPENSTACK_COLLECTION_MAX_PAYLOAD_BYTES,
    OPENSTACK_PROBE_API_CHECK_CONCURRENCY, OPENSTACK_PROBE_COLLECTION_CONCURRENCY,
    OPENSTACK_PROBE_LIFECYCLE_CHECK_CONCURRENCY,
};
use crate::openstack::{
    collect_openstack, run_api_check as execute_openstack_api_check,
    run_lifecycle_check as execute_openstack_lifecycle_check, split_openstack_collection_report,
    test_openstack, OpenStackCollectorDeps, OpenStackPollerState,
};
use crate::packet_capture::PacketCaptures;
use crate::pending_work::{ProbePendingWorkFeature, ProbePendingWorkGate};
use crate::server_busy::{
    ServerBusyTracker, WORK_DATA_OBSERVABILITY, WORK_DATA_SECURITY, WORK_DISCOVERY_SCANS,
    WORK_HOST, WORK_OPENSTACK, WORK_OPENSTACK_CHECKS, WORK_STORAGE_ARRAY, WORK_VMWARE, WORK_XCP_NG,
};
use crate::storage_array::{
    collect_storage_array, production_deps as storage_array_production_deps,
    report_to_json as storage_array_report_to_json,
    test_report_to_json as storage_array_test_report_to_json, test_storage_array,
    StorageArrayCollectionJob, StorageArrayConnectionTestJob, StorageArrayPollerDeps,
    StorageArrayPollerState, STORAGE_ARRAY_PROBE_COLLECTION_CONCURRENCY,
};
use crate::vmware::{
    parse_collection_job as parse_vmware_collection_job,
    parse_connection_test_job as parse_vmware_connection_test_job, soap::VSphereSessionCache,
    VMwareCollector, VMwareCollectorDeps, VMWARE_PROBE_COLLECTION_CONCURRENCY,
};
use crate::xcp_ng::{
    parse_collection_job, parse_connection_test_job, XcpNgCollector, XcpNgCollectorDeps,
    XcpNgCollectorState, XCP_NG_PROBE_COLLECTION_CONCURRENCY,
};
use chrono::{SecondsFormat, Utc};
use futures::stream::{self, StreamExt};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;

/// Maximum upload attempts for an OpenStack lifecycle check report (`REPORT_ATTEMPTS` in
/// `FetchOpenStackChecks.ts`).
const OPENSTACK_CHECK_REPORT_ATTEMPTS: usize = 5;

struct AtomicFlagGuard(Arc<AtomicBool>);

impl AtomicFlagGuard {
    fn try_acquire(flag: &Arc<AtomicBool>) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(Arc::clone(flag)))
    }
}

impl Drop for AtomicFlagGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct RunningSetGuard {
    set: Arc<Mutex<BTreeSet<String>>>,
    id: String,
}

impl RunningSetGuard {
    fn new(set: Arc<Mutex<BTreeSet<String>>>, id: String) -> Self {
        Self { set, id }
    }
}

impl Drop for RunningSetGuard {
    fn drop(&mut self) {
        self.set.lock().remove(&self.id);
    }
}

/// Tracks in-flight auxiliary & agentless jobs across a `ProbeDaemon` instance.
#[derive(Debug, Clone)]
pub struct AgentlessCoordinator {
    config: ProbeConfig,
    client: ProbeApiClient,
    #[allow(dead_code)]
    executor: MonitorExecutor,
    pending_work: ProbePendingWorkGate,
    server_busy: ServerBusyTracker,
    running_discovery_scans: Arc<Mutex<BTreeSet<String>>>,
    packet_captures: PacketCaptures,
    data_security_in_progress: Arc<AtomicBool>,
    running_host_ids: Arc<Mutex<BTreeSet<String>>>,
    running_host_test_ids: Arc<Mutex<BTreeSet<String>>>,
    host_fetch_in_progress: Arc<AtomicBool>,
    host_state: HostCollectorState,
    host_tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
    running_vmware_ids: Arc<Mutex<BTreeSet<String>>>,
    running_vmware_test_ids: Arc<Mutex<BTreeSet<String>>>,
    vmware_fetch_in_progress: Arc<AtomicBool>,
    vmware_sessions: VSphereSessionCache,
    vmware_tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
    running_xcp_ng_ids: Arc<Mutex<BTreeSet<String>>>,
    running_xcp_ng_test_ids: Arc<Mutex<BTreeSet<String>>>,
    xcp_ng_fetch_in_progress: Arc<AtomicBool>,
    xcp_ng_state: XcpNgCollectorState,
    xcp_ng_tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
    running_storage_array_ids: Arc<Mutex<BTreeSet<String>>>,
    running_storage_array_test_ids: Arc<Mutex<BTreeSet<String>>>,
    storage_array_fetch_in_progress: Arc<AtomicBool>,
    storage_array_state: Arc<StorageArrayPollerState>,
    storage_array_tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
    running_openstack_ids: Arc<Mutex<BTreeSet<String>>>,
    running_openstack_test_ids: Arc<Mutex<BTreeSet<String>>>,
    openstack_fetch_in_progress: Arc<AtomicBool>,
    openstack_state: Arc<OpenStackPollerState>,
    openstack_tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
    running_openstack_api_checks: Arc<Mutex<BTreeSet<String>>>,
    running_openstack_lifecycle_checks: Arc<Mutex<BTreeSet<String>>>,
    openstack_checks_fetch_in_progress: Arc<AtomicBool>,
    openstack_check_tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
    data_observability_in_progress: Arc<AtomicBool>,
}

impl AgentlessCoordinator {
    /// Creates a new coordinator backed by the daemon's client, config, and trackers.
    pub fn new(
        config: ProbeConfig,
        client: ProbeApiClient,
        executor: MonitorExecutor,
        pending_work: ProbePendingWorkGate,
        server_busy: ServerBusyTracker,
    ) -> Self {
        let packet_captures = PacketCaptures::new(
            config.packet_capture.clone(),
            client.clone(),
            pending_work.clone(),
            server_busy.clone(),
            Duration::from_millis(config.api_request_timeout_ms),
        );
        Self {
            config,
            client,
            executor,
            pending_work,
            server_busy,
            running_discovery_scans: Arc::default(),
            packet_captures,
            data_security_in_progress: Arc::new(AtomicBool::new(false)),
            running_host_ids: Arc::default(),
            running_host_test_ids: Arc::default(),
            host_fetch_in_progress: Arc::new(AtomicBool::new(false)),
            host_state: HostCollectorState::default(),
            host_tasks: Arc::default(),
            running_vmware_ids: Arc::default(),
            running_vmware_test_ids: Arc::default(),
            vmware_fetch_in_progress: Arc::new(AtomicBool::new(false)),
            vmware_sessions: VSphereSessionCache::new(),
            vmware_tasks: Arc::default(),
            running_xcp_ng_ids: Arc::default(),
            running_xcp_ng_test_ids: Arc::default(),
            xcp_ng_fetch_in_progress: Arc::new(AtomicBool::new(false)),
            xcp_ng_state: XcpNgCollectorState::default(),
            xcp_ng_tasks: Arc::default(),
            running_storage_array_ids: Arc::default(),
            running_storage_array_test_ids: Arc::default(),
            storage_array_fetch_in_progress: Arc::new(AtomicBool::new(false)),
            storage_array_state: Arc::new(StorageArrayPollerState::new()),
            storage_array_tasks: Arc::default(),
            running_openstack_ids: Arc::default(),
            running_openstack_test_ids: Arc::default(),
            openstack_fetch_in_progress: Arc::new(AtomicBool::new(false)),
            openstack_state: Arc::new(OpenStackPollerState::new()),
            openstack_tasks: Arc::default(),
            running_openstack_api_checks: Arc::default(),
            running_openstack_lifecycle_checks: Arc::default(),
            openstack_checks_fetch_in_progress: Arc::new(AtomicBool::new(false)),
            openstack_check_tasks: Arc::default(),
            data_observability_in_progress: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Returns `true` when customer-credential agentless collection is permitted on this probe.
    pub fn is_agentless_allowed(&self) -> bool {
        !self.config.is_multi_tenant_global_probe()
    }

    /// Syncs SNMPv3 trap receiver configuration (`POST /probe/snmp-trap/receiver`).
    pub async fn sync_snmp_trap_receiver_once(&self) -> Result<Value, ProbeClientError> {
        self.sync_snmp_trap_receiver_with_report(None, None).await
    }

    /// Syncs SNMPv3 trap receiver status report (`isEnabled`, `port`, `engineId`, `userCount`,
    /// `refusals`, optional `probeInstanceId`) to `POST /probe/snmp-trap/receiver` matching
    /// `probe_work.rs` and `SyncSnmpTrapReceiver.ts`, returning the server's response JSON.
    pub async fn sync_snmp_trap_receiver_with_report(
        &self,
        user_count: Option<usize>,
        probe_instance_id: Option<&str>,
    ) -> Result<Value, ProbeClientError> {
        let mut report = json!({
            "isEnabled": self.config.snmp_trap_receiver_enabled,
            "refusals": [],
        });
        if self.config.snmp_trap_receiver_enabled {
            report["port"] = json!(self.config.snmp_trap_receiver_port);
            if let Some(ref engine_id) = self.config.snmp_engine_id {
                report["engineId"] = Value::String(engine_id.clone());
            }
            if let Some(count) = user_count {
                report["userCount"] = json!(count);
            }
        }
        let mut payload = json!({
            "snmpTrapReceiver": report,
        });
        if let Some(instance_id) = probe_instance_id.filter(|s| !s.trim().is_empty()) {
            payload["probeInstanceId"] = Value::String(instance_id.to_string());
        }
        self.client.sync_snmp_trap_receiver(payload).await
    }

    /// Reports what this probe can capture on (`POST /probe/packet-capture/capability`).
    pub async fn report_packet_capture_capability_once(&self) -> Result<Value, ProbeClientError> {
        self.packet_captures.report_capability_once().await
    }

    /// One tick of the packet captures (`POST /probe/packet-capture/list`): stops the running
    /// captures the answer names and starts the new ones, each in a task of its own. Returns how
    /// many captures were handed out.
    pub async fn poll_packet_captures_once(&self, now_ms: u64) -> Result<usize, ProbeClientError> {
        Ok(self.packet_captures.poll_once(now_ms).await)
    }

    /// Polls `POST /probe/discovery-scan/list`, runs full Node-parity subnet discovery scans
    /// (CIDR + octet ranges up to 32,768 hosts, `fping`/`ping` pre-sweep, multi-credential SNMP
    /// v1/v2c/v3, reverse DNS, NetBIOS NBSTAT, incremental progress uploads, and scan deadlines),
    /// and posts progress + final results to `POST /probe/discovery-scan/result`.
    pub async fn poll_discovery_scans_once(&self, now_ms: u64) -> Result<usize, ProbeClientError> {
        let running: Vec<String> = self
            .running_discovery_scans
            .lock()
            .iter()
            .cloned()
            .collect();
        let max_concurrent = self.config.discovery_max_concurrent_scans.max(1);
        if running.len() >= max_concurrent {
            return Ok(0);
        }
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::DiscoveryScans,
            !running.is_empty(),
            None,
            now_ms,
        ) {
            return Ok(0);
        }
        if self.server_busy.is_backing_off(WORK_DISCOVERY_SCANS) {
            return Ok(0);
        }
        self.pending_work
            .mark_polled(ProbePendingWorkFeature::DiscoveryScans, now_ms);

        let body = match self.client.fetch_discovery_scans(&running).await {
            Ok(b) => b,
            Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                self.server_busy.note(WORK_DISCOVERY_SCANS, &err);
                return Ok(0);
            }
            Err(err) => return Err(err),
        };

        let scans = extract_array(&body, "scans");
        let mut claimed: Vec<(String, Value)> = Vec::new();
        for scan in scans {
            let Some(scan_id) = extract_string_id(&scan, &["_id", "id"]) else {
                continue;
            };
            let mut guard = self.running_discovery_scans.lock();
            if guard.len() >= max_concurrent || !guard.insert(scan_id.clone()) {
                continue;
            }
            claimed.push((scan_id, scan));
        }

        let count = claimed.len();
        let overrides = DiscoveryRunOverrides::default();
        stream::iter(claimed)
            .for_each_concurrent(max_concurrent, |(scan_id, scan)| {
                let config = self.config.clone();
                let client = self.client.clone();
                let running_set = Arc::clone(&self.running_discovery_scans);
                let overrides = overrides.clone();
                async move {
                    execute_and_report_discovery_scan(
                        &config, &client, &scan_id, &scan, &overrides,
                    )
                    .await;
                    running_set.lock().remove(&scan_id);
                }
            })
            .await;
        Ok(count)
    }

    /// Returns the host IDs currently being collected by this coordinator.
    pub fn running_host_ids(&self) -> Vec<String> {
        self.running_host_ids.lock().iter().cloned().collect()
    }

    /// Awaits all currently spawned agentless host collection and connection-test tasks.
    pub async fn wait_for_host_tasks(&self) {
        loop {
            let handles: Vec<JoinHandle<()>> = {
                let mut guard = self.host_tasks.lock();
                std::mem::take(&mut *guard)
            };
            if handles.is_empty() {
                break;
            }
            for handle in handles {
                let _ = handle.await;
            }
        }
    }

    /// Polls `POST /probe/host/work`, runs up to [`HOST_PROBE_COLLECTION_CONCURRENCY`] (16)
    /// concurrent agentless host collections (SSH, WinRM, SNMP, Redfish) and concurrent
    /// on-demand connection tests, and reports gzip-compressed OTLP metrics to
    /// `POST /probe/host/collection` and test results to `POST /probe/host/test`.
    pub async fn poll_host_work_once(&self, now_ms: u64) -> Result<usize, ProbeClientError> {
        let deps = Arc::new(HostCollectorDeps::production(
            self.config.trusted_cas.clone(),
        ));
        self.poll_host_work_once_with_deps(now_ms, deps).await
    }

    /// Same as [`Self::poll_host_work_once`], with injectable protocol dependencies for tests.
    pub async fn poll_host_work_once_with_deps(
        &self,
        now_ms: u64,
        deps: Arc<HostCollectorDeps>,
    ) -> Result<usize, ProbeClientError> {
        if !self.is_agentless_allowed() {
            return Ok(0);
        }
        let Some(fetch_guard) = AtomicFlagGuard::try_acquire(&self.host_fetch_in_progress) else {
            tracing::debug!("Previous agentless host work request is still in flight.");
            return Ok(0);
        };
        let running = self.running_host_ids();
        let has_local_work = !running.is_empty() || !self.running_host_test_ids.lock().is_empty();
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::HostCollection,
            has_local_work,
            None,
            now_ms,
        ) {
            return Ok(0);
        }
        if self.server_busy.is_backing_off(WORK_HOST) {
            return Ok(0);
        }
        self.pending_work
            .mark_polled(ProbePendingWorkFeature::HostCollection, now_ms);

        let body = match self.client.fetch_host_work(&running).await {
            Ok(b) => b,
            Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                self.server_busy.note(WORK_HOST, &err);
                return Ok(0);
            }
            Err(err) => return Err(err),
        };
        drop(fetch_guard);

        self.host_tasks.lock().retain(|h| !h.is_finished());

        let collections = extract_array(&body, "collections");
        let tests = extract_array(&body, "tests");
        let mut started = 0usize;

        for raw_job in collections {
            let Some(job) = parse_host_collection_job(&raw_job) else {
                continue;
            };
            {
                let mut guard = self.running_host_ids.lock();
                if guard.contains(&job.host_id) {
                    continue;
                }
                if guard.len() >= HOST_PROBE_COLLECTION_CONCURRENCY {
                    tracing::warn!(
                        host_id = %job.host_id,
                        limit = HOST_PROBE_COLLECTION_CONCURRENCY,
                        "Agentless host collection skipped: concurrency limit already reached"
                    );
                    continue;
                }
                guard.insert(job.host_id.clone());
            }

            let client = self.client.clone();
            let state = self.host_state.clone();
            let deps = Arc::clone(&deps);
            let running_set = Arc::clone(&self.running_host_ids);
            let handle = tokio::spawn(async move {
                let host_id = job.host_id.clone();
                let _running_guard = RunningSetGuard::new(running_set, host_id.clone());
                let report = HostCollectorRouter::collect_with_deps(&job, &state, &deps).await;
                let label = if job.host_name.is_empty() {
                    host_id.as_str()
                } else {
                    job.host_name.as_str()
                };
                tracing::debug!(
                    host = %label,
                    succeeded = report.succeeded,
                    error_code = ?report.error_code,
                    duration_ms = report.duration_ms,
                    "Agentless host collection finished"
                );
                match serde_json::to_value(&report) {
                    Ok(payload) => match client.ingest_host_collection(payload).await {
                        Ok(answer) if answer.get("accepted") == Some(&Value::Bool(false)) => {
                            let reason = answer
                                .get("reason")
                                .and_then(Value::as_str)
                                .unwrap_or("no reason given");
                            tracing::warn!(
                                host_id = %host_id,
                                reason = %reason,
                                "Agentless host collection report was not accepted"
                            );
                        }
                        Ok(_) => {}
                        Err(err) => {
                            tracing::warn!(
                                host_id = %host_id,
                                error = %err,
                                "failed to report host collection"
                            );
                        }
                    },
                    Err(err) => {
                        tracing::warn!(
                            host_id = %host_id,
                            error = %err,
                            "failed to serialize host collection report"
                        );
                    }
                }
            });
            self.host_tasks.lock().push(handle);
            started += 1;
        }

        // Connection tests run immediately alongside scheduled collections.
        for raw_job in tests {
            let Some(job) = parse_host_connection_test_job(&raw_job) else {
                continue;
            };
            if !self
                .running_host_test_ids
                .lock()
                .insert(job.host_connection_test_id.clone())
            {
                continue;
            }

            let client = self.client.clone();
            let deps = Arc::clone(&deps);
            let running_tests = Arc::clone(&self.running_host_test_ids);
            let handle = tokio::spawn(async move {
                let test_id = job.host_connection_test_id.clone();
                let _running_guard = RunningSetGuard::new(running_tests, test_id.clone());
                let report = HostCollectorRouter::test_with_deps(&job, &deps).await;
                match serde_json::to_value(&report) {
                    Ok(payload) => match client.ingest_host_test(payload).await {
                        Ok(answer) if answer.get("accepted") == Some(&Value::Bool(false)) => {
                            let reason = answer
                                .get("reason")
                                .and_then(Value::as_str)
                                .unwrap_or("no reason given");
                            tracing::warn!(
                                host_connection_test_id = %test_id,
                                reason = %reason,
                                "Agentless host connection test report was not accepted"
                            );
                        }
                        Ok(_) => {}
                        Err(err) => {
                            tracing::warn!(
                                test_id = %test_id,
                                error = %err,
                                "failed to report host test"
                            );
                        }
                    },
                    Err(err) => {
                        tracing::warn!(
                            test_id = %test_id,
                            error = %err,
                            "failed to serialize host test report"
                        );
                    }
                }
            });
            self.host_tasks.lock().push(handle);
            started += 1;
        }

        Ok(started)
    }

    /// Polls `POST /probe/data-observability/work`, validates environment variable names,
    /// collects catalog table health read-only, and posts to `POST /probe/data-observability/result`.
    /// Runs at most one tick at a time (`CollectTableHealth.ts`).
    pub async fn poll_data_observability_once(
        &self,
        now_ms: u64,
        env_lookup: &(dyn Fn(&str) -> Option<String> + Send + Sync),
    ) -> Result<usize, ProbeClientError> {
        if !self.is_agentless_allowed() {
            return Ok(0);
        }
        let Some(_tick_guard) = AtomicFlagGuard::try_acquire(&self.data_observability_in_progress)
        else {
            tracing::debug!("The previous Data Observability collection is still running.");
            return Ok(0);
        };
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::DataObservability,
            false,
            None,
            now_ms,
        ) {
            return Ok(0);
        }
        if self.server_busy.is_backing_off(WORK_DATA_OBSERVABILITY) {
            return Ok(0);
        }
        self.pending_work
            .mark_polled(ProbePendingWorkFeature::DataObservability, now_ms);

        let body = match self.client.fetch_data_observability_work().await {
            Ok(b) => b,
            Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                self.server_busy.note(WORK_DATA_OBSERVABILITY, &err);
                return Ok(0);
            }
            Err(err) => return Err(err),
        };

        let stores = extract_array(&body, "stores");
        let mut reported = 0usize;
        for store in stores {
            let Some(report) =
                data_observability::collect_store(&store, env_lookup, &self.config.trusted_cas)
                    .await
            else {
                continue;
            };
            reported += 1;
            let data_store_id = report.data_store_id.clone();
            let outcome = if report.error.is_some() {
                "failed"
            } else {
                "done"
            };
            tracing::debug!("Data Observability collection of store {data_store_id}: {outcome}.");
            if let Ok(payload) = serde_json::to_value(&report) {
                if let Err(err) = self.client.ingest_data_observability_result(payload).await {
                    tracing::warn!(
                        data_store_id,
                        error = %err,
                        "failed to report data observability result"
                    );
                }
            }
        }
        Ok(reported)
    }

    /// Polls `POST /probe/data-security/work`, validates environment variable names,
    /// scans SQL/search stores read-only without ever emitting raw values or secrets,
    /// and posts to `POST /probe/data-security/result`.
    pub async fn poll_data_security_once(
        &self,
        now_ms: u64,
        env_lookup: &(dyn Fn(&str) -> Option<String> + Send + Sync),
    ) -> Result<usize, ProbeClientError> {
        if !self.is_agentless_allowed() {
            return Ok(0);
        }
        let Some(_in_progress) = AtomicFlagGuard::try_acquire(&self.data_security_in_progress)
        else {
            tracing::debug!("previous Data Security scan tick is still running; skipping");
            return Ok(0);
        };
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::DataSecurity,
            false,
            None,
            now_ms,
        ) {
            return Ok(0);
        }
        if self.server_busy.is_backing_off(WORK_DATA_SECURITY) {
            return Ok(0);
        }
        self.pending_work
            .mark_polled(ProbePendingWorkFeature::DataSecurity, now_ms);

        let body = match self.client.fetch_data_security_work().await {
            Ok(b) => b,
            Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                self.server_busy.note(WORK_DATA_SECURITY, &err);
                return Ok(0);
            }
            Err(err) => return Err(err),
        };

        let stores = extract_array(&body, "stores");
        let mut scanned = 0usize;
        for store in stores {
            let Some(report) =
                data_security::scan_store(&store, env_lookup, &self.config.trusted_cas).await
            else {
                continue;
            };
            scanned += 1;
            tracing::debug!(
                data_store_id = %report.data_store_id,
                failed = report.error.is_some(),
                "Data Security scan finished"
            );
            let payload = match serde_json::to_value(&report) {
                Ok(v) => v,
                Err(err) => {
                    tracing::warn!(
                        data_store_id = %report.data_store_id,
                        error = %err,
                        "failed to serialize data security report"
                    );
                    continue;
                }
            };
            if let Err(err) = self.client.ingest_data_security_result(payload).await {
                tracing::warn!(
                    data_store_id = %report.data_store_id,
                    error = %err,
                    "failed to report data security result"
                );
            }
        }
        Ok(scanned)
    }

    /// Returns the IDs of VMware vCenters currently being collected in background tasks.
    pub fn running_vmware_vcenter_ids(&self) -> Vec<String> {
        self.running_vmware_ids.lock().iter().cloned().collect()
    }

    /// Awaits every spawned VMware collection and connection-test task (used in tests and shutdown).
    pub async fn wait_for_vmware_tasks(&self) {
        loop {
            let handles: Vec<JoinHandle<()>> = {
                let mut guard = self.vmware_tasks.lock();
                std::mem::take(&mut *guard)
            };
            if handles.is_empty() {
                break;
            }
            for handle in handles {
                let _ = handle.await;
            }
        }
    }

    /// Polls `POST /probe/vmware/work`, spawns claimed vCenter collections (capped at
    /// [`VMWARE_PROBE_COLLECTION_CONCURRENCY`]) and connection tests concurrently, and reports
    /// gzip-compressed metrics to `/probe/vmware/collection` and test results to `/probe/vmware/test`
    /// (`packages/Probe/Jobs/VMware/FetchVMwareWork.ts`).
    pub async fn poll_vmware_work_once(&self, now_ms: u64) -> Result<usize, ProbeClientError> {
        let deps = Arc::new(VMwareCollectorDeps::production(
            self.config.trusted_cas.clone(),
            self.config.probe_version.clone(),
        ));
        self.poll_vmware_work_once_with_deps(now_ms, deps).await
    }

    /// Same as [`Self::poll_vmware_work_once`] with injectable [`VMwareCollectorDeps`] for tests.
    pub async fn poll_vmware_work_once_with_deps(
        &self,
        now_ms: u64,
        deps: Arc<VMwareCollectorDeps>,
    ) -> Result<usize, ProbeClientError> {
        if !self.is_agentless_allowed() {
            return Ok(0);
        }
        let running: Vec<String> = self.running_vmware_ids.lock().iter().cloned().collect();
        let has_running_tests = !self.running_vmware_test_ids.lock().is_empty();
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::VMware,
            !running.is_empty() || has_running_tests,
            None,
            now_ms,
        ) {
            return Ok(0);
        }
        if self.server_busy.is_backing_off(WORK_VMWARE) {
            return Ok(0);
        }
        let Some(_fetch_guard) = AtomicFlagGuard::try_acquire(&self.vmware_fetch_in_progress)
        else {
            tracing::debug!("Previous VMware work request is still in flight.");
            return Ok(0);
        };
        self.pending_work
            .mark_polled(ProbePendingWorkFeature::VMware, now_ms);

        let body = match self.client.fetch_vmware_work(&running).await {
            Ok(b) => b,
            Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                self.server_busy.note(WORK_VMWARE, &err);
                return Ok(0);
            }
            Err(err) => return Err(err),
        };
        drop(_fetch_guard);

        // Prune finished background task handles so the vector stays tiny.
        self.vmware_tasks.lock().retain(|h| !h.is_finished());

        let collections = extract_array(&body, "collections");
        let tests = extract_array(&body, "tests");
        let mut started = 0usize;

        for raw in collections {
            let Some(job) = parse_vmware_collection_job(&raw) else {
                continue;
            };
            {
                let mut guard = self.running_vmware_ids.lock();
                if guard.contains(&job.vmware_vcenter_id) {
                    continue;
                }
                if guard.len() >= VMWARE_PROBE_COLLECTION_CONCURRENCY {
                    tracing::warn!(
                        vmware_vcenter_id = %job.vmware_vcenter_id,
                        concurrency = VMWARE_PROBE_COLLECTION_CONCURRENCY,
                        "VMware collection skipped: maximum concurrent collections already running"
                    );
                    continue;
                }
                guard.insert(job.vmware_vcenter_id.clone());
            }
            started += 1;
            let client = self.client.clone();
            let sessions = self.vmware_sessions.clone();
            let running_set = Arc::clone(&self.running_vmware_ids);
            let deps = Arc::clone(&deps);
            let handle = tokio::spawn(async move {
                let vcenter_id = job.vmware_vcenter_id.clone();
                let vcenter_label = if job.vcenter_name.is_empty() {
                    vcenter_id.clone()
                } else {
                    job.vcenter_name.clone()
                };
                let report = VMwareCollector::collect_with_deps(&job, &sessions, &deps).await;
                tracing::debug!(
                    vcenter = %vcenter_label,
                    status = %report.status,
                    error_code = ?report.error_code,
                    duration_ms = report.duration_in_ms,
                    "VMware collection finished"
                );
                match serde_json::to_value(&report) {
                    Ok(payload) => match client.ingest_vmware_collection(payload).await {
                        Ok(answer) => {
                            if answer.get("accepted").and_then(Value::as_bool) == Some(false) {
                                let reason = answer
                                    .get("reason")
                                    .and_then(Value::as_str)
                                    .unwrap_or("no reason given");
                                tracing::warn!(
                                    vmware_vcenter_id = %vcenter_id,
                                    reason,
                                    "The collection report of vCenter was not accepted"
                                );
                            }
                        }
                        Err(err) => {
                            tracing::warn!(
                                vmware_vcenter_id = %vcenter_id,
                                error = %err,
                                "failed to report VMware collection"
                            );
                        }
                    },
                    Err(err) => {
                        tracing::warn!(
                            vmware_vcenter_id = %vcenter_id,
                            error = %err,
                            "failed to serialize VMware collection report"
                        );
                    }
                }
                running_set.lock().remove(&vcenter_id);
            });
            self.vmware_tasks.lock().push(handle);
        }

        // Connection tests run immediately alongside collections so dashboard users do not wait.
        for raw in tests {
            let Some(job) = parse_vmware_connection_test_job(&raw) else {
                continue;
            };
            if !self
                .running_vmware_test_ids
                .lock()
                .insert(job.vmware_vcenter_connection_test_id.clone())
            {
                continue;
            }
            started += 1;
            let client = self.client.clone();
            let running_tests = Arc::clone(&self.running_vmware_test_ids);
            let deps = Arc::clone(&deps);
            let handle = tokio::spawn(async move {
                let test_id = job.vmware_vcenter_connection_test_id.clone();
                let report = VMwareCollector::test_with_deps(&job, &deps).await;
                match serde_json::to_value(&report) {
                    Ok(payload) => {
                        if let Err(err) = client.ingest_vmware_test(payload).await {
                            tracing::warn!(
                                vmware_test_id = %test_id,
                                error = %err,
                                "failed to report VMware test"
                            );
                        }
                    }
                    Err(err) => {
                        tracing::warn!(
                            vmware_test_id = %test_id,
                            error = %err,
                            "failed to serialize VMware test report"
                        );
                    }
                }
                running_tests.lock().remove(&test_id);
            });
            self.vmware_tasks.lock().push(handle);
        }

        Ok(started)
    }

    /// Returns the XCP-ng connection IDs currently being collected by this coordinator.
    pub fn running_xcp_ng_connection_ids(&self) -> Vec<String> {
        self.running_xcp_ng_ids.lock().iter().cloned().collect()
    }

    /// Awaits all currently spawned XCP-ng collection and connection test background tasks.
    pub async fn wait_for_xcp_ng_tasks(&self) {
        loop {
            let handles: Vec<JoinHandle<()>> = {
                let mut guard = self.xcp_ng_tasks.lock();
                std::mem::take(&mut *guard)
            };
            if handles.is_empty() {
                break;
            }
            for handle in handles {
                let _ = handle.await;
            }
        }
    }

    /// Polls `POST /probe/xcp-ng/work`, runs up to [`XCP_NG_PROBE_COLLECTION_CONCURRENCY`]
    /// concurrent XCP-ng collections (Xen Orchestra OpenMetrics + REST events or direct XAPI
    /// JSON-RPC + RRD) and on-demand connection tests, and posts gzip-compressed collection
    /// reports to `POST /probe/xcp-ng/collection` and test reports to `POST /probe/xcp-ng/test`.
    pub async fn poll_xcp_ng_work_once(&self, now_ms: u64) -> Result<usize, ProbeClientError> {
        let deps = Arc::new(XcpNgCollectorDeps::production(
            self.config.trusted_cas.clone(),
            self.config.probe_version.clone(),
        ));
        self.poll_xcp_ng_work_once_with_deps(now_ms, deps).await
    }

    /// Same as [`Self::poll_xcp_ng_work_once`], with injectable transport/DNS dependencies for tests.
    pub async fn poll_xcp_ng_work_once_with_deps(
        &self,
        now_ms: u64,
        deps: Arc<XcpNgCollectorDeps>,
    ) -> Result<usize, ProbeClientError> {
        if !self.is_agentless_allowed() {
            return Ok(0);
        }
        let Some(fetch_guard) = AtomicFlagGuard::try_acquire(&self.xcp_ng_fetch_in_progress) else {
            tracing::debug!("Previous XCP-ng work request is still in flight.");
            return Ok(0);
        };
        let running = self.running_xcp_ng_connection_ids();
        let has_local_work = !running.is_empty() || !self.running_xcp_ng_test_ids.lock().is_empty();
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::XcpNg,
            has_local_work,
            None,
            now_ms,
        ) {
            return Ok(0);
        }
        if self.server_busy.is_backing_off(WORK_XCP_NG) {
            return Ok(0);
        }
        self.pending_work
            .mark_polled(ProbePendingWorkFeature::XcpNg, now_ms);

        let body = match self.client.fetch_xcp_ng_work(&running).await {
            Ok(b) => b,
            Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                self.server_busy.note(WORK_XCP_NG, &err);
                return Ok(0);
            }
            Err(err) => return Err(err),
        };
        drop(fetch_guard);

        self.xcp_ng_tasks.lock().retain(|h| !h.is_finished());

        let collections = extract_array(&body, "collections");
        let tests = extract_array(&body, "tests");
        let mut started = 0usize;

        for raw_job in collections {
            let Some(job) = parse_collection_job(&raw_job) else {
                continue;
            };
            {
                let mut guard = self.running_xcp_ng_ids.lock();
                if guard.contains(&job.xcp_ng_connection_id) {
                    continue;
                }
                if guard.len() >= XCP_NG_PROBE_COLLECTION_CONCURRENCY {
                    tracing::warn!(
                        xcp_ng_connection_id = %job.xcp_ng_connection_id,
                        limit = XCP_NG_PROBE_COLLECTION_CONCURRENCY,
                        "XCP-ng collection skipped: concurrency limit already reached"
                    );
                    continue;
                }
                guard.insert(job.xcp_ng_connection_id.clone());
            }

            let client = self.client.clone();
            let state = self.xcp_ng_state.clone();
            let deps = Arc::clone(&deps);
            let running_set = Arc::clone(&self.running_xcp_ng_ids);
            let handle = tokio::spawn(async move {
                let conn_id = job.xcp_ng_connection_id.clone();
                let _running_guard = RunningSetGuard::new(running_set, conn_id.clone());
                let report = XcpNgCollector::collect_with_deps(&job, &state, &deps).await;
                let label = if job.connection_name.is_empty() {
                    conn_id.as_str()
                } else {
                    job.connection_name.as_str()
                };
                tracing::debug!(
                    connection = %label,
                    status = %report.status,
                    error_code = ?report.error_code,
                    duration_in_ms = report.duration_in_ms,
                    "XCP-ng collection finished"
                );
                match serde_json::to_value(&report) {
                    Ok(payload) => match client.ingest_xcp_ng_collection(payload).await {
                        Ok(answer) if answer.get("accepted") == Some(&Value::Bool(false)) => {
                            let reason = answer
                                .get("reason")
                                .and_then(Value::as_str)
                                .unwrap_or("no reason given");
                            tracing::warn!(
                                xcp_ng_connection_id = %conn_id,
                                reason = %reason,
                                "The collection report of XCP-ng connection was not accepted"
                            );
                        }
                        Ok(_) => {}
                        Err(err) => {
                            tracing::warn!(
                                xcp_ng_connection_id = %conn_id,
                                error = %err,
                                "failed to report XCP-ng collection"
                            );
                        }
                    },
                    Err(err) => {
                        tracing::warn!(
                            xcp_ng_connection_id = %conn_id,
                            error = %err,
                            "failed to serialize XCP-ng collection report"
                        );
                    }
                }
            });
            self.xcp_ng_tasks.lock().push(handle);
            started += 1;
        }

        // Tests are a person waiting in the dashboard: run concurrently alongside collections.
        for raw_job in tests {
            let Some(job) = parse_connection_test_job(&raw_job) else {
                continue;
            };
            if !self
                .running_xcp_ng_test_ids
                .lock()
                .insert(job.xcp_ng_connection_test_id.clone())
            {
                continue;
            }

            let client = self.client.clone();
            let deps = Arc::clone(&deps);
            let running_tests = Arc::clone(&self.running_xcp_ng_test_ids);
            let handle = tokio::spawn(async move {
                let test_id = job.xcp_ng_connection_test_id.clone();
                let _running_guard = RunningSetGuard::new(running_tests, test_id.clone());
                let report = XcpNgCollector::test_with_deps(&job, &deps).await;
                match serde_json::to_value(&report) {
                    Ok(payload) => match client.ingest_xcp_ng_test(payload).await {
                        Ok(answer) if answer.get("accepted") == Some(&Value::Bool(false)) => {
                            let reason = answer
                                .get("reason")
                                .and_then(Value::as_str)
                                .unwrap_or("no reason given");
                            tracing::warn!(
                                xcp_ng_test_id = %test_id,
                                reason = %reason,
                                "The XCP-ng connection test report was not accepted"
                            );
                        }
                        Ok(_) => {}
                        Err(err) => {
                            tracing::warn!(
                                xcp_ng_test_id = %test_id,
                                error = %err,
                                "failed to report XCP-ng test"
                            );
                        }
                    },
                    Err(err) => {
                        tracing::warn!(
                            xcp_ng_test_id = %test_id,
                            error = %err,
                            "failed to serialize XCP-ng test report"
                        );
                    }
                }
            });
            self.xcp_ng_tasks.lock().push(handle);
            started += 1;
        }

        Ok(started)
    }

    /// Returns the IDs of storage array connections currently being collected by this probe.
    pub fn running_storage_array_connection_ids(&self) -> Vec<String> {
        self.running_storage_array_ids
            .lock()
            .iter()
            .cloned()
            .collect()
    }

    /// Awaits every currently spawned storage array collection and connection test task.
    pub async fn wait_for_storage_array_tasks(&self) {
        loop {
            let handles: Vec<JoinHandle<()>> = {
                let mut tasks = self.storage_array_tasks.lock();
                std::mem::take(&mut *tasks)
            };
            if handles.is_empty() {
                break;
            }
            for handle in handles {
                let _ = handle.await;
            }
        }
    }

    /// Polls `POST /probe/storage-array/work`, runs up to
    /// [`STORAGE_ARRAY_PROBE_COLLECTION_CONCURRENCY`] concurrent storage array collections
    /// (Dell PowerMax Unisphere, HPE Nimble, HPE 3PAR/Primera/Alletra WSAPI) and urgent
    /// connection tests, and posts gzip-compressed collection reports to
    /// `POST /probe/storage-array/collection` and test reports to `POST /probe/storage-array/test`.
    pub async fn poll_storage_array_work_once(
        &self,
        now_ms: u64,
    ) -> Result<usize, ProbeClientError> {
        let deps = storage_array_production_deps(
            self.config.trusted_cas.clone(),
            self.config.probe_version.clone(),
        );
        self.poll_storage_array_work_once_with_deps(now_ms, deps)
            .await
    }

    /// Same as [`Self::poll_storage_array_work_once`], with injectable transport/DNS dependencies for tests.
    pub async fn poll_storage_array_work_once_with_deps(
        &self,
        now_ms: u64,
        deps: Arc<StorageArrayPollerDeps>,
    ) -> Result<usize, ProbeClientError> {
        if !self.is_agentless_allowed() {
            return Ok(0);
        }
        let Some(fetch_guard) = AtomicFlagGuard::try_acquire(&self.storage_array_fetch_in_progress)
        else {
            tracing::debug!("Previous storage array work request is still in flight.");
            return Ok(0);
        };
        let running = self.running_storage_array_connection_ids();
        let has_local_work =
            !running.is_empty() || !self.running_storage_array_test_ids.lock().is_empty();
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::StorageArray,
            has_local_work,
            None,
            now_ms,
        ) {
            return Ok(0);
        }
        if self.server_busy.is_backing_off(WORK_STORAGE_ARRAY) {
            return Ok(0);
        }
        self.pending_work
            .mark_polled(ProbePendingWorkFeature::StorageArray, now_ms);

        let body = match self.client.fetch_storage_array_work(&running).await {
            Ok(b) => b,
            Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                self.server_busy.note(WORK_STORAGE_ARRAY, &err);
                return Ok(0);
            }
            Err(err) => return Err(err),
        };
        drop(fetch_guard);

        self.storage_array_tasks.lock().retain(|h| !h.is_finished());

        let collections = extract_array(&body, "collections");
        let tests = extract_array(&body, "tests");
        let mut started = 0usize;

        for raw_job in collections {
            let Some(job) = StorageArrayCollectionJob::from_json(&raw_job) else {
                continue;
            };
            {
                let mut guard = self.running_storage_array_ids.lock();
                if guard.contains(&job.storage_array_connection_id) {
                    continue;
                }
                if guard.len() >= STORAGE_ARRAY_PROBE_COLLECTION_CONCURRENCY {
                    tracing::warn!(
                        storage_array_connection_id = %job.storage_array_connection_id,
                        limit = STORAGE_ARRAY_PROBE_COLLECTION_CONCURRENCY,
                        "Storage array collection skipped: concurrency limit already reached"
                    );
                    continue;
                }
                guard.insert(job.storage_array_connection_id.clone());
            }

            let client = self.client.clone();
            let state = Arc::clone(&self.storage_array_state);
            let deps = Arc::clone(&deps);
            let running_set = Arc::clone(&self.running_storage_array_ids);
            let handle = tokio::spawn(async move {
                let conn_id = job.storage_array_connection_id.clone();
                let _running_guard = RunningSetGuard::new(running_set, conn_id.clone());
                let report = collect_storage_array(&job, &state, &deps).await;
                let label = if job.connection_name.is_empty() {
                    conn_id.as_str()
                } else {
                    job.connection_name.as_str()
                };
                tracing::debug!(
                    connection = %label,
                    status = %report.status,
                    error_code = ?report.error_code,
                    duration_in_ms = report.duration_in_ms,
                    "Storage array collection finished"
                );
                let payload = storage_array_report_to_json(&report);
                match client.ingest_storage_array_collection(payload).await {
                    Ok(answer) if answer.get("accepted") == Some(&Value::Bool(false)) => {
                        let reason = answer
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or("no reason given");
                        tracing::warn!(
                            storage_array_connection_id = %conn_id,
                            reason = %reason,
                            "The collection report of storage array connection was not accepted"
                        );
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::warn!(
                            storage_array_connection_id = %conn_id,
                            error = %err,
                            "failed to report storage array collection"
                        );
                    }
                }
            });
            self.storage_array_tasks.lock().push(handle);
            started += 1;
        }

        // Tests are a person waiting in the dashboard: run concurrently alongside collections.
        for raw_job in tests {
            let Some(job) = StorageArrayConnectionTestJob::from_json(&raw_job) else {
                continue;
            };
            if !self
                .running_storage_array_test_ids
                .lock()
                .insert(job.storage_array_connection_test_id.clone())
            {
                continue;
            }

            let client = self.client.clone();
            let deps = Arc::clone(&deps);
            let running_tests = Arc::clone(&self.running_storage_array_test_ids);
            let handle = tokio::spawn(async move {
                let test_id = job.storage_array_connection_test_id.clone();
                let _running_guard = RunningSetGuard::new(running_tests, test_id.clone());
                let report = test_storage_array(&job, &deps).await;
                let payload = storage_array_test_report_to_json(&report);
                match client.ingest_storage_array_test(payload).await {
                    Ok(answer) if answer.get("accepted") == Some(&Value::Bool(false)) => {
                        let reason = answer
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or("no reason given");
                        tracing::warn!(
                            storage_array_test_id = %test_id,
                            reason = %reason,
                            "The storage array connection test report was not accepted"
                        );
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::warn!(
                            storage_array_test_id = %test_id,
                            error = %err,
                            "failed to report storage array test"
                        );
                    }
                }
            });
            self.storage_array_tasks.lock().push(handle);
            started += 1;
        }

        Ok(started)
    }

    /// Returns the IDs of OpenStack clouds currently being collected by this probe.
    pub fn running_openstack_cloud_ids(&self) -> Vec<String> {
        self.running_openstack_ids.lock().iter().cloned().collect()
    }

    /// Awaits every currently spawned OpenStack cloud collection and connection test task.
    pub async fn wait_for_openstack_tasks(&self) {
        loop {
            let handles: Vec<JoinHandle<()>> = {
                let mut tasks = self.openstack_tasks.lock();
                std::mem::take(&mut *tasks)
            };
            if handles.is_empty() {
                break;
            }
            for handle in handles {
                let _ = handle.await;
            }
        }
    }

    /// Returns the IDs of OpenStack API checks currently running on this probe.
    pub fn running_openstack_api_check_ids(&self) -> Vec<String> {
        self.running_openstack_api_checks
            .lock()
            .iter()
            .cloned()
            .collect()
    }

    /// Returns the IDs of OpenStack lifecycle checks currently running on this probe.
    pub fn running_openstack_lifecycle_check_ids(&self) -> Vec<String> {
        self.running_openstack_lifecycle_checks
            .lock()
            .iter()
            .cloned()
            .collect()
    }

    /// Awaits every currently spawned OpenStack API and lifecycle check task.
    pub async fn wait_for_openstack_check_tasks(&self) {
        loop {
            let handles: Vec<JoinHandle<()>> = {
                let mut tasks = self.openstack_check_tasks.lock();
                std::mem::take(&mut *tasks)
            };
            if handles.is_empty() {
                break;
            }
            for handle in handles {
                let _ = handle.await;
            }
        }
    }

    /// Polls `POST /probe/openstack/work`, runs up to
    /// [`OPENSTACK_PROBE_COLLECTION_CONCURRENCY`] concurrent OpenStack cloud collections and
    /// urgent connection tests, splits large collection reports into bounded gzip-compressed
    /// uploads to `POST /probe/openstack/collection`, and reports tests to
    /// `POST /probe/openstack/test`.
    pub async fn poll_openstack_work_once(&self, now_ms: u64) -> Result<usize, ProbeClientError> {
        let deps = Arc::new(self.openstack_state.collector_deps(
            self.config.trusted_cas.clone(),
            self.config.probe_version.clone(),
        ));
        self.poll_openstack_work_once_with_deps(now_ms, deps).await
    }

    /// Same as [`Self::poll_openstack_work_once`], with injectable transport/DNS/clock dependencies for tests.
    pub async fn poll_openstack_work_once_with_deps(
        &self,
        now_ms: u64,
        deps: Arc<OpenStackCollectorDeps>,
    ) -> Result<usize, ProbeClientError> {
        if !self.is_agentless_allowed() {
            return Ok(0);
        }
        let Some(fetch_guard) = AtomicFlagGuard::try_acquire(&self.openstack_fetch_in_progress)
        else {
            tracing::debug!("Previous OpenStack work request is still in flight.");
            return Ok(0);
        };
        let running = self.running_openstack_cloud_ids();
        let has_local_work =
            !running.is_empty() || !self.running_openstack_test_ids.lock().is_empty();
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::OpenStackWork,
            has_local_work,
            None,
            now_ms,
        ) {
            return Ok(0);
        }
        if self.server_busy.is_backing_off(WORK_OPENSTACK) {
            return Ok(0);
        }
        self.pending_work
            .mark_polled(ProbePendingWorkFeature::OpenStackWork, now_ms);

        let body = match self.client.fetch_openstack_work(&running).await {
            Ok(b) => b,
            Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                self.server_busy.note(WORK_OPENSTACK, &err);
                return Ok(0);
            }
            Err(err) => return Err(err),
        };
        drop(fetch_guard);

        self.openstack_tasks.lock().retain(|h| !h.is_finished());

        let collections = extract_array(&body, "collections");
        let tests = extract_array(&body, "tests");
        let mut started = 0usize;

        for raw_job in collections {
            let parsed = OpenStackCollectionJob::from_json(&raw_job);
            let cloud_id = match &parsed {
                Ok(job) => job.open_stack_cloud_id.clone(),
                Err(_) => match extract_string_id(&raw_job, &["openStackCloudId", "id"]) {
                    Some(id) => id,
                    None => continue,
                },
            };
            {
                let mut guard = self.running_openstack_ids.lock();
                if guard.contains(&cloud_id) {
                    continue;
                }
                if guard.len() >= OPENSTACK_PROBE_COLLECTION_CONCURRENCY {
                    tracing::warn!(
                        openstack_cloud_id = %cloud_id,
                        limit = OPENSTACK_PROBE_COLLECTION_CONCURRENCY,
                        "OpenStack collection skipped: concurrency limit already reached"
                    );
                    continue;
                }
                guard.insert(cloud_id.clone());
            }

            let client = self.client.clone();
            let deps = Arc::clone(&deps);
            let running_set = Arc::clone(&self.running_openstack_ids);
            let handle = tokio::spawn(async move {
                let _running_guard = RunningSetGuard::new(running_set, cloud_id.clone());
                let (label, report) = match parsed {
                    Ok(job) => {
                        let lbl = if job.cloud_name.is_empty() {
                            cloud_id.clone()
                        } else {
                            job.cloud_name.clone()
                        };
                        let rep = collect_openstack(&job, &deps).await;
                        (lbl, rep)
                    }
                    Err(reason) => (
                        cloud_id.clone(),
                        invalid_openstack_collection_report(&raw_job, &cloud_id, reason),
                    ),
                };
                tracing::debug!(
                    cloud = %label,
                    status = %report.status,
                    error_code = ?report.error_code,
                    duration_in_ms = report.duration_in_ms,
                    "OpenStack collection finished"
                );
                let max_bytes = deps
                    .max_payload_bytes
                    .unwrap_or(OPENSTACK_COLLECTION_MAX_PAYLOAD_BYTES);
                for part in split_openstack_collection_report(report, max_bytes) {
                    match serde_json::to_value(&part) {
                        Ok(payload) => match client.ingest_openstack_collection(payload).await {
                            Ok(answer) if answer.get("accepted") == Some(&Value::Bool(false)) => {
                                let reason = answer
                                    .get("reason")
                                    .and_then(Value::as_str)
                                    .unwrap_or("no reason given");
                                tracing::warn!(
                                    openstack_cloud_id = %cloud_id,
                                    reason = %reason,
                                    "The collection report of OpenStack cloud was not accepted"
                                );
                            }
                            Ok(_) => {}
                            Err(err) => {
                                tracing::warn!(
                                    openstack_cloud_id = %cloud_id,
                                    error = %err,
                                    "failed to report OpenStack collection"
                                );
                            }
                        },
                        Err(err) => {
                            tracing::warn!(
                                openstack_cloud_id = %cloud_id,
                                error = %err,
                                "failed to serialize OpenStack collection report"
                            );
                        }
                    }
                }
            });
            self.openstack_tasks.lock().push(handle);
            started += 1;
        }

        // Connection tests are a person waiting in the dashboard: run concurrently alongside collections.
        for raw_job in tests {
            let parsed = OpenStackConnectionTestJob::from_json(&raw_job);
            let test_id = match &parsed {
                Ok(job) => job.open_stack_cloud_connection_test_id.clone(),
                Err(_) => match extract_string_id(
                    &raw_job,
                    &[
                        "openStackCloudConnectionTestId",
                        "openStackConnectionTestId",
                        "id",
                    ],
                ) {
                    Some(id) => id,
                    None => continue,
                },
            };
            if !self
                .running_openstack_test_ids
                .lock()
                .insert(test_id.clone())
            {
                continue;
            }

            let client = self.client.clone();
            let deps = Arc::clone(&deps);
            let running_tests = Arc::clone(&self.running_openstack_test_ids);
            let handle = tokio::spawn(async move {
                let _running_guard = RunningSetGuard::new(running_tests, test_id.clone());
                let report = match parsed {
                    Ok(job) => test_openstack(&job, &deps).await,
                    Err(reason) => invalid_openstack_test_report(&raw_job, &test_id, reason),
                };
                match serde_json::to_value(&report) {
                    Ok(payload) => match client.ingest_openstack_test(payload).await {
                        Ok(answer) if answer.get("accepted") == Some(&Value::Bool(false)) => {
                            let reason = answer
                                .get("reason")
                                .and_then(Value::as_str)
                                .unwrap_or("no reason given");
                            tracing::warn!(
                                openstack_test_id = %test_id,
                                reason = %reason,
                                "The OpenStack connection test report was not accepted"
                            );
                        }
                        Ok(_) => {}
                        Err(err) => {
                            tracing::warn!(
                                openstack_test_id = %test_id,
                                error = %err,
                                "failed to report OpenStack test"
                            );
                        }
                    },
                    Err(err) => {
                        tracing::warn!(
                            openstack_test_id = %test_id,
                            error = %err,
                            "failed to serialize OpenStack test report"
                        );
                    }
                }
            });
            self.openstack_tasks.lock().push(handle);
            started += 1;
        }

        Ok(started)
    }

    /// Polls `POST /probe/openstack/checks/work`, runs up to
    /// [`OPENSTACK_PROBE_API_CHECK_CONCURRENCY`] API checks and
    /// [`OPENSTACK_PROBE_LIFECYCLE_CHECK_CONCURRENCY`] lifecycle checks concurrently, and posts
    /// reports to `POST /probe/openstack/checks/report` (retrying lifecycle reports up to 5 times
    /// so a lifecycle verdict is not lost to a brief control-plane restart).
    pub async fn poll_openstack_checks_once(&self, now_ms: u64) -> Result<usize, ProbeClientError> {
        let deps = Arc::new(
            self.openstack_state
                .check_deps(self.config.trusted_cas.clone()),
        );
        self.poll_openstack_checks_once_with_deps(now_ms, deps)
            .await
    }

    /// Same as [`Self::poll_openstack_checks_once`], with injectable transport/DNS/clock/ping dependencies for tests.
    pub async fn poll_openstack_checks_once_with_deps(
        &self,
        now_ms: u64,
        deps: Arc<OpenStackCheckDeps>,
    ) -> Result<usize, ProbeClientError> {
        if !self.is_agentless_allowed() {
            return Ok(0);
        }
        let Some(fetch_guard) =
            AtomicFlagGuard::try_acquire(&self.openstack_checks_fetch_in_progress)
        else {
            tracing::debug!("Previous OpenStack checks request is still in flight.");
            return Ok(0);
        };
        let running_api = self.running_openstack_api_check_ids();
        let running_lc = self.running_openstack_lifecycle_check_ids();
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::OpenStackChecks,
            !running_api.is_empty() || !running_lc.is_empty(),
            None,
            now_ms,
        ) {
            return Ok(0);
        }
        if self.server_busy.is_backing_off(WORK_OPENSTACK_CHECKS) {
            return Ok(0);
        }
        self.pending_work
            .mark_polled(ProbePendingWorkFeature::OpenStackChecks, now_ms);

        let body = match self
            .client
            .fetch_openstack_checks_work(&running_api, &running_lc)
            .await
        {
            Ok(b) => b,
            Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                self.server_busy.note(WORK_OPENSTACK_CHECKS, &err);
                return Ok(0);
            }
            Err(err) => return Err(err),
        };
        drop(fetch_guard);

        self.openstack_check_tasks
            .lock()
            .retain(|h| !h.is_finished());

        let api_checks = extract_array(&body, "apiChecks");
        let lifecycle_checks = extract_array(&body, "lifecycleChecks");
        let mut started = 0usize;

        for raw_job in api_checks {
            let parsed = OpenStackApiCheckJob::from_json(&raw_job);
            let check_id = match &parsed {
                Ok(job) => job.open_stack_cloud_check_id.clone(),
                Err(_) => match extract_string_id(
                    &raw_job,
                    &["openStackCloudCheckId", "id", "openStackCloudId"],
                ) {
                    Some(id) => id,
                    None => continue,
                },
            };
            {
                let mut guard = self.running_openstack_api_checks.lock();
                if guard.contains(&check_id) {
                    continue;
                }
                if guard.len() >= OPENSTACK_PROBE_API_CHECK_CONCURRENCY {
                    tracing::warn!(
                        openstack_check_id = %check_id,
                        limit = OPENSTACK_PROBE_API_CHECK_CONCURRENCY,
                        "OpenStack API check skipped: concurrency limit already reached"
                    );
                    continue;
                }
                guard.insert(check_id.clone());
            }

            let client = self.client.clone();
            let deps = Arc::clone(&deps);
            let running_set = Arc::clone(&self.running_openstack_api_checks);
            let handle = tokio::spawn(async move {
                let _running_guard = RunningSetGuard::new(running_set, check_id.clone());
                let (settings_version, result) = match parsed {
                    Ok(job) => (
                        job.settings_version,
                        execute_openstack_api_check(&job, &deps).await,
                    ),
                    Err(reason) => (
                        raw_job
                            .get("settingsVersion")
                            .and_then(Value::as_i64)
                            .unwrap_or(0),
                        invalid_openstack_api_check_result(&raw_job, reason),
                    ),
                };
                let report = OpenStackCheckReport {
                    open_stack_cloud_check_id: check_id.clone(),
                    settings_version,
                    kind: "api".to_string(),
                    api: Some(result),
                    lifecycle: None,
                };
                post_openstack_check_report(&client, &report, 1, deps.report_retry_delay).await;
            });
            self.openstack_check_tasks.lock().push(handle);
            started += 1;
        }

        for raw_job in lifecycle_checks {
            let parsed = OpenStackLifecycleCheckJob::from_json(&raw_job);
            let check_id = match &parsed {
                Ok(job) => job.open_stack_cloud_check_id.clone(),
                Err(_) => match extract_string_id(
                    &raw_job,
                    &["openStackCloudCheckId", "id", "openStackCloudId"],
                ) {
                    Some(id) => id,
                    None => continue,
                },
            };
            {
                let mut guard = self.running_openstack_lifecycle_checks.lock();
                if guard.contains(&check_id) {
                    continue;
                }
                if guard.len() >= OPENSTACK_PROBE_LIFECYCLE_CHECK_CONCURRENCY {
                    tracing::warn!(
                        openstack_check_id = %check_id,
                        limit = OPENSTACK_PROBE_LIFECYCLE_CHECK_CONCURRENCY,
                        "OpenStack lifecycle check skipped: concurrency limit already reached"
                    );
                    continue;
                }
                guard.insert(check_id.clone());
            }

            let client = self.client.clone();
            let deps = Arc::clone(&deps);
            let running_set = Arc::clone(&self.running_openstack_lifecycle_checks);
            let handle = tokio::spawn(async move {
                let _running_guard = RunningSetGuard::new(running_set, check_id.clone());
                let (settings_version, runs) = match parsed {
                    Ok(job) => {
                        let runs = execute_openstack_lifecycle_check(&job, &deps).await;
                        let summary: Vec<String> = runs
                            .iter()
                            .map(|r| match r.failed_step.as_deref() {
                                Some(step) => format!("{} {} at {step}", r.region_name, r.status),
                                None => format!("{} {}", r.region_name, r.status),
                            })
                            .collect();
                        tracing::debug!(
                            cloud = %(if job.cloud_name.is_empty() { job.open_stack_cloud_id.as_str() } else { job.cloud_name.as_str() }),
                            summary = %summary.join(", "),
                            "OpenStack lifecycle check finished"
                        );
                        (job.settings_version, runs)
                    }
                    Err(reason) => (
                        raw_job
                            .get("settingsVersion")
                            .and_then(Value::as_i64)
                            .unwrap_or(0),
                        invalid_openstack_lifecycle_runs(&raw_job, reason),
                    ),
                };
                let report = OpenStackCheckReport {
                    open_stack_cloud_check_id: check_id.clone(),
                    settings_version,
                    kind: "lifecycle".to_string(),
                    api: None,
                    lifecycle: Some(runs),
                };
                post_openstack_check_report(
                    &client,
                    &report,
                    OPENSTACK_CHECK_REPORT_ATTEMPTS,
                    deps.report_retry_delay,
                )
                .await;
            });
            self.openstack_check_tasks.lock().push(handle);
            started += 1;
        }

        Ok(started)
    }
}

/// Validates a Data Security / Data Observability connection environment variable name
/// (uppercase shell variable, max 64 chars, never matching reserved probe settings).
pub fn is_valid_probe_connection_variable(name: &str) -> bool {
    data_security::is_valid_probe_connection_variable(name.trim())
}

/// Expands an IPv4 CIDR block, octet range, IP range, or single IP into a bounded host list
/// (max `max_hosts`), delegating to [`crate::discovery::expand_scan_targets_bounded`].
pub fn expand_scan_targets(raw: &str, max_hosts: usize) -> Vec<String> {
    expand_scan_targets_bounded(raw, max_hosts)
}

#[cfg(test)]
async fn collect_data_observability_store(
    store: &Value,
    env_lookup: &(dyn Fn(&str) -> Option<String> + Send + Sync),
) -> Value {
    let trusted_cas = crate::trusted_ca::TrustedCas::default();
    match data_observability::collect_store(store, env_lookup, &trusted_cas).await {
        Some(report) => serde_json::to_value(report).unwrap_or_else(|_| json!({})),
        None => json!({}),
    }
}

#[cfg(test)]
async fn scan_data_security_store(
    store: &Value,
    env_lookup: &(dyn Fn(&str) -> Option<String> + Send + Sync),
) -> Value {
    let trusted_cas = crate::trusted_ca::TrustedCas::default();
    match data_security::scan_store(store, env_lookup, &trusted_cas).await {
        Some(report) => serde_json::to_value(report).unwrap_or_else(|_| json!({})),
        None => json!({}),
    }
}

fn classify_invalid_openstack_job(
    raw_job: &Value,
    parse_reason: String,
) -> (OpenStackCollectionErrorCode, String) {
    if let Some(auth_url) = raw_job.get("authUrl").and_then(Value::as_str) {
        if let Err(url_err) = normalize_openstack_auth_url(auth_url) {
            return (OpenStackCollectionErrorCode::InvalidAddress, url_err);
        }
    }
    (
        OpenStackCollectionErrorCode::InvalidCredential,
        parse_reason,
    )
}

fn invalid_openstack_collection_report(
    raw_job: &Value,
    cloud_id: &str,
    parse_reason: String,
) -> OpenStackCollectionReport {
    let (code, message) = classify_invalid_openstack_job(raw_job, parse_reason);
    let settings_version = raw_job
        .get("settingsVersion")
        .or_else(|| raw_job.get("collectionSettingsVersion"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    OpenStackCollectionReport {
        open_stack_cloud_id: cloud_id.to_string(),
        settings_version,
        collected_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        status: "Failed".to_string(),
        error_code: Some(code),
        error_message: Some(message),
        presented_certificate: None,
        summary: None,
        resource_metrics: None,
        resource_logs: None,
        duration_in_ms: 0,
    }
}

fn invalid_openstack_test_report(
    raw_job: &Value,
    test_id: &str,
    parse_reason: String,
) -> OpenStackConnectionTestReport {
    let (code, message) = classify_invalid_openstack_job(raw_job, parse_reason);
    OpenStackConnectionTestReport {
        open_stack_cloud_connection_test_id: test_id.to_string(),
        status: "Failed".to_string(),
        error_code: Some(code),
        error_message: Some(message),
        presented_certificate: None,
        summary: None,
        duration_in_ms: 0,
    }
}

fn invalid_openstack_api_check_result(
    raw_job: &Value,
    parse_reason: String,
) -> OpenStackApiCheckResult {
    let (code, message) = classify_invalid_openstack_job(raw_job, parse_reason);
    OpenStackApiCheckResult {
        started_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        duration_in_ms: 0,
        region_names: Vec::new(),
        token: OpenStackApiTokenResult {
            status: "Failed".to_string(),
            duration_in_ms: 0,
            error_code: Some(code),
            message: Some(message),
        },
        services: Vec::new(),
        certificates: Vec::new(),
        warnings: Vec::new(),
    }
}

fn invalid_openstack_lifecycle_runs(
    raw_job: &Value,
    parse_reason: String,
) -> Vec<OpenStackLifecycleRun> {
    let (_code, message) = classify_invalid_openstack_job(raw_job, parse_reason);
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let regions: Vec<String> = raw_job
        .get("regions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    let targets = if regions.is_empty() {
        vec![String::new()]
    } else {
        regions
    };
    targets
        .into_iter()
        .map(|region_name| OpenStackLifecycleRun {
            run_id: "unknown".to_string(),
            region_name,
            started_at: now.clone(),
            finished_at: now.clone(),
            status: "Failed".to_string(),
            failed_step: Some("prepare".to_string()),
            fault: Some(OpenStackCheckFault {
                source: "probe".to_string(),
                code: None,
                message: message.clone(),
            }),
            message: None,
            steps: Vec::new(),
            phases: std::collections::BTreeMap::new(),
            janitor: None,
            leftover_count: 0,
            verified_project_id: None,
            verified_project_name: None,
            trace_id: None,
            request_count: 0,
            write_count: 0,
            warnings: Vec::new(),
        })
        .collect()
}

/// Posts an OpenStack API or lifecycle check report, retrying transient network/server errors
/// up to `attempts` times (`postOpenStackCheckReport` in `FetchOpenStackChecks.ts`).
async fn post_openstack_check_report(
    client: &ProbeApiClient,
    report: &OpenStackCheckReport,
    attempts: usize,
    retry_delay: Duration,
) -> bool {
    let payload = match serde_json::to_value(report) {
        Ok(v) => v,
        Err(err) => {
            tracing::warn!(
                openstack_check_id = %report.open_stack_cloud_check_id,
                error = %err,
                "failed to serialize OpenStack check report"
            );
            return false;
        }
    };
    let tries = attempts.max(1);
    for attempt in 1..=tries {
        match client.ingest_openstack_checks_report(payload.clone()).await {
            Ok(answer) if answer.get("accepted") == Some(&Value::Bool(false)) => {
                // Heard and explicitly refused: asking again would get the same answer.
                let reason = answer
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("no reason given");
                tracing::warn!(
                    openstack_check_id = %report.open_stack_cloud_check_id,
                    reason = %reason,
                    "The report of OpenStack check was not accepted"
                );
                return false;
            }
            Ok(_) => return true,
            Err(err) => {
                tracing::warn!(
                    openstack_check_id = %report.open_stack_cloud_check_id,
                    attempt,
                    max_attempts = tries,
                    error = %err,
                    "failed to report OpenStack check"
                );
            }
        }
        if attempt < tries && !retry_delay.is_zero() {
            tokio::time::sleep(retry_delay).await;
        }
    }
    false
}

fn extract_array(body: &Value, key: &str) -> Vec<Value> {
    if let Some(arr) = body.as_array() {
        return arr.clone();
    }
    body.get(key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn extract_string_id(obj: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        obj.get(*key).and_then(|v| {
            v.as_str()
                .or_else(|| v.get("value").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::ssh::{SshCommandExecutor, SshExecResult};
    use crate::host::types::HostCollectionCredentials;
    use crate::openstack::client::SystemOpenStackClock;
    use crate::openstack::keystone::{OpenStackBackoffMemory, OpenStackCollectorMemory};
    use crate::openstack::transport::{
        OpenStackHttpRequest, OpenStackHttpResponse, OpenStackTransport, OpenStackTransportError,
    };
    use crate::openstack::types::get_openstack_check_key;
    use crate::storage_array::{
        StorageArrayHttpRequest, StorageArrayHttpResponse, StorageArrayTransport,
        StorageArrayTransportError,
    };
    use crate::test_support::{decode_json_body, serve};
    use crate::vmware::tls::{
        VSphereHttpRequest, VSphereHttpResponse, VSphereTransport, VSphereTransportError,
    };
    use crate::xcp_ng::http::{
        XcpNgHttpRequest, XcpNgHttpResponse, XcpNgTransport, XcpNgTransportError,
    };
    use async_trait::async_trait;
    use axum::{
        body::Bytes,
        extract::State,
        http::{header::CONTENT_ENCODING, HeaderMap, HeaderValue, StatusCode},
        response::IntoResponse,
        routing::{get, post},
        Json, Router,
    };
    use ou_config::EnvSource;
    use parking_lot::Mutex;
    use sqlx::{AssertSqlSafe, Connection as _, Executor as _, PgConnection};
    use std::collections::BTreeMap;
    use std::net::{IpAddr, Ipv4Addr};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Notify;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn validates_connection_variable_names_and_expands_cidrs() {
        assert!(is_valid_probe_connection_variable("CUSTOMER_PROD_PG"));
        assert!(!is_valid_probe_connection_variable("PROBE_KEY"));
        assert!(!is_valid_probe_connection_variable("ONEUPTIME_SECRET"));
        assert!(!is_valid_probe_connection_variable("lower_case"));
        assert!(!is_valid_probe_connection_variable("1_BAD"));

        assert_eq!(
            expand_scan_targets("192.168.10.0/30, 10.0.0.5", 10),
            vec!["192.168.10.1", "192.168.10.2", "10.0.0.5"]
        );
    }

    #[tokio::test]
    async fn polls_all_agentless_endpoints_and_reports_results() -> TestResult {
        let target_app = Router::new()
            .route("/ok", get(|| async { Json(json!({ "ok": true })) }))
            .route(
                "/_security/_authenticate",
                get(|| async { (StatusCode::UNAUTHORIZED, Json(json!({ "status": 401 }))) }),
            )
            .route("/_cat/indices", get(|| async { Json(json!([])) }))
            .route(
                "/_data_stream",
                get(|| async { Json(json!({ "data_streams": [] })) }),
            )
            .route(
                "/_search",
                get(|| async { Json(json!({ "hits": { "total": { "value": 0 }, "hits": [] } })) }),
            );
        let target_base = format!("http://{}", serve(target_app).await?);
        let target_url = format!("{target_base}/ok");

        #[derive(Clone, Default)]
        struct MockCp {
            target_url: String,
            reported_routes: Arc<Mutex<Vec<String>>>,
            reported_payloads: Arc<Mutex<BTreeMap<String, Value>>>,
        }
        let cp_state = MockCp {
            target_url: target_url.clone(),
            reported_routes: Arc::default(),
            reported_payloads: Arc::default(),
        };

        let app = Router::new()
            .route(
                "/probe-ingest/probe/snmp-trap/receiver",
                post(|State(s): State<MockCp>| async move {
                    s.reported_routes.lock().push("snmp-trap".to_string());
                    Json(json!({ "ok": true }))
                }),
            )
            .route(
                "/probe-ingest/probe/packet-capture/capability",
                post(|State(s): State<MockCp>| async move {
                    s.reported_routes.lock().push("pcap-cap".to_string());
                    Json(json!({ "ok": true }))
                }),
            )
            .route(
                "/probe-ingest/probe/discovery-scan/list",
                post(|| async {
                    Json(json!([{ "id": "scan-1", "ipRange": "127.0.0.1" }]))
                }),
            )
            .route(
                "/probe-ingest/probe/discovery-scan/result",
                post(|State(s): State<MockCp>| async move {
                    s.reported_routes.lock().push("discovery-result".to_string());
                    Json(json!({ "ok": true }))
                }),
            )
            .route(
                "/probe-ingest/probe/host/work",
                post(|State(s): State<MockCp>| async move {
                    Json(json!({
                        "collections": [{ "hostId": "h-1", "protocol": "redfish", "redfishUrl": s.target_url }],
                        "tests": [{ "hostConnectionTestId": "ht-1", "protocol": "redfish", "redfishUrl": s.target_url }]
                    }))
                }),
            )
            .route(
                "/probe-ingest/probe/host/collection",
                post(
                    |State(s): State<MockCp>, headers: HeaderMap, body: Bytes| async move {
                        let parsed = decode_json_body(&headers, &body);
                        s.reported_routes.lock().push("host-collection".to_string());
                        s.reported_payloads
                            .lock()
                            .insert("host-collection".to_string(), parsed);
                        Json(json!({ "accepted": true }))
                    },
                ),
            )
            .route(
                "/probe-ingest/probe/host/test",
                post(|State(s): State<MockCp>, Json(body): Json<Value>| async move {
                    s.reported_routes.lock().push("host-test".to_string());
                    s.reported_payloads
                        .lock()
                        .insert("host-test".to_string(), body);
                    Json(json!({ "accepted": true }))
                }),
            )
            .route(
                "/probe-ingest/probe/data-security/work",
                post(|| async {
                    Json(json!({
                        "stores": [{ "dataStoreId": "ds-1", "connectionEnvironmentVariable": "TEST_SEARCH_STORE" }]
                    }))
                }),
            )
            .route(
                "/probe-ingest/probe/data-security/result",
                post(|State(s): State<MockCp>, Json(body): Json<Value>| async move {
                    s.reported_routes.lock().push("data-security".to_string());
                    s.reported_payloads
                        .lock()
                        .insert("data-security".to_string(), body);
                    Json(json!({ "ok": true }))
                }),
            )
            .route(
                "/probe-ingest/probe/data-observability/work",
                post(|| async {
                    Json(json!({
                        "stores": [{ "dataStoreId": "do-1", "connectionEnvironmentVariable": "MISSING_DB_URL" }]
                    }))
                }),
            )
            .route(
                "/probe-ingest/probe/data-observability/result",
                post(|State(s): State<MockCp>, Json(body): Json<Value>| async move {
                    s.reported_routes.lock().push("data-observability".to_string());
                    s.reported_payloads
                        .lock()
                        .insert("data-observability".to_string(), body);
                    Json(json!({ "ok": true }))
                }),
            )
            .route(
                "/probe-ingest/probe/vmware/work",
                post(|State(s): State<MockCp>| async move {
                    Json(json!({
                        "collections": [{ "vmwareVCenterId": "vc-1", "vcenterUrl": s.target_url }],
                        "tests": [{ "vmwareConnectionTestId": "vct-1", "vcenterUrl": s.target_url }]
                    }))
                }),
            )
            .route(
                "/probe-ingest/probe/vmware/collection",
                post(
                    |State(s): State<MockCp>, headers: HeaderMap, body: Bytes| async move {
                        let parsed = decode_json_body(&headers, &body);
                        s.reported_routes.lock().push("vmware-collection".to_string());
                        s.reported_payloads
                            .lock()
                            .insert("vmware-collection".to_string(), parsed);
                        Json(json!({ "accepted": true }))
                    },
                ),
            )
            .route(
                "/probe-ingest/probe/vmware/test",
                post(|State(s): State<MockCp>, Json(body): Json<Value>| async move {
                    s.reported_routes.lock().push("vmware-test".to_string());
                    s.reported_payloads
                        .lock()
                        .insert("vmware-test".to_string(), body);
                    Json(json!({ "accepted": true }))
                }),
            )
            .route(
                "/probe-ingest/probe/xcp-ng/work",
                post(|State(s): State<MockCp>| async move {
                    Json(json!({
                        "collections": [{ "xcpNgConnectionId": "xcp-1", "endpointUrl": s.target_url }],
                        "tests": []
                    }))
                }),
            )
            .route(
                "/probe-ingest/probe/xcp-ng/collection",
                post(
                    |State(s): State<MockCp>, headers: HeaderMap, body: Bytes| async move {
                        let parsed = decode_json_body(&headers, &body);
                        s.reported_routes.lock().push("xcp-collection".to_string());
                        s.reported_payloads
                            .lock()
                            .insert("xcp-collection".to_string(), parsed);
                        Json(json!({ "accepted": true }))
                    },
                ),
            )
            .route(
                "/probe-ingest/probe/storage-array/work",
                post(|State(s): State<MockCp>| async move {
                    Json(json!({
                        "collections": [{ "storageArrayConnectionId": "sa-1", "storageSystem": "dell.powermax", "managementUrl": s.target_url }],
                        "tests": []
                    }))
                }),
            )
            .route(
                "/probe-ingest/probe/storage-array/collection",
                post(
                    |State(s): State<MockCp>, headers: HeaderMap, body: Bytes| async move {
                        let parsed = decode_json_body(&headers, &body);
                        s.reported_routes.lock().push("storage-collection".to_string());
                        s.reported_payloads
                            .lock()
                            .insert("storage-collection".to_string(), parsed);
                        Json(json!({ "accepted": true }))
                    },
                ),
            )
            .route(
                "/probe-ingest/probe/openstack/work",
                post(|State(s): State<MockCp>| async move {
                    Json(json!({
                        "collections": [{ "openStackCloudId": "os-1", "authUrl": s.target_url }],
                        "tests": []
                    }))
                }),
            )
            .route(
                "/probe-ingest/probe/openstack/collection",
                post(
                    |State(s): State<MockCp>, headers: HeaderMap, body: Bytes| async move {
                        let parsed = decode_json_body(&headers, &body);
                        s.reported_routes
                            .lock()
                            .push("openstack-collection".to_string());
                        s.reported_payloads
                            .lock()
                            .insert("openstack-collection".to_string(), parsed);
                        Json(json!({ "accepted": true }))
                    },
                ),
            )
            .route(
                "/probe-ingest/probe/openstack/checks/work",
                post(|State(s): State<MockCp>| async move {
                    Json(json!({
                        "apiChecks": [{ "openStackCloudId": "os-1", "authUrl": s.target_url }],
                        "lifecycleChecks": []
                    }))
                }),
            )
            .route(
                "/probe-ingest/probe/openstack/checks/report",
                post(|State(s): State<MockCp>, Json(body): Json<Value>| async move {
                    s.reported_routes.lock().push("openstack-checks".to_string());
                    s.reported_payloads
                        .lock()
                        .insert("openstack-checks".to_string(), body);
                    Json(json!({ "accepted": true }))
                }),
            )
            .with_state(cp_state.clone());

        let cp_base = format!("http://{}", serve(app).await?);
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", cp_base.as_str()),
            ("PROBE_ID", "probe-agentless"),
            ("PROBE_KEY", "a-strong-random-key-agentless"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let client = ProbeApiClient::new(&cfg)?;
        let exec = MonitorExecutor::from_config(&cfg);
        let coord = AgentlessCoordinator::new(
            cfg,
            client,
            exec,
            ProbePendingWorkGate::new(),
            ServerBusyTracker::new(),
        );

        let _ = coord.sync_snmp_trap_receiver_once().await?;
        let _ = coord.report_packet_capture_capability_once().await?;
        assert_eq!(coord.poll_discovery_scans_once(1_000).await?, 1);
        assert_eq!(coord.poll_host_work_once(1_000).await?, 2);
        coord.wait_for_host_tasks().await;
        let search_url = target_base.clone();
        assert_eq!(
            coord
                .poll_data_security_once(1_000, &move |k| {
                    (k == "TEST_SEARCH_STORE").then(|| search_url.clone())
                })
                .await?,
            1
        );
        assert_eq!(
            coord.poll_data_observability_once(1_000, &|_| None).await?,
            1
        );
        assert_eq!(coord.poll_vmware_work_once(1_000).await?, 2);
        coord.wait_for_vmware_tasks().await;
        assert_eq!(coord.poll_xcp_ng_work_once(1_000).await?, 1);
        coord.wait_for_xcp_ng_tasks().await;
        assert_eq!(coord.poll_storage_array_work_once(1_000).await?, 1);
        coord.wait_for_storage_array_tasks().await;
        assert_eq!(coord.poll_openstack_work_once(1_000).await?, 1);
        coord.wait_for_openstack_tasks().await;
        assert_eq!(coord.poll_openstack_checks_once(1_000).await?, 1);
        coord.wait_for_openstack_check_tasks().await;

        let routes = cp_state.reported_routes.lock().clone();
        for expected in [
            "snmp-trap",
            "pcap-cap",
            "discovery-result",
            "host-collection",
            "host-test",
            "data-security",
            "data-observability",
            "vmware-collection",
            "vmware-test",
            "xcp-collection",
            "storage-collection",
            "openstack-collection",
            "openstack-checks",
        ] {
            assert!(
                routes.iter().any(|r| r == expected),
                "missing expected route {expected} in {routes:?}"
            );
        }

        let payloads = cp_state.reported_payloads.lock().clone();
        // OpenStack (#14261) runs the real collector and outside API check (refusing http://).
        let os_col = payloads
            .get("openstack-collection")
            .ok_or("missing payload for openstack-collection")?;
        assert_eq!(os_col["openStackCloudId"], json!("os-1"));
        assert_eq!(os_col["status"], json!("Failed"));
        assert_eq!(os_col["errorCode"], json!("InvalidAddress"));
        let os_chk = payloads
            .get("openstack-checks")
            .ok_or("missing payload for openstack-checks")?;
        assert_eq!(os_chk["openStackCloudCheckId"], json!("os-1"));
        assert_eq!(os_chk["kind"], json!("api"));
        assert_eq!(os_chk["api"]["token"]["status"], json!("Failed"));
        assert_eq!(os_chk["api"]["token"]["errorCode"], json!("InvalidAddress"));
        // Host (#14259) runs the real agentless collector (failing missing Redfish credentials).
        let host_col = payloads
            .get("host-collection")
            .ok_or("missing payload for host-collection")?;
        assert_eq!(host_col["hostId"], json!("h-1"));
        assert_eq!(host_col["succeeded"], json!(false));
        assert_eq!(host_col["errorCode"], json!("AuthenticationFailed"));
        let host_test = payloads
            .get("host-test")
            .ok_or("missing payload for host-test")?;
        assert_eq!(host_test["hostConnectionTestId"], json!("ht-1"));
        assert_eq!(host_test["succeeded"], json!(false));
        assert_eq!(host_test["errorCode"], json!("AuthenticationFailed"));
        // VMware (#14257) runs the real vCenter collector & connection tester (refusing http://).
        let vmware_col = payloads
            .get("vmware-collection")
            .ok_or("missing payload for vmware-collection")?;
        assert_eq!(vmware_col["vmwareVCenterId"], json!("vc-1"));
        assert_eq!(vmware_col["status"], json!("Failed"));
        assert_eq!(vmware_col["errorCode"], json!("InvalidAddress"));
        let vmware_test = payloads
            .get("vmware-test")
            .ok_or("missing payload for vmware-test")?;
        assert_eq!(vmware_test["vmwareVCenterConnectionTestId"], json!("vct-1"));
        assert_eq!(vmware_test["status"], json!("Failed"));
        assert_eq!(vmware_test["errorCode"], json!("InvalidAddress"));
        // Data Security (#14262) now runs a real scan and posts Node's DataSecurityProbeResultReport.
        let ds_body = payloads
            .get("data-security")
            .ok_or("missing payload for data-security")?;
        assert_eq!(ds_body["dataStoreId"], json!("ds-1"));
        assert!(
            ds_body["startedAt"].is_string(),
            "missing startedAt: {ds_body}"
        );
        assert!(
            ds_body["result"].is_object(),
            "expected real ContentScanResult for data-security, got: {ds_body}"
        );
        assert!(
            ds_body.get("error").is_none(),
            "unexpected error for data-security: {ds_body}"
        );
        // Storage Array (#14260) runs the real platform pollers and refuses http:// addresses.
        let sa_body = payloads
            .get("storage-collection")
            .ok_or("missing payload for storage-collection")?;
        assert_eq!(sa_body["storageArrayConnectionId"], json!("sa-1"));
        assert_eq!(sa_body["status"], json!("Failed"));
        assert_eq!(sa_body["errorCode"], json!("InvalidAddress"));
        // XCP-ng (#14258) now runs the real collector and refuses non-HTTPS addresses honestly.
        let xcp_body = payloads
            .get("xcp-collection")
            .ok_or("missing payload for xcp-collection")?;
        assert_eq!(xcp_body["xcpNgConnectionId"], json!("xcp-1"));
        assert_eq!(xcp_body["status"], json!("Failed"));
        assert_eq!(xcp_body["errorCode"], json!("InvalidAddress"));
        Ok(())
    }

    #[tokio::test]
    async fn all_agentless_fetches_back_off_on_http_429() -> TestResult {
        #[derive(Clone, Default)]
        struct BusyCounters {
            packet_captures: Arc<AtomicUsize>,
            discovery_scans: Arc<AtomicUsize>,
            host: Arc<AtomicUsize>,
            data_observability: Arc<AtomicUsize>,
            data_security: Arc<AtomicUsize>,
            vmware: Arc<AtomicUsize>,
            xcp_ng: Arc<AtomicUsize>,
            storage_array: Arc<AtomicUsize>,
            openstack: Arc<AtomicUsize>,
            openstack_checks: Arc<AtomicUsize>,
        }

        fn busy_response(counter: &AtomicUsize) -> axum::response::Response {
            counter.fetch_add(1, Ordering::SeqCst);
            let mut resp = (StatusCode::TOO_MANY_REQUESTS, "server busy").into_response();
            resp.headers_mut().insert(
                axum::http::header::RETRY_AFTER,
                HeaderValue::from_static("30"),
            );
            resp
        }

        let counters = BusyCounters::default();
        let app = Router::new()
            .route(
                "/probe-ingest/probe/packet-capture/list",
                post(|State(c): State<BusyCounters>| async move {
                    busy_response(&c.packet_captures)
                }),
            )
            .route(
                "/probe-ingest/probe/discovery-scan/list",
                post(|State(c): State<BusyCounters>| async move {
                    busy_response(&c.discovery_scans)
                }),
            )
            .route(
                "/probe-ingest/probe/host/work",
                post(|State(c): State<BusyCounters>| async move { busy_response(&c.host) }),
            )
            .route(
                "/probe-ingest/probe/data-observability/work",
                post(|State(c): State<BusyCounters>| async move {
                    busy_response(&c.data_observability)
                }),
            )
            .route(
                "/probe-ingest/probe/data-security/work",
                post(|State(c): State<BusyCounters>| async move {
                    busy_response(&c.data_security)
                }),
            )
            .route(
                "/probe-ingest/probe/vmware/work",
                post(|State(c): State<BusyCounters>| async move { busy_response(&c.vmware) }),
            )
            .route(
                "/probe-ingest/probe/xcp-ng/work",
                post(|State(c): State<BusyCounters>| async move { busy_response(&c.xcp_ng) }),
            )
            .route(
                "/probe-ingest/probe/storage-array/work",
                post(|State(c): State<BusyCounters>| async move {
                    busy_response(&c.storage_array)
                }),
            )
            .route(
                "/probe-ingest/probe/openstack/work",
                post(|State(c): State<BusyCounters>| async move { busy_response(&c.openstack) }),
            )
            .route(
                "/probe-ingest/probe/openstack/checks/work",
                post(|State(c): State<BusyCounters>| async move {
                    busy_response(&c.openstack_checks)
                }),
            )
            .with_state(counters.clone());

        let cp_base = format!("http://{}", serve(app).await?);
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", cp_base.as_str()),
            ("PROBE_ID", "probe-agentless-429"),
            ("PROBE_KEY", "a-strong-random-key-agentless-429"),
            ("PROBE_PACKET_CAPTURE_ENABLED", "true"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let client = ProbeApiClient::new(&cfg)?;
        let exec = MonitorExecutor::from_config(&cfg);
        let busy = ServerBusyTracker::new();
        let coord =
            AgentlessCoordinator::new(cfg, client, exec, ProbePendingWorkGate::new(), busy.clone());

        // Packet captures note the busy answer but do not wait it out: their list request is
        // also what keeps the running captures alive on the server (`FetchPacketCaptures.ts`).
        assert_eq!(coord.poll_packet_captures_once(1_000).await?, 0);
        assert_eq!(coord.poll_packet_captures_once(2_000).await?, 0);
        assert_eq!(counters.packet_captures.load(Ordering::SeqCst), 2);
        assert!(busy.is_backing_off(crate::server_busy::WORK_PACKET_CAPTURES));

        // Every other fetch hits HTTP 429 and enters backoff; the immediate second call skips HTTP.
        assert_eq!(coord.poll_discovery_scans_once(1_000).await?, 0);
        assert_eq!(coord.poll_discovery_scans_once(2_000).await?, 0);
        assert_eq!(counters.discovery_scans.load(Ordering::SeqCst), 1);
        assert!(busy.is_backing_off(WORK_DISCOVERY_SCANS));

        assert_eq!(coord.poll_host_work_once(1_000).await?, 0);
        assert_eq!(coord.poll_host_work_once(2_000).await?, 0);
        assert_eq!(counters.host.load(Ordering::SeqCst), 1);
        assert!(busy.is_backing_off(WORK_HOST));

        assert_eq!(
            coord.poll_data_observability_once(1_000, &|_| None).await?,
            0
        );
        assert_eq!(
            coord.poll_data_observability_once(2_000, &|_| None).await?,
            0
        );
        assert_eq!(counters.data_observability.load(Ordering::SeqCst), 1);
        assert!(busy.is_backing_off(WORK_DATA_OBSERVABILITY));

        assert_eq!(coord.poll_data_security_once(1_000, &|_| None).await?, 0);
        assert_eq!(coord.poll_data_security_once(2_000, &|_| None).await?, 0);
        assert_eq!(counters.data_security.load(Ordering::SeqCst), 1);
        assert!(busy.is_backing_off(WORK_DATA_SECURITY));

        assert_eq!(coord.poll_vmware_work_once(1_000).await?, 0);
        assert_eq!(coord.poll_vmware_work_once(2_000).await?, 0);
        assert_eq!(counters.vmware.load(Ordering::SeqCst), 1);
        assert!(busy.is_backing_off(WORK_VMWARE));

        assert_eq!(coord.poll_xcp_ng_work_once(1_000).await?, 0);
        assert_eq!(coord.poll_xcp_ng_work_once(2_000).await?, 0);
        assert_eq!(counters.xcp_ng.load(Ordering::SeqCst), 1);
        assert!(busy.is_backing_off(WORK_XCP_NG));

        assert_eq!(coord.poll_storage_array_work_once(1_000).await?, 0);
        assert_eq!(coord.poll_storage_array_work_once(2_000).await?, 0);
        assert_eq!(counters.storage_array.load(Ordering::SeqCst), 1);
        assert!(busy.is_backing_off(WORK_STORAGE_ARRAY));

        assert_eq!(coord.poll_openstack_work_once(1_000).await?, 0);
        assert_eq!(coord.poll_openstack_work_once(2_000).await?, 0);
        assert_eq!(counters.openstack.load(Ordering::SeqCst), 1);
        assert!(busy.is_backing_off(WORK_OPENSTACK));

        assert_eq!(coord.poll_openstack_checks_once(1_000).await?, 0);
        assert_eq!(coord.poll_openstack_checks_once(2_000).await?, 0);
        assert_eq!(counters.openstack_checks.load(Ordering::SeqCst), 1);
        assert!(busy.is_backing_off(WORK_OPENSTACK_CHECKS));

        Ok(())
    }

    #[tokio::test]
    async fn sync_snmp_trap_receiver_sends_is_enabled_inside_snmp_trap_receiver_report(
    ) -> TestResult {
        let captured = Arc::new(Mutex::new(None::<Value>));
        let cap_c = Arc::clone(&captured);
        let app = Router::new().route(
            "/probe-ingest/probe/snmp-trap/receiver",
            post(move |Json(body): Json<Value>| {
                let cap_c = Arc::clone(&cap_c);
                async move {
                    *cap_c.lock() = Some(body);
                    Json(json!({ "users": [], "isReportKept": true }))
                }
            }),
        );
        let addr = serve(app).await?;
        let base_url = format!("http://{addr}");
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", base_url.as_str()),
            ("PROBE_ID", "probe-trap-sync"),
            ("PROBE_KEY", "probe-trap-sync-key-1234567890"),
            ("PROBE_SNMP_TRAP_RECEIVER_ENABLED", "true"),
            ("PROBE_SNMP_TRAP_RECEIVER_PORT", "1162"),
            ("PROBE_SNMP_ENGINE_ID", "80001F8801020304"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let client = ProbeApiClient::new(&cfg)?;
        let exec = MonitorExecutor::from_config(&cfg);
        let coord = AgentlessCoordinator::new(
            cfg,
            client,
            exec,
            ProbePendingWorkGate::new(),
            ServerBusyTracker::new(),
        );

        let _ = coord
            .sync_snmp_trap_receiver_with_report(Some(3), Some("replica-1"))
            .await?;

        let sent = captured
            .lock()
            .clone()
            .ok_or("expected /probe/snmp-trap/receiver POST")?;
        assert_eq!(sent["snmpTrapReceiver"]["isEnabled"], json!(true));
        assert_eq!(sent["snmpTrapReceiver"]["port"], json!(1162));
        assert_eq!(
            sent["snmpTrapReceiver"]["engineId"],
            json!("80001F8801020304")
        );
        assert_eq!(sent["snmpTrapReceiver"]["userCount"], json!(3));
        assert_eq!(sent["probeInstanceId"], json!("replica-1"));
        Ok(())
    }

    #[tokio::test]
    async fn data_observability_and_security_read_probe_connection_variable_first() -> TestResult {
        let app = Router::new()
            .route("/", get(|| async { "ok" }))
            .route(
                "/_security/_authenticate",
                get(|| async { (StatusCode::UNAUTHORIZED, Json(json!({ "status": 401 }))) }),
            )
            .route("/_cat/indices", get(|| async { Json(json!([])) }))
            .route(
                "/_data_stream",
                get(|| async { Json(json!({ "data_streams": [] })) }),
            )
            .route(
                "/_search",
                get(|| async { Json(json!({ "hits": { "total": { "value": 0 }, "hits": [] } })) }),
            );
        let addr = serve(app).await?;
        let endpoint = format!("http://{addr}");

        // Data security scan: prefers `probeConnectionVariable` over `connectionEnvironmentVariable`,
        // and runs a real search-cluster scan against the endpoint.
        let sec_store = json!({
            "dataStoreId": "store-sec-1",
            "kind": "Elasticsearch",
            "engine": "search",
            "probeConnectionVariable": "SEARCH_STORE_CONN",
            "connectionEnvironmentVariable": "LEGACY_FALLBACK_CONN",
        });
        let endpoint_c = endpoint.clone();
        let sec_res = scan_data_security_store(&sec_store, &move |name| {
            (name == "SEARCH_STORE_CONN").then(|| endpoint_c.clone())
        })
        .await;
        assert_eq!(sec_res["dataStoreId"], json!("store-sec-1"));
        assert!(
            sec_res["result"].is_object(),
            "expected real search scan result, got: {sec_res}"
        );
        assert!(
            sec_res.get("error").is_none(),
            "unexpected error on real search scan: {sec_res}"
        );

        // Missing env var still references `probeConnectionVariable` by exact name.
        let sec_missing = scan_data_security_store(&sec_store, &|_| None).await;
        assert_eq!(
            sec_missing["error"],
            json!("The probe has no environment variable SEARCH_STORE_CONN.")
        );

        // Data security scan: falls back to `connectionEnvironmentVariable` when `probeConnectionVariable` is absent.
        let legacy_sec_store = json!({
            "dataStoreId": "store-sec-2",
            "kind": "Elasticsearch",
            "engine": "search",
            "connectionEnvironmentVariable": "LEGACY_FALLBACK_CONN",
        });
        let endpoint_c2 = endpoint.clone();
        let legacy_res = scan_data_security_store(&legacy_sec_store, &move |name| {
            (name == "LEGACY_FALLBACK_CONN").then(|| endpoint_c2.clone())
        })
        .await;
        assert_eq!(legacy_res["dataStoreId"], json!("store-sec-2"));
        assert!(
            legacy_res["result"].is_object(),
            "expected real search scan result on fallback var, got: {legacy_res}"
        );

        // Data observability collect: reads `probeConnectionVariable` first (reports missing env var by that exact name).
        let obs_store = json!({
            "dataStoreId": "store-obs-1",
            "engine": "postgresql",
            "probeConnectionVariable": "PG_STORE_CONN",
            "connectionEnvironmentVariable": "LEGACY_PG_CONN",
        });
        let obs_res = collect_data_observability_store(&obs_store, &|_| None).await;
        assert_eq!(obs_res["dataStoreId"], json!("store-obs-1"));
        assert!(obs_res.get("snapshot").is_none());
        assert_eq!(
            obs_res["error"],
            json!("The probe has no environment variable PG_STORE_CONN.")
        );

        // Fallback to `connectionEnvironmentVariable` when `probeConnectionVariable` is blank.
        let obs_fallback = json!({
            "dataStoreId": "store-obs-2",
            "engine": "postgresql",
            "probeConnectionVariable": "   ",
            "connectionEnvironmentVariable": "LEGACY_PG_CONN",
        });
        let obs_fallback_res = collect_data_observability_store(&obs_fallback, &|_| None).await;
        assert_eq!(
            obs_fallback_res["error"],
            json!("The probe has no environment variable LEGACY_PG_CONN.")
        );

        Ok(())
    }

    #[tokio::test]
    async fn data_security_poll_runs_end_to_end_and_skips_overlapping_ticks() -> TestResult {
        let require_services = std::env::var("OU_TEST_REQUIRE_SERVICES")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let Ok(pg_url) = std::env::var("OU_TEST_PG_URL") else {
            if require_services {
                return Err("OU_TEST_PG_URL must be set when OU_TEST_REQUIRE_SERVICES=1".into());
            }
            return Ok(());
        };

        let schema_name = format!("ou_ds_e2e_{}", Uuid::new_v4().simple());
        let secret_email = "secret-e2e-person@example.org";
        let mut setup = PgConnection::connect(&pg_url).await?;
        sqlx::raw_sql(AssertSqlSafe(format!(
            "CREATE SCHEMA \"{schema_name}\"; \
             CREATE TABLE \"{schema_name}\".\"accounts\" ( \
                 id SERIAL PRIMARY KEY, \
                 email TEXT NOT NULL \
             ); \
             INSERT INTO \"{schema_name}\".\"accounts\" (email) VALUES \
                 ('{secret_email}'), \
                 ('second-e2e-person@example.org'), \
                 ('third-e2e-person@example.org');"
        )))
        .execute(&mut setup)
        .await?;

        #[derive(Clone)]
        struct E2eState {
            work_calls: Arc<AtomicUsize>,
            work_entered: Arc<Notify>,
            release_work: Arc<Notify>,
            reports: Arc<Mutex<Vec<Value>>>,
            schema_name: String,
        }

        let state = E2eState {
            work_calls: Arc::new(AtomicUsize::new(0)),
            work_entered: Arc::new(Notify::new()),
            release_work: Arc::new(Notify::new()),
            reports: Arc::new(Mutex::new(Vec::new())),
            schema_name: schema_name.clone(),
        };

        let app = Router::new()
            .route(
                "/probe-ingest/probe/data-security/work",
                post(|State(s): State<E2eState>| async move {
                    let call = s.work_calls.fetch_add(1, Ordering::SeqCst);
                    if call == 0 {
                        s.work_entered.notify_one();
                        s.release_work.notified().await;
                    }
                    Json(json!({
                        "stores": [{
                            "dataStoreId": "11111111-1111-1111-1111-111111111111",
                            "kind": "Postgres",
                            "engine": "postgresql",
                            "probeConnectionVariable": "E2E_PROD_PG",
                            "exclusions": ["public.*", "pg_*"],
                            "limits": {
                                "maxRowsPerTable": 50,
                                "maxTables": 50,
                                "maxBytesTotal": 1000000,
                                "timeLimitInSeconds": 30
                            },
                            "findNamesAndAddresses": false,
                            "schemaHint": s.schema_name,
                        }]
                    }))
                }),
            )
            .route(
                "/probe-ingest/probe/data-security/result",
                post(
                    |State(s): State<E2eState>, Json(body): Json<Value>| async move {
                        s.reports.lock().push(body);
                        Json(json!({ "accepted": true }))
                    },
                ),
            )
            .with_state(state.clone());

        let cp_base = format!("http://{}", serve(app).await?);
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", cp_base.as_str()),
            ("PROBE_ID", "probe-ds-e2e"),
            ("PROBE_KEY", "a-strong-random-key-ds-e2e"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let client = ProbeApiClient::new(&cfg)?;
        let exec = MonitorExecutor::from_config(&cfg);
        let coord = AgentlessCoordinator::new(
            cfg,
            client,
            exec,
            ProbePendingWorkGate::new(),
            ServerBusyTracker::new(),
        );

        let coord_first = coord.clone();
        let pg_url_first = pg_url.clone();
        let first_task = tokio::spawn(async move {
            coord_first
                .poll_data_security_once(1_000, &move |k| {
                    (k == "E2E_PROD_PG").then(|| pg_url_first.clone())
                })
                .await
        });

        // Wait until first tick is actively waiting inside `/probe/data-security/work`.
        state.work_entered.notified().await;

        // Overlapping tick must skip immediately without sending another work request.
        let overlap_result = coord.poll_data_security_once(2_000, &|_| None).await?;
        assert_eq!(overlap_result, 0);
        assert_eq!(state.work_calls.load(Ordering::SeqCst), 1);

        // Release first tick and wait for the real PostgreSQL scan to finish.
        state.release_work.notify_one();
        let scanned = first_task.await??;
        assert_eq!(scanned, 1);

        // Cleanup test schema before asserting so schema never leaks on failure.
        sqlx::raw_sql(AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS \"{schema_name}\" CASCADE;"
        )))
        .execute(&mut setup)
        .await?;

        let reports = state.reports.lock().clone();
        assert_eq!(reports.len(), 1);
        let report = &reports[0];
        assert_eq!(
            report["dataStoreId"],
            json!("11111111-1111-1111-1111-111111111111")
        );
        assert!(report["startedAt"].is_string());
        assert!(report.get("error").is_none(), "unexpected error: {report}");

        let serialized = serde_json::to_string(report)?;
        assert!(
            !serialized.contains(&pg_url),
            "report must never contain the connection string"
        );
        assert!(
            !serialized.contains(secret_email),
            "report must never contain raw database cell values"
        );

        let locations = report["result"]["locations"]
            .as_array()
            .ok_or("missing result.locations")?;
        let email_loc = format!("{schema_name}.accounts.email");
        assert!(
            locations.iter().any(|loc| {
                loc["location"].as_str() == Some(email_loc.as_str())
                    && loc["classifications"].as_array().is_some_and(|cls| {
                        cls.iter()
                            .any(|c| c["dataTypeId"] == json!("email-address"))
                    })
            }),
            "expected email finding at {email_loc}, got: {locations:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn data_observability_poll_runs_end_to_end_and_skips_overlapping_ticks() -> TestResult {
        let Some(pg_url) = std::env::var("OU_TEST_PG_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
        else {
            if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") {
                return Err("OU_TEST_PG_URL is required when OU_TEST_REQUIRE_SERVICES=1".into());
            }
            return Ok(());
        };

        let schema = format!("ou_probe_ag_do_{}", Uuid::new_v4().simple());
        let mut admin = PgConnection::connect(&pg_url).await?;
        admin
            .execute(sqlx::raw_sql(AssertSqlSafe(format!(
                "CREATE SCHEMA \"{schema}\";
                 CREATE TABLE \"{schema}\".\"items\" (id integer NOT NULL, sku text);
                 INSERT INTO \"{schema}\".\"items\" VALUES (1, 'A-1'), (2, 'B-2');
                 ANALYZE \"{schema}\".\"items\";"
            ))))
            .await?;

        let store_id = Uuid::new_v4().to_string();
        #[derive(Clone)]
        struct CpState {
            store_id: String,
            work_calls: Arc<AtomicUsize>,
            results: Arc<Mutex<Vec<Value>>>,
            hold_work: Arc<Notify>,
            work_entered: Arc<Notify>,
        }
        let state = CpState {
            store_id: store_id.clone(),
            work_calls: Arc::new(AtomicUsize::new(0)),
            results: Arc::default(),
            hold_work: Arc::new(Notify::new()),
            work_entered: Arc::new(Notify::new()),
        };

        let app = Router::new()
            .route(
                "/probe-ingest/probe/data-observability/work",
                post(|State(s): State<CpState>| async move {
                    let call = s.work_calls.fetch_add(1, Ordering::SeqCst);
                    if call == 0 {
                        s.work_entered.notify_one();
                        s.hold_work.notified().await;
                    }
                    Json(json!({
                        "stores": [{
                            "dataStoreId": s.store_id,
                            "engine": "postgresql",
                            "probeConnectionVariable": "AGENTLESS_PG_URL",
                            "maxTables": 5000,
                            "maxColumns": 200000,
                            "exclusions": []
                        }]
                    }))
                }),
            )
            .route(
                "/probe-ingest/probe/data-observability/result",
                post(
                    |State(s): State<CpState>, Json(body): Json<Value>| async move {
                        s.results.lock().push(body);
                        Json(json!({ "accepted": true }))
                    },
                ),
            )
            .with_state(state.clone());

        let cp_base = format!("http://{}", serve(app).await?);
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", cp_base.as_str()),
            ("PROBE_ID", "probe-do-e2e"),
            ("PROBE_KEY", "probe-do-e2e-strong-key-123456"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let client = ProbeApiClient::new(&cfg)?;
        let exec = MonitorExecutor::from_config(&cfg);
        let coord = AgentlessCoordinator::new(
            cfg,
            client,
            exec,
            ProbePendingWorkGate::new(),
            ServerBusyTracker::new(),
        );

        let coord_first = coord.clone();
        let pg_first = pg_url.clone();
        let first_task = tokio::spawn(async move {
            coord_first
                .poll_data_observability_once(1_000, &move |k| {
                    (k == "AGENTLESS_PG_URL").then(|| pg_first.clone())
                })
                .await
        });

        // Wait until first tick is mid-flight, then trigger an overlapping second tick: it must skip!
        state.work_entered.notified().await;
        let overlap_count = coord.poll_data_observability_once(2_000, &|_| None).await?;
        assert_eq!(overlap_count, 0);
        assert_eq!(state.work_calls.load(Ordering::SeqCst), 1);

        // Release first tick and verify full catalog snapshot reported without credentials.
        state.hold_work.notify_one();
        let first_count = first_task.await??;

        let _ = admin
            .execute(sqlx::raw_sql(AssertSqlSafe(format!(
                "DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"
            ))))
            .await;
        let _ = admin.close().await;

        assert_eq!(first_count, 1);
        let results = state.results.lock().clone();
        assert_eq!(results.len(), 1);
        let report = &results[0];
        assert_eq!(report["dataStoreId"], json!(store_id));
        assert!(report.get("error").is_none(), "unexpected error: {report}");
        assert_eq!(report["snapshot"]["engine"], json!("postgresql"));
        let tables = report["snapshot"]["tables"]
            .as_array()
            .ok_or("expected snapshot.tables")?;
        assert!(
            tables
                .iter()
                .any(|t| t["schema"] == json!(schema) && t["name"] == json!("items")),
            "expected items table in {tables:?}"
        );
        let serialized = serde_json::to_string(report)?;
        assert!(!serialized.contains(&pg_url));
        Ok(())
    }

    #[tokio::test]
    async fn vmware_poll_enforces_concurrency_cap_sends_gzip_and_reports_running_ids() -> TestResult
    {
        #[derive(Debug)]
        struct GatedSoapTransport {
            entered: Arc<AtomicUsize>,
            four_entered: Arc<Notify>,
            release: Arc<Notify>,
        }

        #[async_trait]
        impl VSphereTransport for GatedSoapTransport {
            async fn send(
                &self,
                request: VSphereHttpRequest,
            ) -> Result<VSphereHttpResponse, VSphereTransportError> {
                if request.path == "/sdk/vimServiceVersions.xml" {
                    let n = self.entered.fetch_add(1, Ordering::SeqCst) + 1;
                    if n == VMWARE_PROBE_COLLECTION_CONCURRENCY {
                        self.four_entered.notify_waiters();
                    }
                    // Gate collections until the second tick has observed all 4 running IDs.
                    if request
                        .headers
                        .get("user-agent")
                        .is_some_and(|ua| ua.contains("VMware collection"))
                    {
                        self.release.notified().await;
                    }
                    return Ok(VSphereHttpResponse {
                        status: 200,
                        headers: BTreeMap::new(),
                        body: r#"<namespaces version="1.0"><namespace><name>urn:vim25</name><version>8.0.2.0</version></namespace></namespaces>"#.to_string(),
                    });
                }
                let body = request.body.as_deref().unwrap_or_default();
                let soap = |inner: &str| VSphereHttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: format!(
                        r#"<?xml version="1.0" encoding="UTF-8"?><soapenv:Envelope xmlns:soapenv="http://schemas.xmlsoap.org/soap/envelope/"><soapenv:Body>{inner}</soapenv:Body></soapenv:Envelope>"#
                    ),
                };
                if body.contains("<RetrieveServiceContent") {
                    return Ok(soap(
                        r#"<RetrieveServiceContentResponse xmlns="urn:vim25"><returnval><rootFolder type="Folder">group-d1</rootFolder><propertyCollector type="PropertyCollector">pc</propertyCollector><viewManager type="ViewManager">vm</viewManager><sessionManager type="SessionManager">sm</sessionManager><about><name>VMware vCenter Server</name><version>8.0.2</version></about></returnval></RetrieveServiceContentResponse>"#,
                    ));
                }
                if body.contains("<Login ") {
                    let mut headers = BTreeMap::new();
                    headers.insert(
                        "set-cookie".to_string(),
                        vec!["vmware_soap_session=\"s-conc\"; Path=/".to_string()],
                    );
                    return Ok(VSphereHttpResponse {
                        status: 200,
                        headers,
                        body: r#"<soapenv:Envelope xmlns:soapenv="http://schemas.xmlsoap.org/soap/envelope/"><soapenv:Body><LoginResponse xmlns="urn:vim25"><returnval><key>k</key></returnval></LoginResponse></soapenv:Body></soapenv:Envelope>"#.to_string(),
                    });
                }
                if body.contains("<CreateContainerView") {
                    return Ok(soap(
                        r#"<CreateContainerViewResponse xmlns="urn:vim25"><returnval type="ContainerView">cv-1</returnval></CreateContainerViewResponse>"#,
                    ));
                }
                if body.contains("<RetrievePropertiesEx")
                    && body.contains("<type>Datacenter</type>")
                {
                    return Ok(soap(
                        r#"<RetrievePropertiesExResponse xmlns="urn:vim25"><returnval><objects><obj type="Datacenter">dc-1</obj><propSet><name>name</name><val>DC-1</val></propSet></objects></returnval></RetrievePropertiesExResponse>"#,
                    ));
                }
                Ok(soap(
                    r#"<RetrievePropertiesExResponse xmlns="urn:vim25"><returnval/></RetrievePropertiesExResponse>"#,
                ))
            }
        }

        #[derive(Clone, Default)]
        struct VmwareCp {
            work_requests: Arc<Mutex<Vec<Value>>>,
            collection_encodings: Arc<Mutex<Vec<Option<String>>>>,
            collection_reports: Arc<Mutex<Vec<Value>>>,
            test_reports: Arc<Mutex<Vec<Value>>>,
        }

        let state = VmwareCp::default();
        let app = Router::new()
            .route(
                "/probe-ingest/probe/vmware/work",
                post(
                    |State(s): State<VmwareCp>, Json(body): Json<Value>| async move {
                        let call_idx = {
                            let mut reqs = s.work_requests.lock();
                            reqs.push(body);
                            reqs.len()
                        };
                        if call_idx == 1 {
                            // Return 6 collections (> concurrency 4) to verify cap enforcement.
                            let cols: Vec<Value> = (1..=6)
                                .map(|i| {
                                    json!({
                                        "vmwareVCenterId": format!("vc-{i}"),
                                        "vcenterName": format!("vCenter {i}"),
                                        "vcenterUrl": format!("https://vcsa-{i}.lab.internal"),
                                        "username": "ro@vsphere.local",
                                        "password": "secret-vmware-password",
                                        "collectionIntervalInMinutes": 2,
                                        "settingsVersion": i
                                    })
                                })
                                .collect();
                            Json(json!({ "collections": cols, "tests": [] }))
                        } else {
                            // Second tick while 4 collections are still running hands out an urgent connection test.
                            Json(json!({
                                "collections": [],
                                "tests": [{
                                    "vmwareVCenterConnectionTestId": "vct-urgent",
                                    "vcenterUrl": "http://bad-scheme.lab.internal",
                                    "username": "ro@vsphere.local",
                                    "password": "secret-vmware-password"
                                }]
                            }))
                        }
                    },
                ),
            )
            .route(
                "/probe-ingest/probe/vmware/collection",
                post(
                    |State(s): State<VmwareCp>, headers: HeaderMap, body: Bytes| async move {
                        let encoding = headers
                            .get(CONTENT_ENCODING)
                            .and_then(|v| v.to_str().ok())
                            .map(ToString::to_string);
                        s.collection_encodings.lock().push(encoding);
                        let parsed = decode_json_body(&headers, &body);
                        s.collection_reports.lock().push(parsed);
                        Json(json!({ "accepted": true }))
                    },
                ),
            )
            .route(
                "/probe-ingest/probe/vmware/test",
                post(
                    |State(s): State<VmwareCp>, Json(body): Json<Value>| async move {
                        s.test_reports.lock().push(body);
                        Json(json!({ "accepted": true }))
                    },
                ),
            )
            .with_state(state.clone());

        let cp_base = format!("http://{}", serve(app).await?);
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", cp_base.as_str()),
            ("PROBE_ID", "probe-vmware-e2e"),
            ("PROBE_KEY", "a-strong-random-key-vmware-e2e"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let client = ProbeApiClient::new(&cfg)?;
        let exec = MonitorExecutor::from_config(&cfg);
        let coord = AgentlessCoordinator::new(
            cfg,
            client,
            exec,
            ProbePendingWorkGate::new(),
            ServerBusyTracker::new(),
        );

        let transport = Arc::new(GatedSoapTransport {
            entered: Arc::new(AtomicUsize::new(0)),
            four_entered: Arc::new(Notify::new()),
            release: Arc::new(Notify::new()),
        });
        let transport_dyn: Arc<dyn VSphereTransport> = transport.clone();
        let deps = Arc::new(VMwareCollectorDeps {
            resolve: Arc::new(|_, _| {
                Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 10, 0, 5))]) })
            }),
            create_transport: Arc::new(move |_, _, _| Arc::clone(&transport_dyn)),
            now: Arc::new(Utc::now),
            scope_version: "10.0.0".to_string(),
            collect_vsan: false,
            max_payload_bytes: crate::vmware::VMWARE_COLLECTION_MAX_PAYLOAD_BYTES,
            collection_timeout: Some(Duration::from_secs(10)),
            test_timeout: Some(Duration::from_secs(10)),
        });

        // Tick 1 claims 6 from server but caps active collections at 4.
        let started = coord
            .poll_vmware_work_once_with_deps(1_000, Arc::clone(&deps))
            .await?;
        assert_eq!(started, VMWARE_PROBE_COLLECTION_CONCURRENCY);

        // Wait until all 4 background tasks have entered the SOAP transport.
        tokio::time::timeout(Duration::from_secs(5), async {
            while transport.entered.load(Ordering::SeqCst) < VMWARE_PROBE_COLLECTION_CONCURRENCY {
                transport.four_entered.notified().await;
            }
        })
        .await
        .map_err(|_| "timed out waiting for 4 VMware collections to start")?;

        // Tick 2 while 4 collections are still running reports all 4 IDs in `runningVMwareVCenterIds`
        // AND starts the urgent connection test immediately!
        let started_2 = coord
            .poll_vmware_work_once_with_deps(12_000, Arc::clone(&deps))
            .await?;
        assert_eq!(started_2, 1);

        let reqs = state.work_requests.lock().clone();
        assert_eq!(reqs.len(), 2);
        let running_sent: Vec<String> = reqs[1]["runningVMwareVCenterIds"]
            .as_array()
            .ok_or("missing runningVMwareVCenterIds")?
            .iter()
            .filter_map(|v| v.as_str().map(ToString::to_string))
            .collect();
        assert_eq!(running_sent, vec!["vc-1", "vc-2", "vc-3", "vc-4"]);

        // Release all 4 collections and await completion.
        transport.release.notify_waiters();
        coord.wait_for_vmware_tasks().await;
        assert!(coord.running_vmware_vcenter_ids().is_empty());

        let reports = state.collection_reports.lock().clone();
        assert_eq!(reports.len(), 4);
        for report in &reports {
            assert_eq!(report["status"], json!("Succeeded"));
            assert!(report["resourceMetrics"].is_array());
            let wire = serde_json::to_string(report)?;
            assert!(!wire.contains("secret-vmware-password"));
        }

        // Every collection upload used gzip compression (ProbeUploadCompression.Always).
        let encodings = state.collection_encodings.lock().clone();
        assert_eq!(encodings.len(), 4);
        assert!(
            encodings.iter().all(|e| e.as_deref() == Some("gzip")),
            "expected Content-Encoding: gzip on every VMware collection upload, got {encodings:?}"
        );

        let tests = state.test_reports.lock().clone();
        assert_eq!(tests.len(), 1);
        assert_eq!(
            tests[0]["vmwareVCenterConnectionTestId"],
            json!("vct-urgent")
        );
        assert_eq!(tests[0]["status"], json!("Failed"));
        assert_eq!(tests[0]["errorCode"], json!("InvalidAddress"));
        Ok(())
    }

    #[tokio::test]
    async fn host_poll_enforces_concurrency_cap_sends_gzip_and_reports_running_ids() -> TestResult {
        #[derive(Debug)]
        struct GatedSshExecutor {
            started: Arc<AtomicUsize>,
            cap_reached: Arc<Notify>,
            release: Arc<Notify>,
        }

        #[async_trait]
        impl SshCommandExecutor for GatedSshExecutor {
            async fn execute(
                &self,
                address: &str,
                _port: u16,
                _credentials: &HostCollectionCredentials,
                _trusted_identity_fingerprint: Option<&str>,
                _command: &str,
            ) -> SshExecResult {
                if !address.contains("urgent-test") {
                    let count = self.started.fetch_add(1, Ordering::SeqCst) + 1;
                    if count == HOST_PROBE_COLLECTION_CONCURRENCY {
                        self.cap_reached.notify_waiters();
                    }
                    self.release.notified().await;
                }
                SshExecResult {
                    succeeded: true,
                    stdout: Some(
                        "===ONEUPTIME_SECTION:UNAME===\nLinux\nx86_64\n6.6.0\n===ONEUPTIME_SECTION:HOSTNAME===\napp-01\n===ONEUPTIME_SECTION:NPROC===\n2\n===ONEUPTIME_SECTION:PROC_STAT===\ncpu 100 0 50 350 0 0 0 0\n===ONEUPTIME_SECTION:PROC_MEMINFO===\nMemTotal: 4000000 kB\nMemFree: 2000000 kB\n"
                            .to_string(),
                    ),
                    error_code: None,
                    error_message: None,
                    presented_identity: None,
                }
            }
        }

        #[derive(Clone, Default)]
        struct HostCp {
            work_requests: Arc<Mutex<Vec<Value>>>,
            collection_encodings: Arc<Mutex<Vec<Option<String>>>>,
            collection_reports: Arc<Mutex<Vec<Value>>>,
            test_reports: Arc<Mutex<Vec<Value>>>,
        }

        let state = HostCp::default();
        let app = Router::new()
            .route(
                "/probe-ingest/probe/host/work",
                post(
                    |State(s): State<HostCp>, Json(body): Json<Value>| async move {
                        let call_idx = {
                            let mut reqs = s.work_requests.lock();
                            reqs.push(body);
                            reqs.len()
                        };
                        if call_idx == 1 {
                            // Hand out 18 hosts (> concurrency cap 16): probe must start only 16.
                            let cols: Vec<Value> = (1..=18)
                                .map(|i| {
                                    json!({
                                        "hostId": format!("host-{i:02}"),
                                        "hostIdentifier": format!("app-{i:02}.prod"),
                                        "hostName": format!("App {i}"),
                                        "protocol": "SSH",
                                        "address": format!("10.0.10.{i}"),
                                        "port": 22,
                                        "useTls": false,
                                        "credentials": {
                                            "protocol": "SSH",
                                            "authMethod": "SshPassword",
                                            "username": "monitor",
                                            "password": "ultra-secret-ssh-password"
                                        },
                                        "collectionIntervalInMinutes": 1,
                                        "settingsVersion": i
                                    })
                                })
                                .collect();
                            Json(json!({ "collections": cols, "tests": [] }))
                        } else {
                            Json(json!({
                                "collections": [],
                                "tests": [{
                                    "hostConnectionTestId": "ht-urgent-1",
                                    "protocol": "SSH",
                                    "address": "urgent-test.internal",
                                    "port": 22,
                                    "useTls": false,
                                    "credentials": {
                                        "protocol": "SSH",
                                        "authMethod": "SshPassword",
                                        "username": "monitor",
                                        "password": "ultra-secret-test-password"
                                    }
                                }]
                            }))
                        }
                    },
                ),
            )
            .route(
                "/probe-ingest/probe/host/collection",
                post(
                    |State(s): State<HostCp>, headers: HeaderMap, body: Bytes| async move {
                        let enc = headers
                            .get(axum::http::header::CONTENT_ENCODING)
                            .and_then(|v| v.to_str().ok())
                            .map(ToString::to_string);
                        s.collection_encodings.lock().push(enc);
                        let parsed = decode_json_body(&headers, &body);
                        s.collection_reports.lock().push(parsed);
                        Json(json!({ "accepted": true }))
                    },
                ),
            )
            .route(
                "/probe-ingest/probe/host/test",
                post(
                    |State(s): State<HostCp>, Json(body): Json<Value>| async move {
                        s.test_reports.lock().push(body);
                        Json(json!({ "accepted": true }))
                    },
                ),
            )
            .with_state(state.clone());

        let cp_base = format!("http://{}", serve(app).await?);
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", cp_base.as_str()),
            ("PROBE_ID", "probe-host-e2e"),
            ("PROBE_KEY", "a-strong-random-key-host-e2e"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let client = ProbeApiClient::new(&cfg)?;
        let exec = MonitorExecutor::from_config(&cfg);
        let coord = AgentlessCoordinator::new(
            cfg,
            client,
            exec,
            ProbePendingWorkGate::new(),
            ServerBusyTracker::new(),
        );

        let ssh_exec = Arc::new(GatedSshExecutor {
            started: Arc::new(AtomicUsize::new(0)),
            cap_reached: Arc::new(Notify::new()),
            release: Arc::new(Notify::new()),
        });
        let prod_deps = HostCollectorDeps::production(crate::trusted_ca::TrustedCas::default());
        let deps = Arc::new(HostCollectorDeps {
            create_http_client: prod_deps.create_http_client,
            ssh_executor: ssh_exec.clone(),
            create_snmp_client: prod_deps.create_snmp_client,
            now: Arc::new(Utc::now),
            max_payload_bytes: crate::host::HOST_COLLECTION_MAX_PAYLOAD_BYTES,
        });

        let started_1 = coord
            .poll_host_work_once_with_deps(1_000, Arc::clone(&deps))
            .await?;
        assert_eq!(started_1, HOST_PROBE_COLLECTION_CONCURRENCY);

        tokio::time::timeout(Duration::from_secs(5), async {
            while ssh_exec.started.load(Ordering::SeqCst) < HOST_PROBE_COLLECTION_CONCURRENCY {
                ssh_exec.cap_reached.notified().await;
            }
        })
        .await
        .map_err(|_| "timed out waiting for 16 host collections to start")?;

        assert_eq!(coord.running_host_ids().len(), 16);

        // Second tick while 16 collections are running reports all 16 IDs AND executes the urgent test immediately!
        let started_2 = coord
            .poll_host_work_once_with_deps(11_000, Arc::clone(&deps))
            .await?;
        assert_eq!(started_2, 1);

        let reqs = state.work_requests.lock().clone();
        assert_eq!(reqs.len(), 2);
        let running_sent = reqs[1]["runningHostIds"]
            .as_array()
            .ok_or("missing runningHostIds")?;
        assert_eq!(running_sent.len(), 16);

        ssh_exec.release.notify_waiters();
        coord.wait_for_host_tasks().await;
        assert!(coord.running_host_ids().is_empty());

        let reports = state.collection_reports.lock().clone();
        assert_eq!(reports.len(), 16);
        for report in &reports {
            assert_eq!(report["succeeded"], json!(true));
            assert!(report["resourceMetrics"].is_array());
            let wire = serde_json::to_string(report)?;
            assert!(!wire.contains("ultra-secret-ssh-password"));
        }

        let encodings = state.collection_encodings.lock().clone();
        assert_eq!(encodings.len(), 16);
        assert!(
            encodings.iter().all(|e| e.as_deref() == Some("gzip")),
            "expected Content-Encoding: gzip on every host collection upload, got {encodings:?}"
        );

        let tests = state.test_reports.lock().clone();
        assert_eq!(tests.len(), 1);
        assert_eq!(tests[0]["hostConnectionTestId"], json!("ht-urgent-1"));
        assert_eq!(tests[0]["succeeded"], json!(true));
        let wire_test = serde_json::to_string(&tests[0])?;
        assert!(!wire_test.contains("ultra-secret-test-password"));
        Ok(())
    }

    #[tokio::test]
    async fn xcp_ng_poll_enforces_concurrency_cap_sends_gzip_and_reports_running_ids() -> TestResult
    {
        type CapturedCollectionReport = (Option<String>, Value);

        #[derive(Clone)]
        struct XcpCpState {
            work_calls: Arc<AtomicUsize>,
            work_running_ids: Arc<Mutex<Vec<Vec<String>>>>,
            collection_reports: Arc<Mutex<Vec<CapturedCollectionReport>>>,
            test_reports: Arc<Mutex<Vec<Value>>>,
        }

        let cp_state = XcpCpState {
            work_calls: Arc::new(AtomicUsize::new(0)),
            work_running_ids: Arc::default(),
            collection_reports: Arc::default(),
            test_reports: Arc::default(),
        };

        let app = Router::new()
            .route(
                "/probe-ingest/probe/xcp-ng/work",
                post(
                    |State(s): State<XcpCpState>, Json(body): Json<Value>| async move {
                        let call = s.work_calls.fetch_add(1, Ordering::SeqCst);
                        let running: Vec<String> = body
                            .get("runningXcpNgConnectionIds")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .map(ToString::to_string)
                                    .collect()
                            })
                            .unwrap_or_default();
                        s.work_running_ids.lock().push(running);
                        if call == 0 {
                            // Hand out 6 connections (exceeds cap of 4): probe must only start 4.
                            let collections: Vec<Value> = (1..=6)
                                .map(|i| {
                                    json!({
                                        "xcpNgConnectionId": format!("xcp-conn-{i}"),
                                        "connectionName": format!("XO {i}"),
                                        "connectionType": "XenOrchestra",
                                        "address": format!("https://xo-{i}.lab.internal"),
                                        "openMetricsSecret": "super-secret-xo-token",
                                        "collectionIntervalInMinutes": 1,
                                        "settingsVersion": i,
                                    })
                                })
                                .collect();
                            Json(json!({ "collections": collections, "tests": [] }))
                        } else {
                            // Second tick hands out an urgent connection test while 4 reads are running.
                            Json(json!({
                                "collections": [],
                                "tests": [{
                                    "xcpNgConnectionTestId": "xcp-test-1",
                                    "connectionType": "XenOrchestra",
                                    "address": "https://xo-test.lab.internal",
                                    "openMetricsSecret": "super-secret-test-token",
                                }]
                            }))
                        }
                    },
                ),
            )
            .route(
                "/probe-ingest/probe/xcp-ng/collection",
                post(
                    |State(s): State<XcpCpState>, headers: HeaderMap, body: Bytes| async move {
                        let enc = headers
                            .get(CONTENT_ENCODING)
                            .and_then(|v| v.to_str().ok())
                            .map(ToString::to_string);
                        let parsed = decode_json_body(&headers, &body);
                        s.collection_reports.lock().push((enc, parsed));
                        Json(json!({ "accepted": true }))
                    },
                ),
            )
            .route(
                "/probe-ingest/probe/xcp-ng/test",
                post(
                    |State(s): State<XcpCpState>, Json(body): Json<Value>| async move {
                        s.test_reports.lock().push(body);
                        Json(json!({ "accepted": true }))
                    },
                ),
            )
            .with_state(cp_state.clone());

        let cp_base = format!("http://{}", serve(app).await?);
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", cp_base.as_str()),
            ("PROBE_ID", "probe-xcp-conc"),
            ("PROBE_KEY", "probe-xcp-conc-strong-key-123456"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let client = ProbeApiClient::new(&cfg)?;
        let exec = MonitorExecutor::from_config(&cfg);
        let coord = AgentlessCoordinator::new(
            cfg,
            client,
            exec,
            ProbePendingWorkGate::new(),
            ServerBusyTracker::new(),
        );

        let started_collections = Arc::new(AtomicUsize::new(0));
        let all_four_started = Arc::new(Notify::new());
        let release_collections = Arc::new(Notify::new());

        #[derive(Debug)]
        struct GatedXoTransport {
            is_test: bool,
            started: Arc<AtomicUsize>,
            all_four_started: Arc<Notify>,
            release: Arc<Notify>,
        }

        #[async_trait]
        impl XcpNgTransport for GatedXoTransport {
            async fn send(
                &self,
                req: XcpNgHttpRequest,
            ) -> Result<XcpNgHttpResponse, XcpNgTransportError> {
                if !self.is_test && req.path == "/openmetrics/metrics" {
                    let count = self.started.fetch_add(1, Ordering::SeqCst) + 1;
                    if count == XCP_NG_PROBE_COLLECTION_CONCURRENCY {
                        self.all_four_started.notify_waiters();
                    }
                    self.release.notified().await;
                }
                if req.path == "/openmetrics/health" {
                    return Ok(XcpNgHttpResponse {
                        status: 200,
                        headers: BTreeMap::new(),
                        body: r#"{"status":"ok"}"#.to_string(),
                    });
                }
                if req.path == "/openmetrics/metrics" {
                    return Ok(XcpNgHttpResponse {
                        status: 200,
                        headers: BTreeMap::new(),
                        body: "# TYPE xcp_pool_connected gauge\nxcp_pool_connected{pool_id=\"11111111-1111-1111-1111-111111111111\",pool_name=\"Prod\"} 1 1700000000\n# EOF\n"
                            .to_string(),
                    });
                }
                Ok(XcpNgHttpResponse {
                    status: 404,
                    headers: BTreeMap::new(),
                    body: String::new(),
                })
            }
        }

        let started_c = Arc::clone(&started_collections);
        let four_c = Arc::clone(&all_four_started);
        let release_c = Arc::clone(&release_collections);
        let deps = Arc::new(XcpNgCollectorDeps {
            resolve: Arc::new(|_, _, _| {
                Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))]) })
            }),
            create_transport: Arc::new(move |addr, _, _, _| {
                let is_test = addr.host.starts_with("xo-test");
                Arc::new(GatedXoTransport {
                    is_test,
                    started: Arc::clone(&started_c),
                    all_four_started: Arc::clone(&four_c),
                    release: Arc::clone(&release_c),
                })
            }),
            now: Arc::new(Utc::now),
            scope_version: "test".to_string(),
            max_payload_bytes: crate::xcp_ng::XCP_NG_COLLECTION_MAX_PAYLOAD_BYTES,
            collection_timeout: None,
            test_timeout: None,
            token_check_interval: None,
        });

        // Tick 1: server returns 6 jobs, probe starts only XCP_NG_PROBE_COLLECTION_CONCURRENCY (4).
        let started_first = coord
            .poll_xcp_ng_work_once_with_deps(1_000, Arc::clone(&deps))
            .await?;
        assert_eq!(started_first, XCP_NG_PROBE_COLLECTION_CONCURRENCY);

        // Wait until all 4 collections are mid-flight inside the transport.
        if started_collections.load(Ordering::SeqCst) < XCP_NG_PROBE_COLLECTION_CONCURRENCY {
            all_four_started.notified().await;
        }
        assert_eq!(coord.running_xcp_ng_connection_ids().len(), 4);

        // Tick 2 while 4 reads are running: must report all 4 runningXcpNgConnectionIds and run test concurrently.
        let started_second = coord
            .poll_xcp_ng_work_once_with_deps(11_000, Arc::clone(&deps))
            .await?;
        assert_eq!(started_second, 1);

        // Release the 4 collections and await all background tasks.
        release_collections.notify_waiters();
        coord.wait_for_xcp_ng_tasks().await;
        assert!(coord.running_xcp_ng_connection_ids().is_empty());

        let running_sent = cp_state.work_running_ids.lock().clone();
        assert_eq!(running_sent.len(), 2);
        assert!(running_sent[0].is_empty());
        assert_eq!(running_sent[1].len(), 4);

        let col_reports = cp_state.collection_reports.lock().clone();
        assert_eq!(col_reports.len(), 4);
        for (enc, body) in &col_reports {
            assert_eq!(
                enc.as_deref(),
                Some("gzip"),
                "XCP-ng collection uploads must always be gzip-compressed"
            );
            assert_eq!(body["status"], json!("Succeeded"));
            let serialized = serde_json::to_string(body)?;
            assert!(!serialized.contains("super-secret-xo-token"));
        }

        let test_reports = cp_state.test_reports.lock().clone();
        assert_eq!(test_reports.len(), 1);
        assert_eq!(
            test_reports[0]["xcpNgConnectionTestId"],
            json!("xcp-test-1")
        );
        assert_eq!(test_reports[0]["status"], json!("Succeeded"));
        let serialized_test = serde_json::to_string(&test_reports[0])?;
        assert!(!serialized_test.contains("super-secret-test-token"));
        Ok(())
    }

    #[tokio::test]
    async fn storage_array_poll_enforces_concurrency_cap_sends_gzip_and_reports_running_ids(
    ) -> TestResult {
        type CapturedCollectionReport = (Option<String>, Value);

        #[derive(Clone, Default)]
        struct SaCpState {
            work_calls: Arc<AtomicUsize>,
            work_running_ids: Arc<Mutex<Vec<Vec<String>>>>,
            collection_reports: Arc<Mutex<Vec<CapturedCollectionReport>>>,
            test_reports: Arc<Mutex<Vec<Value>>>,
        }

        let cp_state = SaCpState::default();
        let app = Router::new()
            .route(
                "/probe-ingest/probe/storage-array/work",
                post(
                    |State(s): State<SaCpState>, Json(body): Json<Value>| async move {
                        let call = s.work_calls.fetch_add(1, Ordering::SeqCst);
                        let running: Vec<String> = body
                            .get("runningStorageArrayConnectionIds")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .map(ToString::to_string)
                                    .collect()
                            })
                            .unwrap_or_default();
                        s.work_running_ids.lock().push(running);
                        if call == 0 {
                            // Hand out 4 connections (exceeds cap of 2): probe must start only 2.
                            let cols: Vec<Value> = (1..=4)
                                .map(|i| {
                                    json!({
                                        "storageArrayConnectionId": format!("sa-conn-{i}"),
                                        "connectionName": format!("Nimble {i}"),
                                        "storageSystem": "hpe.nimble",
                                        "address": format!("https://nimble-{i}.lab.internal:5392"),
                                        "username": "guest",
                                        "password": "ultra-secret-storage-pw",
                                        "collectionIntervalInMinutes": 5,
                                        "settingsVersion": i,
                                    })
                                })
                                .collect();
                            Json(json!({ "collections": cols, "tests": [] }))
                        } else {
                            // Second tick hands out an urgent test while 2 collections are running.
                            Json(json!({
                                "collections": [],
                                "tests": [{
                                    "storageArrayConnectionTestId": "sa-test-1",
                                    "storageSystem": "hpe.nimble",
                                    "address": "https://nimble-test.lab.internal:5392",
                                    "username": "guest",
                                    "password": "ultra-secret-test-pw",
                                }]
                            }))
                        }
                    },
                ),
            )
            .route(
                "/probe-ingest/probe/storage-array/collection",
                post(
                    |State(s): State<SaCpState>, headers: HeaderMap, body: Bytes| async move {
                        let enc = headers
                            .get(CONTENT_ENCODING)
                            .and_then(|v| v.to_str().ok())
                            .map(ToString::to_string);
                        let parsed = decode_json_body(&headers, &body);
                        s.collection_reports.lock().push((enc, parsed));
                        Json(json!({ "accepted": true }))
                    },
                ),
            )
            .route(
                "/probe-ingest/probe/storage-array/test",
                post(
                    |State(s): State<SaCpState>, Json(body): Json<Value>| async move {
                        s.test_reports.lock().push(body);
                        Json(json!({ "accepted": true }))
                    },
                ),
            )
            .with_state(cp_state.clone());

        let cp_base = format!("http://{}", serve(app).await?);
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", cp_base.as_str()),
            ("PROBE_ID", "probe-sa-conc"),
            ("PROBE_KEY", "probe-sa-conc-strong-key-123456"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let client = ProbeApiClient::new(&cfg)?;
        let exec = MonitorExecutor::from_config(&cfg);
        let coord = AgentlessCoordinator::new(
            cfg,
            client,
            exec,
            ProbePendingWorkGate::new(),
            ServerBusyTracker::new(),
        );

        let started_cols = Arc::new(AtomicUsize::new(0));
        let cap_reached = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());

        #[derive(Debug)]
        struct GatedNimbleTransport {
            is_test: bool,
            started: Arc<AtomicUsize>,
            cap_reached: Arc<Notify>,
            release: Arc<Notify>,
        }

        #[async_trait]
        impl StorageArrayTransport for GatedNimbleTransport {
            async fn send(
                &self,
                req: StorageArrayHttpRequest,
            ) -> Result<StorageArrayHttpResponse, StorageArrayTransportError> {
                if !self.is_test && req.path.starts_with("/v1/groups/detail") {
                    let c = self.started.fetch_add(1, Ordering::SeqCst) + 1;
                    if c == STORAGE_ARRAY_PROBE_COLLECTION_CONCURRENCY {
                        self.cap_reached.notify_waiters();
                    }
                    self.release.notified().await;
                }
                let body = if req.method == "POST" && req.path == "/v1/tokens" {
                    json!({ "data": { "id": "t1", "session_token": "tok1" } })
                } else if req.method == "DELETE" {
                    json!({})
                } else if req.path.starts_with("/v1/groups/detail") {
                    json!({ "data": [{ "id": "g1", "name": "grp", "usable_capacity_bytes": 1000 }], "totalRows": 1 })
                } else if req.path.starts_with("/v1/arrays/detail") {
                    json!({ "data": [{ "name": "a1", "role": "leader", "serial": "SN-01", "model": "Alletra 6030" }], "totalRows": 1 })
                } else {
                    json!({ "data": [], "totalRows": 0 })
                };
                Ok(StorageArrayHttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: body.to_string(),
                })
            }
        }

        let started_c = Arc::clone(&started_cols);
        let cap_c = Arc::clone(&cap_reached);
        let release_c = Arc::clone(&release);
        let deps = Arc::new(StorageArrayPollerDeps {
            resolve: Arc::new(|_, _| {
                Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 5, 20))]) })
            }),
            create_transport: Arc::new(move |addr, _, _| {
                Arc::new(GatedNimbleTransport {
                    is_test: addr.host.starts_with("nimble-test"),
                    started: Arc::clone(&started_c),
                    cap_reached: Arc::clone(&cap_c),
                    release: Arc::clone(&release_c),
                })
            }),
            now: Arc::new(Utc::now),
            scope_version: "test".to_string(),
            max_payload_bytes: crate::storage_array::STORAGE_ARRAY_COLLECTION_MAX_PAYLOAD_BYTES,
            collection_timeout: None,
            test_timeout: None,
        });

        let started_1 = coord
            .poll_storage_array_work_once_with_deps(1_000, Arc::clone(&deps))
            .await?;
        assert_eq!(started_1, STORAGE_ARRAY_PROBE_COLLECTION_CONCURRENCY);

        tokio::time::timeout(Duration::from_secs(5), async {
            while started_cols.load(Ordering::SeqCst) < STORAGE_ARRAY_PROBE_COLLECTION_CONCURRENCY {
                cap_reached.notified().await;
            }
        })
        .await
        .map_err(|_| "timed out waiting for 2 storage array collections to start")?;
        assert_eq!(coord.running_storage_array_connection_ids().len(), 2);

        // Second tick while 2 collections run: reports both IDs and runs urgent test immediately!
        let started_2 = coord
            .poll_storage_array_work_once_with_deps(11_000, Arc::clone(&deps))
            .await?;
        assert_eq!(started_2, 1);

        release.notify_waiters();
        coord.wait_for_storage_array_tasks().await;
        assert!(coord.running_storage_array_connection_ids().is_empty());

        let running_sent = cp_state.work_running_ids.lock().clone();
        assert_eq!(running_sent.len(), 2);
        assert!(running_sent[0].is_empty());
        assert_eq!(running_sent[1].len(), 2);

        let col_reports = cp_state.collection_reports.lock().clone();
        assert_eq!(col_reports.len(), 2);
        for (enc, body) in &col_reports {
            assert_eq!(enc.as_deref(), Some("gzip"));
            assert_eq!(body["status"], json!("Succeeded"));
            assert!(!serde_json::to_string(body)?.contains("ultra-secret-storage-pw"));
        }

        let test_reports = cp_state.test_reports.lock().clone();
        assert_eq!(test_reports.len(), 1);
        assert_eq!(
            test_reports[0]["storageArrayConnectionTestId"],
            json!("sa-test-1")
        );
        assert_eq!(test_reports[0]["status"], json!("Succeeded"));
        assert!(!serde_json::to_string(&test_reports[0])?.contains("ultra-secret-test-pw"));
        Ok(())
    }

    #[tokio::test]
    async fn openstack_poll_enforces_concurrency_cap_sends_gzip_and_runs_tests_concurrently(
    ) -> TestResult {
        type CapturedCollectionReport = (Option<String>, Value);

        #[derive(Clone, Default)]
        struct OsCpState {
            work_calls: Arc<AtomicUsize>,
            work_running_ids: Arc<Mutex<Vec<Vec<String>>>>,
            collection_reports: Arc<Mutex<Vec<CapturedCollectionReport>>>,
            test_reports: Arc<Mutex<Vec<Value>>>,
        }

        let cp_state = OsCpState::default();
        let app = Router::new()
            .route(
                "/probe-ingest/probe/openstack/work",
                post(
                    |State(s): State<OsCpState>, Json(body): Json<Value>| async move {
                        let call = s.work_calls.fetch_add(1, Ordering::SeqCst);
                        let running: Vec<String> = body
                            .get("runningOpenStackCloudIds")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .map(ToString::to_string)
                                    .collect()
                            })
                            .unwrap_or_default();
                        s.work_running_ids.lock().push(running);
                        if call == 0 {
                            // Hand out 6 clouds (exceeds cap of 4): probe must start only 4.
                            let cols: Vec<Value> = (1..=6)
                                .map(|i| {
                                    json!({
                                        "openStackCloudId": format!("os-cloud-{i}"),
                                        "cloudName": format!("Cloud {i}"),
                                        "authUrl": format!("https://keystone-{i}.lab.internal:5000/v3"),
                                        "credential": {
                                            "kind": "applicationCredential",
                                            "id": format!("app-cred-{i}"),
                                            "secret": "ultra-secret-openstack-cred",
                                        },
                                        "regions": ["RegionOne"],
                                        "endpointInterface": "public",
                                        "trustedCertificateFingerprints": [],
                                        "collectionIntervalInMinutes": 5,
                                        "settingsVersion": i,
                                    })
                                })
                                .collect();
                            Json(json!({ "collections": cols, "tests": [] }))
                        } else {
                            // Second tick hands out an urgent connection test while 4 collections run.
                            Json(json!({
                                "collections": [],
                                "tests": [{
                                    "openStackCloudConnectionTestId": "os-test-1",
                                    "authUrl": "https://keystone-test.lab.internal:5000/v3",
                                    "credential": {
                                        "kind": "applicationCredential",
                                        "id": "app-test-1",
                                        "secret": "ultra-secret-os-test-cred",
                                    },
                                    "regions": ["RegionOne"],
                                    "endpointInterface": "public",
                                    "trustedCertificateFingerprints": [],
                                }]
                            }))
                        }
                    },
                ),
            )
            .route(
                "/probe-ingest/probe/openstack/collection",
                post(
                    |State(s): State<OsCpState>, headers: HeaderMap, body: Bytes| async move {
                        let enc = headers
                            .get(CONTENT_ENCODING)
                            .and_then(|v| v.to_str().ok())
                            .map(ToString::to_string);
                        let parsed = decode_json_body(&headers, &body);
                        s.collection_reports.lock().push((enc, parsed));
                        Json(json!({ "accepted": true }))
                    },
                ),
            )
            .route(
                "/probe-ingest/probe/openstack/test",
                post(
                    |State(s): State<OsCpState>, Json(body): Json<Value>| async move {
                        s.test_reports.lock().push(body);
                        Json(json!({ "accepted": true }))
                    },
                ),
            )
            .with_state(cp_state.clone());

        let cp_base = format!("http://{}", serve(app).await?);
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", cp_base.as_str()),
            ("PROBE_ID", "probe-os-conc"),
            ("PROBE_KEY", "probe-os-conc-strong-key-123456"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let client = ProbeApiClient::new(&cfg)?;
        let exec = MonitorExecutor::from_config(&cfg);
        let coord = AgentlessCoordinator::new(
            cfg,
            client,
            exec,
            ProbePendingWorkGate::new(),
            ServerBusyTracker::new(),
        );

        let started_cols = Arc::new(AtomicUsize::new(0));
        let cap_reached = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());

        #[derive(Debug)]
        struct GatedOpenStackTransport {
            started: Arc<AtomicUsize>,
            cap_reached: Arc<Notify>,
            release: Arc<Notify>,
        }

        #[async_trait]
        impl OpenStackTransport for GatedOpenStackTransport {
            async fn send(
                &self,
                req: OpenStackHttpRequest,
            ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
                let is_test = req.url.contains("keystone-test");
                if !is_test && req.method == "GET" && req.url.ends_with("/v3/projects") {
                    let c = self.started.fetch_add(1, Ordering::SeqCst) + 1;
                    if c == OPENSTACK_PROBE_COLLECTION_CONCURRENCY {
                        self.cap_reached.notify_waiters();
                    }
                    self.release.notified().await;
                }
                if req.method == "POST" && req.url.ends_with("/v3/auth/tokens") {
                    let mut headers = BTreeMap::new();
                    headers.insert(
                        "x-subject-token".to_string(),
                        vec!["tok-os-gated".to_string()],
                    );
                    let host_prefix = if is_test {
                        "keystone-test"
                    } else {
                        "keystone-1"
                    };
                    return Ok(OpenStackHttpResponse {
                        status: 201,
                        headers,
                        body: json!({
                            "token": {
                                "expires_at": "2099-01-01T00:00:00Z",
                                "project": { "id": "p1", "name": "demo" },
                                "roles": [{ "name": "reader" }],
                                "catalog": [{
                                    "type": "identity",
                                    "name": "keystone",
                                    "endpoints": [{
                                        "interface": "public",
                                        "region_id": "RegionOne",
                                        "url": format!("https://{host_prefix}.lab.internal:5000/v3")
                                    }]
                                }]
                            }
                        })
                        .to_string(),
                    });
                }
                if req.method == "DELETE" && req.url.ends_with("/v3/auth/tokens") {
                    return Ok(OpenStackHttpResponse {
                        status: 204,
                        headers: BTreeMap::new(),
                        body: String::new(),
                    });
                }
                let body = if req.url.ends_with("/projects") {
                    json!({ "projects": [{ "id": "p1", "name": "demo", "enabled": true }] })
                } else if req.url.ends_with("/domains") {
                    json!({ "domains": [{ "id": "default", "name": "Default", "enabled": true }] })
                } else if req.url.ends_with("/regions") {
                    json!({ "regions": [{ "id": "RegionOne" }] })
                } else if req.url.ends_with("/users") {
                    json!({ "users": [] })
                } else if req.url.ends_with("/groups") {
                    json!({ "groups": [] })
                } else {
                    json!({})
                };
                Ok(OpenStackHttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: body.to_string(),
                })
            }
        }

        let started_c = Arc::clone(&started_cols);
        let cap_c = Arc::clone(&cap_reached);
        let release_c = Arc::clone(&release);
        let deps = Arc::new(OpenStackCollectorDeps {
            resolve: Arc::new(|_| {
                Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 8, 10))]) })
            }),
            create_transport: Arc::new(move |_, _| {
                Arc::new(GatedOpenStackTransport {
                    started: Arc::clone(&started_c),
                    cap_reached: Arc::clone(&cap_c),
                    release: Arc::clone(&release_c),
                })
            }),
            clock: Arc::new(SystemOpenStackClock),
            memory: Arc::new(OpenStackCollectorMemory::new()),
            scope_version: "test".to_string(),
            max_payload_bytes: Some(OPENSTACK_COLLECTION_MAX_PAYLOAD_BYTES),
            collection_timeout_in_ms: Some(30_000),
            test_timeout_in_ms: Some(30_000),
            request_timeout_in_ms: Some(10_000),
            page_size: None,
            summary_mode_instance_limit: None,
            rolling_bytes_per_collection: None,
        });

        let started_1 = coord
            .poll_openstack_work_once_with_deps(1_000, Arc::clone(&deps))
            .await?;
        assert_eq!(started_1, OPENSTACK_PROBE_COLLECTION_CONCURRENCY);

        tokio::time::timeout(Duration::from_secs(5), async {
            while started_cols.load(Ordering::SeqCst) < OPENSTACK_PROBE_COLLECTION_CONCURRENCY {
                cap_reached.notified().await;
            }
        })
        .await
        .map_err(|_| "timed out waiting for 4 OpenStack collections to start")?;
        assert_eq!(coord.running_openstack_cloud_ids().len(), 4);

        // Second tick while 4 collections run: reports all 4 running IDs and runs urgent test immediately!
        let started_2 = coord
            .poll_openstack_work_once_with_deps(11_000, Arc::clone(&deps))
            .await?;
        assert_eq!(started_2, 1);

        release.notify_waiters();
        coord.wait_for_openstack_tasks().await;
        assert!(coord.running_openstack_cloud_ids().is_empty());

        let running_sent = cp_state.work_running_ids.lock().clone();
        assert_eq!(running_sent.len(), 2);
        assert!(running_sent[0].is_empty());
        assert_eq!(running_sent[1].len(), 4);

        let col_reports = cp_state.collection_reports.lock().clone();
        assert_eq!(col_reports.len(), 4);
        for (enc, body) in &col_reports {
            assert_eq!(
                enc.as_deref(),
                Some("gzip"),
                "OpenStack collection reports must always be gzip-compressed"
            );
            assert_eq!(body["status"], json!("Succeeded"));
            assert!(!serde_json::to_string(body)?.contains("ultra-secret-openstack-cred"));
        }

        let test_reports = cp_state.test_reports.lock().clone();
        assert_eq!(test_reports.len(), 1);
        assert_eq!(
            test_reports[0]["openStackCloudConnectionTestId"],
            json!("os-test-1")
        );
        assert_eq!(test_reports[0]["status"], json!("Succeeded"));
        assert!(!serde_json::to_string(&test_reports[0])?.contains("ultra-secret-os-test-cred"));
        Ok(())
    }

    #[tokio::test]
    async fn openstack_checks_poll_runs_api_and_lifecycle_checks_and_retries_lifecycle_report(
    ) -> TestResult {
        #[derive(Clone, Default)]
        struct ChecksCpState {
            work_calls: Arc<AtomicUsize>,
            lifecycle_report_attempts: Arc<AtomicUsize>,
            reports: Arc<Mutex<Vec<Value>>>,
        }

        let cp_state = ChecksCpState::default();
        let app = Router::new()
            .route(
                "/probe-ingest/probe/openstack/checks/work",
                post(|State(s): State<ChecksCpState>| async move {
                    let call = s.work_calls.fetch_add(1, Ordering::SeqCst);
                    if call > 0 {
                        return Json(json!({ "apiChecks": [], "lifecycleChecks": [] }));
                    }
                    Json(json!({
                        "apiChecks": [{
                            "openStackCloudCheckId": "chk-api-1",
                            "openStackCloudId": "cloud-1",
                            "cloudName": "Prod",
                            "authUrl": "https://keystone.chk.internal:5000/v3",
                            "regions": ["RegionOne"],
                            "endpointInterface": "public",
                            "trustedCertificateFingerprints": [],
                            "settingsVersion": 3,
                            "intervalInMinutes": 1,
                            "credential": {
                                "kind": "applicationCredential",
                                "id": "api-cred",
                                "secret": "ultra-secret-api-chk"
                            }
                        }],
                        "lifecycleChecks": [{
                            "openStackCloudCheckId": "chk-lc-1",
                            "openStackCloudId": "cloud-1",
                            "cloudName": "Prod",
                            "authUrl": "https://keystone.chk.internal:5000/v3",
                            "regions": ["RegionOne"],
                            "endpointInterface": "public",
                            "trustedCertificateFingerprints": [],
                            "settingsVersion": 4,
                            "intervalInMinutes": 30,
                            "checkKey": get_openstack_check_key("chk-lc-1"),
                            "expectedProjectName": "canary",
                            "options": {},
                            "isSweepOnly": true,
                            "credential": {
                                "kind": "applicationCredential",
                                "id": "lc-cred",
                                "secret": "ultra-secret-lc-chk"
                            }
                        }]
                    }))
                }),
            )
            .route(
                "/probe-ingest/probe/openstack/checks/report",
                post(
                    |State(s): State<ChecksCpState>, headers: HeaderMap, body: Bytes| async move {
                        let parsed = decode_json_body(&headers, &body);
                        if parsed["kind"] == json!("lifecycle") {
                            let attempt =
                                s.lifecycle_report_attempts.fetch_add(1, Ordering::SeqCst) + 1;
                            if attempt < 3 {
                                return (
                                    StatusCode::SERVICE_UNAVAILABLE,
                                    Json(json!({ "message": "server restarting" })),
                                )
                                    .into_response();
                            }
                        }
                        s.reports.lock().push(parsed);
                        Json(json!({ "accepted": true })).into_response()
                    },
                ),
            )
            .with_state(cp_state.clone());

        let cp_base = format!("http://{}", serve(app).await?);
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", cp_base.as_str()),
            ("PROBE_ID", "probe-os-checks"),
            ("PROBE_KEY", "probe-os-checks-strong-key-123456"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let client = ProbeApiClient::new(&cfg)?;
        let exec = MonitorExecutor::from_config(&cfg);
        let coord = AgentlessCoordinator::new(
            cfg,
            client,
            exec,
            ProbePendingWorkGate::new(),
            ServerBusyTracker::new(),
        );

        #[derive(Debug)]
        struct MockCheckTransport;

        #[async_trait]
        impl OpenStackTransport for MockCheckTransport {
            async fn send(
                &self,
                req: OpenStackHttpRequest,
            ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
                if req.method == "POST" && req.url.ends_with("/v3/auth/tokens") {
                    let mut headers = BTreeMap::new();
                    headers.insert("x-subject-token".to_string(), vec!["tok-chk".to_string()]);
                    return Ok(OpenStackHttpResponse {
                        status: 201,
                        headers,
                        body: json!({
                            "token": {
                                "expires_at": "2099-01-01T00:00:00Z",
                                "project": { "id": "p-canary", "name": "canary" },
                                "roles": [{ "name": "member" }],
                                "catalog": [
                                    {
                                        "type": "compute",
                                        "name": "nova",
                                        "endpoints": [{
                                            "interface": "public",
                                            "region_id": "RegionOne",
                                            "url": "https://nova.chk.internal:8774/v2.1"
                                        }]
                                    },
                                    {
                                        "type": "network",
                                        "name": "neutron",
                                        "endpoints": [{
                                            "interface": "public",
                                            "region_id": "RegionOne",
                                            "url": "https://neutron.chk.internal:9696"
                                        }]
                                    },
                                    {
                                        "type": "volumev3",
                                        "name": "cinder",
                                        "endpoints": [{
                                            "interface": "public",
                                            "region_id": "RegionOne",
                                            "url": "https://cinder.chk.internal:8776/v3/p-canary"
                                        }]
                                    }
                                ]
                            }
                        })
                        .to_string(),
                    });
                }
                if req.url.contains("/projects") || req.url.contains("/os-hypervisors") {
                    return Ok(OpenStackHttpResponse {
                        status: 403,
                        headers: BTreeMap::new(),
                        body: String::new(),
                    });
                }
                let body = if req.url.contains("/servers") {
                    json!({ "servers": [] })
                } else if req.url.contains("/volumes") {
                    json!({ "volumes": [] })
                } else if req.url.contains("/floatingips") {
                    json!({ "floatingips": [] })
                } else if req.url.contains("/security-groups") {
                    json!({ "security_groups": [] })
                } else if req.url.contains("/agents") {
                    json!({ "agents": [] })
                } else if req.url.contains("/limits") {
                    json!({ "limits": {} })
                } else {
                    json!({})
                };
                Ok(OpenStackHttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: body.to_string(),
                })
            }
        }

        let deps = Arc::new(OpenStackCheckDeps {
            resolve: Arc::new(|_| {
                Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 8, 20))]) })
            }),
            create_transport: Arc::new(|_, _, _| Arc::new(MockCheckTransport)),
            clock: Arc::new(SystemOpenStackClock),
            ping: Arc::new(|_, _| Box::pin(async { false })),
            random_hex: Arc::new(|_| "abc123".to_string()),
            random_uuid: Arc::new(|| "4e3e0ec6-2938-40b1-8504-09eb1d4b0dee".to_string()),
            backoff: Arc::new(OpenStackBackoffMemory::default()),
            user_agent: "test".to_string(),
            report_retry_delay: Duration::ZERO,
        });

        let started = coord
            .poll_openstack_checks_once_with_deps(1_000, deps)
            .await?;
        assert_eq!(started, 2);
        coord.wait_for_openstack_check_tasks().await;
        assert!(coord.running_openstack_api_check_ids().is_empty());
        assert!(coord.running_openstack_lifecycle_check_ids().is_empty());

        assert_eq!(
            cp_state.lifecycle_report_attempts.load(Ordering::SeqCst),
            3,
            "lifecycle report must retry across transient 503s until accepted"
        );
        let reports = cp_state.reports.lock().clone();
        assert_eq!(reports.len(), 2);

        let api_rep = reports
            .iter()
            .find(|r| r["kind"] == json!("api"))
            .ok_or("missing API check report")?;
        assert_eq!(api_rep["openStackCloudCheckId"], json!("chk-api-1"));
        assert_eq!(api_rep["api"]["token"]["status"], json!("Passed"));
        assert!(!serde_json::to_string(api_rep)?.contains("ultra-secret-api-chk"));

        let lc_rep = reports
            .iter()
            .find(|r| r["kind"] == json!("lifecycle"))
            .ok_or("missing lifecycle check report")?;
        assert_eq!(lc_rep["openStackCloudCheckId"], json!("chk-lc-1"));
        assert_eq!(lc_rep["lifecycle"][0]["status"], json!("Swept"));
        assert!(!serde_json::to_string(lc_rep)?.contains("ultra-secret-lc-chk"));
        Ok(())
    }
}
