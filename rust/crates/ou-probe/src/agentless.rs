//! Agentless and auxiliary probe pollers covering the full Node probe polling contract:
//! - SNMP trap receiver sync (`POST /probe/snmp-trap/receiver`)
//! - Packet capture capability reporting & work (`POST /probe/packet-capture/{capability,list,response/ingest}`)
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
use crate::discovery::{
    execute_and_report_discovery_scan, expand_scan_targets_bounded, DiscoveryRunOverrides,
};
use crate::interface_addresses::{is_valid_capture_interface_name, list_capture_interfaces};
use crate::monitors::MonitorExecutor;
use crate::pending_work::{ProbePendingWorkFeature, ProbePendingWorkGate};
use crate::server_busy::{
    ServerBusyTracker, WORK_DATA_OBSERVABILITY, WORK_DATA_SECURITY, WORK_DISCOVERY_SCANS,
    WORK_HOST, WORK_OPENSTACK, WORK_OPENSTACK_CHECKS, WORK_PACKET_CAPTURES, WORK_STORAGE_ARRAY,
    WORK_VMWARE, WORK_XCP_NG,
};
use base64::Engine as _;
use chrono::{SecondsFormat, Utc};
use futures::stream::{self, StreamExt};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{Connection as _, PgConnection, Row as _};
use std::collections::{BTreeMap, BTreeSet};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt as _;
use tokio::sync::oneshot;

/// Maximum concurrent packet captures allowed on one probe (`PACKET_CAPTURE_PROBE_CONCURRENCY`).
pub const PACKET_CAPTURE_PROBE_CONCURRENCY: usize = 2;

/// Reserved probe setting prefixes that Data Security / Data Observability jobs may never read.
const RESERVED_PROBE_ENV_PREFIXES: [&str; 6] = [
    "PROBE_",
    "ONEUPTIME_",
    "REGISTER_PROBE_",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NODE_",
];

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
    running_packet_captures: Arc<Mutex<BTreeMap<String, oneshot::Sender<()>>>>,
    running_host_ids: Arc<Mutex<BTreeSet<String>>>,
    running_vmware_ids: Arc<Mutex<BTreeSet<String>>>,
    running_xcp_ng_ids: Arc<Mutex<BTreeSet<String>>>,
    running_storage_array_ids: Arc<Mutex<BTreeSet<String>>>,
    running_openstack_ids: Arc<Mutex<BTreeSet<String>>>,
    running_openstack_api_checks: Arc<Mutex<BTreeSet<String>>>,
    running_openstack_lifecycle_checks: Arc<Mutex<BTreeSet<String>>>,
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
        Self {
            config,
            client,
            executor,
            pending_work,
            server_busy,
            running_discovery_scans: Arc::default(),
            running_packet_captures: Arc::default(),
            running_host_ids: Arc::default(),
            running_vmware_ids: Arc::default(),
            running_xcp_ng_ids: Arc::default(),
            running_storage_array_ids: Arc::default(),
            running_openstack_ids: Arc::default(),
            running_openstack_api_checks: Arc::default(),
            running_openstack_lifecycle_checks: Arc::default(),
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

    /// Reports packet capture capability (`POST /probe/packet-capture/capability`).
    pub async fn report_packet_capture_capability_once(&self) -> Result<Value, ProbeClientError> {
        let limits = json!({
            "maxDurationInSeconds": self.config.packet_capture_max_duration_seconds,
            "maxFileSizeInMb": self.config.packet_capture_max_file_size_mb,
            "maxConcurrentCaptures": PACKET_CAPTURE_PROBE_CONCURRENCY,
        });
        let capability = if !self.config.packet_capture_enabled {
            json!({
                "isEnabled": false,
                "isToolAvailable": false,
                "interfaces": [],
                "limits": limits,
            })
        } else {
            let tool_version = detect_tcpdump_version().await;
            let interfaces: Vec<Value> = list_capture_interfaces()
                .await
                .into_iter()
                .map(|iface| {
                    let mut obj = json!({
                        "name": iface.name,
                        "addresses": iface.addresses,
                    });
                    if let Some(is_up) = iface.is_up {
                        obj["isUp"] = Value::Bool(is_up);
                    }
                    if let Some(is_loopback) = iface.is_loopback {
                        obj["isLoopback"] = Value::Bool(is_loopback);
                    }
                    obj
                })
                .collect();
            let mut obj = json!({
                "isEnabled": true,
                "isToolAvailable": tool_version.is_some(),
                "interfaces": interfaces,
                "limits": limits,
            });
            if let Some(ver) = tool_version {
                obj["toolVersion"] = Value::String(ver);
            }
            obj
        };
        self.client
            .report_packet_capture_capability(capability)
            .await
    }

    /// Polls `POST /probe/packet-capture/list`, honors `stopPacketCaptureIds`, and executes
    /// claimed packet captures when `PROBE_PACKET_CAPTURE_ENABLED=true`.
    pub async fn poll_packet_captures_once(&self, now_ms: u64) -> Result<usize, ProbeClientError> {
        if !self.config.packet_capture_enabled {
            return Ok(0);
        }
        let running_ids: Vec<String> = self
            .running_packet_captures
            .lock()
            .keys()
            .cloned()
            .collect();
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::PacketCaptures,
            !running_ids.is_empty(),
            None,
            now_ms,
        ) {
            return Ok(0);
        }
        if self.server_busy.is_backing_off(WORK_PACKET_CAPTURES) {
            return Ok(0);
        }
        self.pending_work
            .mark_polled(ProbePendingWorkFeature::PacketCaptures, now_ms);

        let limit = PACKET_CAPTURE_PROBE_CONCURRENCY.saturating_sub(running_ids.len());
        let body = match self.client.fetch_packet_captures(limit, &running_ids).await {
            Ok(b) => b,
            Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                self.server_busy.note(WORK_PACKET_CAPTURES, &err);
                return Ok(0);
            }
            Err(err) => return Err(err),
        };

        // Stop captures cancelled from the dashboard.
        if let Some(stops) = body.get("stopPacketCaptureIds").and_then(Value::as_array) {
            let mut guard = self.running_packet_captures.lock();
            for stop_id in stops.iter().filter_map(Value::as_str) {
                if let Some(tx) = guard.remove(stop_id) {
                    let _ = tx.send(());
                }
            }
        }

        let jobs = body
            .get("packetCaptures")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let count = jobs.len();
        for job in jobs {
            let Some(job_id) = job
                .get("id")
                .and_then(Value::as_str)
                .map(ToString::to_string)
            else {
                continue;
            };
            let (stop_tx, stop_rx) = oneshot::channel();
            let slot_state = {
                let mut guard = self.running_packet_captures.lock();
                if guard.len() >= PACKET_CAPTURE_PROBE_CONCURRENCY {
                    0u8
                } else if guard.contains_key(&job_id) {
                    1u8
                } else {
                    guard.insert(job_id.clone(), stop_tx);
                    2u8
                }
            };
            if slot_state == 0 {
                if let Err(err) = self
                    .client
                    .ingest_packet_capture_result(json!({
                        "packetCaptureId": job_id,
                        "status": "Failed",
                        "statusMessage": format!("The probe is already running {PACKET_CAPTURE_PROBE_CONCURRENCY} captures."),
                    }))
                    .await
                {
                    tracing::warn!(packet_capture_id = %job_id, error = %err, "failed to report packet capture concurrency refusal");
                }
                continue;
            }
            if slot_state == 1 {
                continue;
            }

            let report = run_packet_capture_job(&job, &self.config, stop_rx).await;
            self.running_packet_captures.lock().remove(&job_id);
            if let Err(err) = self.client.ingest_packet_capture_result(report).await {
                tracing::warn!(packet_capture_id = %job_id, error = %err, "failed to report packet capture");
            }
        }
        Ok(count)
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

    /// Polls `POST /probe/host/work` and executes host collections and connection tests.
    pub async fn poll_host_work_once(&self, now_ms: u64) -> Result<usize, ProbeClientError> {
        if !self.is_agentless_allowed() {
            return Ok(0);
        }
        let running: Vec<String> = self.running_host_ids.lock().iter().cloned().collect();
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::HostCollection,
            !running.is_empty(),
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

        let collections = extract_array(&body, "collections");
        let tests = extract_array(&body, "tests");
        let total = collections.len() + tests.len();

        for job in collections {
            let Some(host_id) = extract_string_id(&job, &["hostId", "id"]) else {
                continue;
            };
            if !self.running_host_ids.lock().insert(host_id.clone()) {
                continue;
            }
            let report = execute_host_collection(&job, &host_id);
            self.running_host_ids.lock().remove(&host_id);
            if let Err(err) = self.client.ingest_host_collection(report).await {
                tracing::warn!(host_id, error = %err, "failed to report host collection");
            }
        }
        for job in tests {
            let Some(test_id) = extract_string_id(&job, &["hostConnectionTestId", "id"]) else {
                continue;
            };
            let report = execute_host_test(&job, &test_id);
            if let Err(err) = self.client.ingest_host_test(report).await {
                tracing::warn!(test_id, error = %err, "failed to report host test");
            }
        }
        Ok(total)
    }

    /// Polls `POST /probe/data-observability/work`, validates environment variable names,
    /// collects catalog table health read-only, and posts to `POST /probe/data-observability/result`.
    pub async fn poll_data_observability_once(
        &self,
        now_ms: u64,
        env_lookup: &(dyn Fn(&str) -> Option<String> + Send + Sync),
    ) -> Result<usize, ProbeClientError> {
        if !self.is_agentless_allowed() {
            return Ok(0);
        }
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
        let count = stores.len();
        for store in stores {
            let report = collect_data_observability_store(&store, env_lookup).await;
            if let Err(err) = self.client.ingest_data_observability_result(report).await {
                tracing::warn!(error = %err, "failed to report data observability result");
            }
        }
        Ok(count)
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
        let count = stores.len();
        for store in stores {
            let report = scan_data_security_store(&store, env_lookup);
            if let Err(err) = self.client.ingest_data_security_result(report).await {
                tracing::warn!(error = %err, "failed to report data security result");
            }
        }
        Ok(count)
    }

    /// Polls `POST /probe/vmware/work` and reports collections and connection tests.
    pub async fn poll_vmware_work_once(&self, now_ms: u64) -> Result<usize, ProbeClientError> {
        if !self.is_agentless_allowed() {
            return Ok(0);
        }
        let running: Vec<String> = self.running_vmware_ids.lock().iter().cloned().collect();
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::VMware,
            !running.is_empty(),
            None,
            now_ms,
        ) {
            return Ok(0);
        }
        if self.server_busy.is_backing_off(WORK_VMWARE) {
            return Ok(0);
        }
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
        let collections = extract_array(&body, "collections");
        let tests = extract_array(&body, "tests");
        let total = collections.len() + tests.len();

        for job in collections {
            let Some(id) = extract_string_id(&job, &["vmwareVCenterId", "id"]) else {
                continue;
            };
            if !self.running_vmware_ids.lock().insert(id.clone()) {
                continue;
            }
            let report = unsupported_platform_collection(
                &job,
                "vmwareVCenterId",
                &id,
                "Internal",
                "VMware vCenter collection is not yet supported by the Rust probe.",
            );
            self.running_vmware_ids.lock().remove(&id);
            if let Err(err) = self.client.ingest_vmware_collection(report).await {
                tracing::warn!(vmware_vcenter_id = %id, error = %err, "failed to report VMware collection");
            }
        }
        for job in tests {
            let Some(id) = extract_string_id(&job, &["vmwareConnectionTestId", "id"]) else {
                continue;
            };
            let report = unsupported_platform_test(
                "vmwareConnectionTestId",
                &id,
                "Internal",
                "VMware vCenter connection testing is not yet supported by the Rust probe.",
            );
            if let Err(err) = self.client.ingest_vmware_test(report).await {
                tracing::warn!(vmware_test_id = %id, error = %err, "failed to report VMware test");
            }
        }
        Ok(total)
    }

    /// Polls `POST /probe/xcp-ng/work` and reports collections and connection tests.
    pub async fn poll_xcp_ng_work_once(&self, now_ms: u64) -> Result<usize, ProbeClientError> {
        if !self.is_agentless_allowed() {
            return Ok(0);
        }
        let running: Vec<String> = self.running_xcp_ng_ids.lock().iter().cloned().collect();
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::XcpNg,
            !running.is_empty(),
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
        let collections = extract_array(&body, "collections");
        let tests = extract_array(&body, "tests");
        let total = collections.len() + tests.len();

        for job in collections {
            let Some(id) = extract_string_id(&job, &["xcpNgConnectionId", "id"]) else {
                continue;
            };
            if !self.running_xcp_ng_ids.lock().insert(id.clone()) {
                continue;
            }
            let report = unsupported_platform_collection(
                &job,
                "xcpNgConnectionId",
                &id,
                "Internal",
                "XCP-ng collection is not yet supported by the Rust probe.",
            );
            self.running_xcp_ng_ids.lock().remove(&id);
            if let Err(err) = self.client.ingest_xcp_ng_collection(report).await {
                tracing::warn!(xcp_ng_connection_id = %id, error = %err, "failed to report XCP-ng collection");
            }
        }
        for job in tests {
            let Some(id) = extract_string_id(&job, &["xcpNgConnectionTestId", "id"]) else {
                continue;
            };
            let report = unsupported_platform_test(
                "xcpNgConnectionTestId",
                &id,
                "Internal",
                "XCP-ng connection testing is not yet supported by the Rust probe.",
            );
            if let Err(err) = self.client.ingest_xcp_ng_test(report).await {
                tracing::warn!(xcp_ng_test_id = %id, error = %err, "failed to report XCP-ng test");
            }
        }
        Ok(total)
    }

    /// Polls `POST /probe/storage-array/work` and reports collections and connection tests.
    pub async fn poll_storage_array_work_once(
        &self,
        now_ms: u64,
    ) -> Result<usize, ProbeClientError> {
        if !self.is_agentless_allowed() {
            return Ok(0);
        }
        let running: Vec<String> = self
            .running_storage_array_ids
            .lock()
            .iter()
            .cloned()
            .collect();
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::StorageArray,
            !running.is_empty(),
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
        let collections = extract_array(&body, "collections");
        let tests = extract_array(&body, "tests");
        let total = collections.len() + tests.len();

        for job in collections {
            let Some(id) = extract_string_id(&job, &["storageArrayConnectionId", "id"]) else {
                continue;
            };
            if !self.running_storage_array_ids.lock().insert(id.clone()) {
                continue;
            }
            let report = unsupported_platform_collection(
                &job,
                "storageArrayConnectionId",
                &id,
                "PlatformNotSupported",
                "Storage array collection is not yet supported by the Rust probe.",
            );
            self.running_storage_array_ids.lock().remove(&id);
            if let Err(err) = self.client.ingest_storage_array_collection(report).await {
                tracing::warn!(storage_array_connection_id = %id, error = %err, "failed to report storage array collection");
            }
        }
        for job in tests {
            let Some(id) = extract_string_id(&job, &["storageArrayConnectionTestId", "id"]) else {
                continue;
            };
            let report = unsupported_platform_test(
                "storageArrayConnectionTestId",
                &id,
                "PlatformNotSupported",
                "Storage array connection testing is not yet supported by the Rust probe.",
            );
            if let Err(err) = self.client.ingest_storage_array_test(report).await {
                tracing::warn!(storage_array_test_id = %id, error = %err, "failed to report storage array test");
            }
        }
        Ok(total)
    }

    /// Polls `POST /probe/openstack/work` and reports cloud collections and connection tests.
    pub async fn poll_openstack_work_once(&self, now_ms: u64) -> Result<usize, ProbeClientError> {
        if !self.is_agentless_allowed() {
            return Ok(0);
        }
        let running: Vec<String> = self.running_openstack_ids.lock().iter().cloned().collect();
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::OpenStackWork,
            !running.is_empty(),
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
        let collections = extract_array(&body, "collections");
        let tests = extract_array(&body, "tests");
        let total = collections.len() + tests.len();

        for job in collections {
            let Some(id) = extract_string_id(&job, &["openStackCloudId", "id"]) else {
                continue;
            };
            if !self.running_openstack_ids.lock().insert(id.clone()) {
                continue;
            }
            let report = unsupported_platform_collection(
                &job,
                "openStackCloudId",
                &id,
                "Internal",
                "OpenStack cloud collection is not yet supported by the Rust probe.",
            );
            self.running_openstack_ids.lock().remove(&id);
            if let Err(err) = self.client.ingest_openstack_collection(report).await {
                tracing::warn!(openstack_cloud_id = %id, error = %err, "failed to report OpenStack collection");
            }
        }
        for job in tests {
            let Some(id) = extract_string_id(&job, &["openStackConnectionTestId", "id"]) else {
                continue;
            };
            let report = unsupported_platform_test(
                "openStackConnectionTestId",
                &id,
                "Internal",
                "OpenStack connection testing is not yet supported by the Rust probe.",
            );
            if let Err(err) = self.client.ingest_openstack_test(report).await {
                tracing::warn!(openstack_test_id = %id, error = %err, "failed to report OpenStack test");
            }
        }
        Ok(total)
    }

    /// Polls `POST /probe/openstack/checks/work` and reports API & lifecycle check results.
    pub async fn poll_openstack_checks_once(&self, now_ms: u64) -> Result<usize, ProbeClientError> {
        if !self.is_agentless_allowed() {
            return Ok(0);
        }
        let running_api: Vec<String> = self
            .running_openstack_api_checks
            .lock()
            .iter()
            .cloned()
            .collect();
        let running_lc: Vec<String> = self
            .running_openstack_lifecycle_checks
            .lock()
            .iter()
            .cloned()
            .collect();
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
        let api_checks = extract_array(&body, "apiChecks");
        let lifecycle_checks = extract_array(&body, "lifecycleChecks");
        let total = api_checks.len() + lifecycle_checks.len();

        for job in api_checks {
            let Some(id) = extract_string_id(&job, &["openStackCloudId", "id"]) else {
                continue;
            };
            if !self.running_openstack_api_checks.lock().insert(id.clone()) {
                continue;
            }
            let report = run_openstack_api_check(&job, &id);
            self.running_openstack_api_checks.lock().remove(&id);
            if let Err(err) = self.client.ingest_openstack_checks_report(report).await {
                tracing::warn!(openstack_cloud_id = %id, error = %err, "failed to report OpenStack API check");
            }
        }
        for job in lifecycle_checks {
            let Some(id) = extract_string_id(&job, &["openStackCloudId", "id"]) else {
                continue;
            };
            if !self
                .running_openstack_lifecycle_checks
                .lock()
                .insert(id.clone())
            {
                continue;
            }
            let report = run_openstack_lifecycle_check(&job, &id);
            self.running_openstack_lifecycle_checks.lock().remove(&id);
            if let Err(err) = self.client.ingest_openstack_checks_report(report).await {
                tracing::warn!(openstack_cloud_id = %id, error = %err, "failed to report OpenStack lifecycle check");
            }
        }
        Ok(total)
    }
}

/// Validates a Data Security / Data Observability connection environment variable name
/// (uppercase shell variable, never matching reserved probe settings).
pub fn is_valid_probe_connection_variable(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return false;
    }
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_uppercase() || first == '_') {
        return false;
    }
    if !chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_') {
        return false;
    }
    !RESERVED_PROBE_ENV_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}

/// Expands an IPv4 CIDR block, octet range, IP range, or single IP into a bounded host list
/// (max `max_hosts`), delegating to [`crate::discovery::expand_scan_targets_bounded`].
pub fn expand_scan_targets(raw: &str, max_hosts: usize) -> Vec<String> {
    expand_scan_targets_bounded(raw, max_hosts)
}

async fn detect_tcpdump_version() -> Option<String> {
    let out = tokio::time::timeout(
        Duration::from_secs(3),
        tokio::process::Command::new("tcpdump")
            .arg("--version")
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(ToString::to_string)
}

const PCAP_GLOBAL_HEADER_LEN: usize = 24;
const PCAP_RECORD_HEADER_LEN: usize = 16;
const MAX_TCPDUMP_STDERR_BYTES: usize = 8192;

/// Parses a standard libpcap buffer, counting whole packets and trimming cleanly
/// at the last whole packet under `max_bytes` so the resulting file opens in Wireshark.
/// Returns `None` if `bytes` does not begin with a recognized 24-byte libpcap header.
fn trim_pcap_to_whole_packets(bytes: &[u8], max_bytes: usize) -> Option<(&[u8], usize, bool)> {
    if bytes.len() < PCAP_GLOBAL_HEADER_LEN {
        return None;
    }
    let magic = [bytes[0], bytes[1], bytes[2], bytes[3]];
    let little_endian = match magic {
        [0xd4, 0xc3, 0xb2, 0xa1] | [0x4d, 0x3c, 0xb2, 0xa1] => true,
        [0xa1, 0xb2, 0xc3, 0xd4] | [0xa1, 0xb2, 0x3c, 0x4d] => false,
        _ => return None,
    };

    let limit = max_bytes.max(PCAP_GLOBAL_HEADER_LEN).min(bytes.len());
    let mut offset = PCAP_GLOBAL_HEADER_LEN;
    let mut packet_count = 0usize;
    let mut hit_size_limit = false;

    while offset + PCAP_RECORD_HEADER_LEN <= bytes.len() {
        let len_bytes = [
            bytes[offset + 8],
            bytes[offset + 9],
            bytes[offset + 10],
            bytes[offset + 11],
        ];
        let incl_len = if little_endian {
            u32::from_le_bytes(len_bytes) as usize
        } else {
            u32::from_be_bytes(len_bytes) as usize
        };
        let Some(next_offset) = offset
            .checked_add(PCAP_RECORD_HEADER_LEN)
            .and_then(|n| n.checked_add(incl_len))
        else {
            break;
        };
        if next_offset > bytes.len() {
            break;
        }
        if next_offset > limit {
            hit_size_limit = true;
            break;
        }
        offset = next_offset;
        packet_count += 1;
    }

    if bytes.len() > limit {
        hit_size_limit = true;
    }

    Some((&bytes[..offset], packet_count, hit_size_limit))
}

async fn run_packet_capture_job(
    job: &Value,
    config: &ProbeConfig,
    stop_rx: oneshot::Receiver<()>,
) -> Value {
    run_packet_capture_with_program("tcpdump", job, config, stop_rx).await
}

async fn run_packet_capture_with_program(
    program: &str,
    job: &Value,
    config: &ProbeConfig,
    stop_rx: oneshot::Receiver<()>,
) -> Value {
    let id = job
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let iface = job
        .get("interfaceName")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if !is_valid_capture_interface_name(iface) {
        return json!({
            "packetCaptureId": id,
            "status": "Failed",
            "statusMessage": "Invalid capture interface name.",
        });
    }
    let duration_secs = job
        .get("maxDurationInSeconds")
        .or_else(|| job.get("durationInSeconds"))
        .and_then(Value::as_u64)
        .unwrap_or(30)
        .clamp(
            1,
            u64::from(config.packet_capture_max_duration_seconds).max(1),
        );
    let probe_max_bytes = u64::from(config.packet_capture_max_file_size_mb).max(1) * 1024 * 1024;
    let max_bytes = job
        .get("maxFileSizeInBytes")
        .and_then(Value::as_u64)
        .map(|requested| requested.clamp(1, probe_max_bytes))
        .unwrap_or(probe_max_bytes);
    let max_packets = job
        .get("maxPackets")
        .and_then(Value::as_u64)
        .filter(|&n| n > 0);

    let tmp_path =
        std::env::temp_dir().join(format!("ou-pcap-{}-{}.pcap", id, uuid::Uuid::new_v4()));
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(["-U", "-s", "262144", "-i", iface, "-w"])
        .arg(&tmp_path)
        .args(["-G", &duration_secs.to_string(), "-W", "1"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(limit) = max_packets {
        cmd.args(["-c", &limit.to_string()]);
    }
    if let Some(bpf) = job
        .get("bpfFilter")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cmd.arg("--").arg(bpf);
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            return json!({
                "packetCaptureId": id,
                "status": "Failed",
                "statusMessage": format!("Could not start {program}: {err}"),
            });
        }
    };

    let stderr_handle = child.stderr.take().map(|pipe| {
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let mut limited = pipe.take(MAX_TCPDUMP_STDERR_BYTES as u64);
            let _ = limited.read_to_end(&mut buf).await;
            String::from_utf8_lossy(&buf).trim().to_string()
        })
    });

    enum CaptureExit {
        StoppedFromDashboard,
        CleanExit,
        NonZeroExit(Option<i32>),
        WaitError(String),
        TimedOut,
    }

    let exit_outcome = tokio::select! {
        _ = stop_rx => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            CaptureExit::StoppedFromDashboard
        }
        status = tokio::time::timeout(Duration::from_secs(duration_secs + 5), child.wait()) => {
            match status {
                Ok(Ok(exit)) if exit.success() => CaptureExit::CleanExit,
                Ok(Ok(exit)) => CaptureExit::NonZeroExit(exit.code()),
                Ok(Err(err)) => {
                    let _ = child.kill().await;
                    CaptureExit::WaitError(err.to_string())
                }
                Err(_) => {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    CaptureExit::TimedOut
                }
            }
        }
    };

    let stderr_text = match stderr_handle {
        Some(handle) => handle.await.unwrap_or_default(),
        None => String::new(),
    };
    let read_res = tokio::fs::read(&tmp_path).await;
    let _ = tokio::fs::remove_file(&tmp_path).await;

    let bytes = match read_res {
        Ok(b) => b,
        Err(err) => {
            let detail = if !stderr_text.is_empty() {
                stderr_text
            } else {
                format!("Packet capture produced no readable capture file: {err}")
            };
            return json!({
                "packetCaptureId": id,
                "status": "Failed",
                "statusMessage": detail,
            });
        }
    };

    // Non-zero tcpdump exit or OS wait error must report Failed unless we were explicitly stopped.
    match &exit_outcome {
        CaptureExit::NonZeroExit(code) => {
            let detail = if !stderr_text.is_empty() {
                stderr_text
            } else if let Some(c) = code {
                format!("{program} failed with exit code {c}.")
            } else {
                format!("{program} terminated unexpectedly.")
            };
            return json!({
                "packetCaptureId": id,
                "status": "Failed",
                "statusMessage": detail,
            });
        }
        CaptureExit::WaitError(err) => {
            let detail = if !stderr_text.is_empty() {
                stderr_text
            } else {
                format!("Packet capture process error: {err}")
            };
            return json!({
                "packetCaptureId": id,
                "status": "Failed",
                "statusMessage": detail,
            });
        }
        CaptureExit::StoppedFromDashboard | CaptureExit::CleanExit | CaptureExit::TimedOut => {}
    }

    let max_bytes_usize = usize::try_from(max_bytes).unwrap_or(usize::MAX);
    let Some((pcap_slice, packet_count, hit_size_limit)) =
        trim_pcap_to_whole_packets(&bytes, max_bytes_usize)
    else {
        let detail = if !stderr_text.is_empty() {
            stderr_text
        } else {
            "Packet capture produced no valid pcap file.".to_string()
        };
        return json!({
            "packetCaptureId": id,
            "status": "Failed",
            "statusMessage": detail,
        });
    };

    let end_reason = match exit_outcome {
        CaptureExit::StoppedFromDashboard => "StoppedFromDashboard",
        _ if hit_size_limit => "FileSizeLimitReached",
        _ if max_packets.is_some_and(|limit| packet_count as u64 >= limit) => "PacketLimitReached",
        CaptureExit::CleanExit | CaptureExit::TimedOut => "DurationReached",
        CaptureExit::NonZeroExit(_) | CaptureExit::WaitError(_) => "CaptureToolStopped",
    };

    json!({
        "packetCaptureId": id,
        "status": "Completed",
        "endReason": end_reason,
        "packetCount": packet_count,
        "fileSizeInBytes": pcap_slice.len(),
        "pcapBase64": base64::engine::general_purpose::STANDARD.encode(pcap_slice),
    })
}

fn execute_host_collection(job: &Value, host_id: &str) -> Value {
    let start = Instant::now();
    let settings_version = job.get("settingsVersion").cloned().unwrap_or(json!(1));
    let protocol = job
        .get("protocol")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("configured protocol");

    // Agentless host collectors (SSH, WinRM, Redfish, SNMP) are tracked in #14256-#14263.
    // Never mark a host healthy or collected when no metrics were actually collected (#14427).
    json!({
        "hostId": host_id,
        "settingsVersion": settings_version,
        "succeeded": false,
        "collectionStatus": "Failed",
        "collectedAt": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        "durationMs": start.elapsed().as_millis() as u64,
        "resourceMetrics": [],
        "errorCode": "ProtocolError",
        "errorMessage": format!(
            "Agentless host collection over {protocol} is not yet supported by the Rust probe."
        ),
    })
}

fn execute_host_test(job: &Value, test_id: &str) -> Value {
    let start = Instant::now();
    let protocol = job
        .get("protocol")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("configured protocol");

    json!({
        "hostConnectionTestId": test_id,
        "succeeded": false,
        "status": "Failed",
        "durationMs": start.elapsed().as_millis() as u64,
        "errorCode": "ProtocolError",
        "errorMessage": format!(
            "Agentless host connection testing over {protocol} is not yet supported by the Rust probe."
        ),
    })
}

fn extract_probe_connection_variable(store: &Value) -> &str {
    store
        .get("probeConnectionVariable")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            store
                .get("connectionEnvironmentVariable")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            store
                .get("connectionEnvVar")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default()
}

async fn collect_data_observability_store(
    store: &Value,
    env_lookup: &(dyn Fn(&str) -> Option<String> + Send + Sync),
) -> Value {
    let store_id = extract_string_id(store, &["dataStoreId", "storeId", "id"]).unwrap_or_default();
    let var_name = extract_probe_connection_variable(store);

    if !is_valid_probe_connection_variable(var_name) {
        return json!({
            "dataStoreId": store_id,
            "succeeded": false,
            "error": format!("Refused invalid or reserved connection environment variable '{var_name}'."),
            "tables": [],
            "collectedAt": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        });
    }
    let Some(conn_str) = env_lookup(var_name).filter(|s| !s.trim().is_empty()) else {
        return json!({
            "dataStoreId": store_id,
            "succeeded": false,
            "error": format!("Environment variable '{var_name}' is not set on this probe."),
            "tables": [],
            "collectedAt": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        });
    };

    if conn_str.starts_with("postgres://") || conn_str.starts_with("postgresql://") {
        match collect_postgres_table_health(&conn_str).await {
            Ok(tables) => {
                return json!({
                    "dataStoreId": store_id,
                    "succeeded": true,
                    "tables": tables,
                    "collectedAt": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
                });
            }
            Err(err) => {
                return json!({
                    "dataStoreId": store_id,
                    "succeeded": false,
                    "error": sanitize_conn_error(&err, &conn_str),
                    "tables": [],
                    "collectedAt": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
                });
            }
        }
    }

    json!({
        "dataStoreId": store_id,
        "succeeded": false,
        "error": "Table health collection for this database engine is not yet supported by the Rust probe.",
        "tables": [],
        "collectedAt": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
    })
}

async fn collect_postgres_table_health(conn_str: &str) -> Result<Vec<Value>, String> {
    let mut conn = tokio::time::timeout(Duration::from_secs(10), PgConnection::connect(conn_str))
        .await
        .map_err(|_| "Timed out connecting to PostgreSQL".to_string())?
        .map_err(|e| e.to_string())?;

    let rows = sqlx::query(
        "SELECT schemaname, relname, COALESCE(n_live_tup, 0) AS row_count, \
         pg_total_relation_size(relid) AS total_bytes \
         FROM pg_stat_user_tables ORDER BY schemaname, relname LIMIT 500",
    )
    .fetch_all(&mut conn)
    .await
    .map_err(|e| e.to_string())?;

    let mut tables = Vec::with_capacity(rows.len());
    for row in rows {
        let schema: String = row.try_get("schemaname").unwrap_or_default();
        let name: String = row.try_get("relname").unwrap_or_default();
        let row_count: i64 = row.try_get("row_count").unwrap_or(0);
        let total_bytes: i64 = row.try_get("total_bytes").unwrap_or(0);
        tables.push(json!({
            "schemaName": schema,
            "tableName": name,
            "rowCount": row_count,
            "sizeInBytes": total_bytes,
        }));
    }
    Ok(tables)
}

fn scan_data_security_store(
    store: &Value,
    env_lookup: &(dyn Fn(&str) -> Option<String> + Send + Sync),
) -> Value {
    let store_id = extract_string_id(store, &["dataStoreId", "storeId", "id"]).unwrap_or_default();
    let var_name = extract_probe_connection_variable(store);

    if !is_valid_probe_connection_variable(var_name) {
        return json!({
            "dataStoreId": store_id,
            "succeeded": false,
            "error": format!("Refused invalid or reserved connection environment variable '{var_name}'."),
            "findings": [],
            "scannedAt": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        });
    }
    let Some(_conn_str) = env_lookup(var_name).filter(|s| !s.trim().is_empty()) else {
        return json!({
            "dataStoreId": store_id,
            "succeeded": false,
            "error": format!("Environment variable '{var_name}' is not set on this probe."),
            "findings": [],
            "scannedAt": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        });
    };

    // Content sampling and search-store scanning are not yet implemented in the Rust probe (#14427).
    // Never mark a scan Completed based on column-name heuristics or an unauthenticated HTTP GET.
    json!({
        "dataStoreId": store_id,
        "succeeded": false,
        "error": "Data security content scanning is not yet supported by the Rust probe.",
        "findings": [],
        "scannedAt": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
    })
}

fn sanitize_conn_error(error: &str, conn_str: &str) -> String {
    error.replace(conn_str, "[REDACTED_CONNECTION]")
}

fn unsupported_platform_collection(
    job: &Value,
    id_field: &str,
    id_value: &str,
    error_code: &'static str,
    error_message: &'static str,
) -> Value {
    let start = Instant::now();
    let settings_version = job.get("settingsVersion").cloned().unwrap_or(json!(1));
    json!({
        id_field: id_value,
        "settingsVersion": settings_version,
        "succeeded": false,
        "collectionStatus": "Failed",
        "collectedAt": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        "durationMs": start.elapsed().as_millis() as u64,
        "resourceMetrics": [],
        "errorCode": error_code,
        "errorMessage": error_message,
    })
}

fn unsupported_platform_test(
    id_field: &str,
    id_value: &str,
    error_code: &'static str,
    error_message: &'static str,
) -> Value {
    let start = Instant::now();
    json!({
        id_field: id_value,
        "succeeded": false,
        "status": "Failed",
        "durationMs": start.elapsed().as_millis() as u64,
        "errorCode": error_code,
        "errorMessage": error_message,
    })
}

fn run_openstack_api_check(_job: &Value, cloud_id: &str) -> Value {
    let start = Instant::now();
    json!({
        "kind": "api",
        "openStackCloudId": cloud_id,
        "succeeded": false,
        "durationMs": start.elapsed().as_millis() as u64,
        "checkedAt": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        "errorCode": "Internal",
        "errorMessage": "OpenStack API checks are not yet supported by the Rust probe.",
    })
}

fn run_openstack_lifecycle_check(_job: &Value, cloud_id: &str) -> Value {
    let start = Instant::now();
    json!({
        "kind": "lifecycle",
        "openStackCloudId": cloud_id,
        "succeeded": false,
        "durationMs": start.elapsed().as_millis() as u64,
        "checkedAt": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        "runs": [],
        "errorCode": "Internal",
        "errorMessage": "OpenStack lifecycle checks are not yet supported by the Rust probe.",
    })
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
    use crate::test_support::serve;
    use axum::{
        extract::State,
        http::{HeaderValue, StatusCode},
        response::IntoResponse,
        routing::{get, post},
        Json, Router,
    };
    use ou_config::EnvSource;
    use parking_lot::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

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
        let target_app = Router::new().route("/ok", get(|| async { Json(json!({ "ok": true })) }));
        let target_url = format!("http://{}/ok", serve(target_app).await?);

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
                post(|State(s): State<MockCp>, Json(body): Json<Value>| async move {
                    s.reported_routes.lock().push("host-collection".to_string());
                    s.reported_payloads
                        .lock()
                        .insert("host-collection".to_string(), body);
                    Json(json!({ "accepted": true }))
                }),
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
                post(|State(s): State<MockCp>, Json(body): Json<Value>| async move {
                    s.reported_routes.lock().push("vmware-collection".to_string());
                    s.reported_payloads
                        .lock()
                        .insert("vmware-collection".to_string(), body);
                    Json(json!({ "accepted": true }))
                }),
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
                post(|State(s): State<MockCp>, Json(body): Json<Value>| async move {
                    s.reported_routes.lock().push("xcp-collection".to_string());
                    s.reported_payloads
                        .lock()
                        .insert("xcp-collection".to_string(), body);
                    Json(json!({ "accepted": true }))
                }),
            )
            .route(
                "/probe-ingest/probe/storage-array/work",
                post(|State(s): State<MockCp>| async move {
                    Json(json!({
                        "collections": [{ "storageArrayConnectionId": "sa-1", "managementUrl": s.target_url }],
                        "tests": []
                    }))
                }),
            )
            .route(
                "/probe-ingest/probe/storage-array/collection",
                post(|State(s): State<MockCp>, Json(body): Json<Value>| async move {
                    s.reported_routes.lock().push("storage-collection".to_string());
                    s.reported_payloads
                        .lock()
                        .insert("storage-collection".to_string(), body);
                    Json(json!({ "accepted": true }))
                }),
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
                post(|State(s): State<MockCp>, Json(body): Json<Value>| async move {
                    s.reported_routes.lock().push("openstack-collection".to_string());
                    s.reported_payloads
                        .lock()
                        .insert("openstack-collection".to_string(), body);
                    Json(json!({ "accepted": true }))
                }),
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
        let search_url = target_url.clone();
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
        assert_eq!(coord.poll_xcp_ng_work_once(1_000).await?, 1);
        assert_eq!(coord.poll_storage_array_work_once(1_000).await?, 1);
        assert_eq!(coord.poll_openstack_work_once(1_000).await?, 1);
        assert_eq!(coord.poll_openstack_checks_once(1_000).await?, 1);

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

        // #14427: Never mark unimplemented agentless collectors, connection tests, OpenStack
        // checks, or Data Security scans healthy/succeeded when nothing was actually collected.
        let payloads = cp_state.reported_payloads.lock().clone();
        for route in [
            "host-collection",
            "host-test",
            "vmware-collection",
            "vmware-test",
            "xcp-collection",
            "storage-collection",
            "openstack-collection",
            "openstack-checks",
            "data-security",
        ] {
            let body = payloads
                .get(route)
                .ok_or_else(|| format!("missing payload for {route}"))?;
            assert_eq!(
                body["succeeded"],
                json!(false),
                "{route} must not report succeeded=true before collector exists: {body}"
            );
            let msg = body
                .get("errorMessage")
                .or_else(|| body.get("error"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            assert!(
                msg.contains("not yet supported"),
                "{route} must report an honest unsupported message, got: {body}"
            );
        }
        assert_eq!(
            payloads["storage-collection"]["errorCode"],
            json!("PlatformNotSupported")
        );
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

        // First call hits HTTP 429 and enters backoff; immediate second call skips HTTP.
        assert_eq!(coord.poll_packet_captures_once(1_000).await?, 0);
        assert_eq!(coord.poll_packet_captures_once(2_000).await?, 0);
        assert_eq!(counters.packet_captures.load(Ordering::SeqCst), 1);
        assert!(busy.is_backing_off(WORK_PACKET_CAPTURES));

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
        let app = Router::new().route("/", axum::routing::get(|| async { "ok" }));
        let addr = serve(app).await?;
        let endpoint = format!("http://{addr}/");

        // Data security scan: prefers `probeConnectionVariable` over `connectionEnvironmentVariable`,
        // and reports honest unsupported failure instead of false success (#14427).
        let sec_store = json!({
            "dataStoreId": "store-sec-1",
            "probeConnectionVariable": "SEARCH_STORE_CONN",
            "connectionEnvironmentVariable": "LEGACY_FALLBACK_CONN",
        });
        let endpoint_c = endpoint.clone();
        let sec_res = scan_data_security_store(&sec_store, &move |name| {
            (name == "SEARCH_STORE_CONN").then(|| endpoint_c.clone())
        });
        assert_eq!(sec_res["dataStoreId"], json!("store-sec-1"));
        assert_eq!(sec_res["succeeded"], json!(false));
        assert!(
            sec_res["error"]
                .as_str()
                .unwrap_or_default()
                .contains("not yet supported"),
            "expected honest unsupported scan error, got: {sec_res}"
        );

        // Missing env var still references `probeConnectionVariable` by exact name.
        let sec_missing = scan_data_security_store(&sec_store, &|_| None);
        assert_eq!(sec_missing["succeeded"], json!(false));
        assert!(
            sec_missing["error"]
                .as_str()
                .unwrap_or_default()
                .contains("SEARCH_STORE_CONN"),
            "expected error to reference probeConnectionVariable, got: {sec_missing}"
        );

        // Data security scan: falls back to `connectionEnvironmentVariable` when `probeConnectionVariable` is absent.
        let legacy_sec_store = json!({
            "dataStoreId": "store-sec-2",
            "connectionEnvironmentVariable": "LEGACY_FALLBACK_CONN",
        });
        let endpoint_c2 = endpoint.clone();
        let legacy_res = scan_data_security_store(&legacy_sec_store, &move |name| {
            (name == "LEGACY_FALLBACK_CONN").then(|| endpoint_c2.clone())
        });
        assert_eq!(legacy_res["succeeded"], json!(false));
        assert!(
            legacy_res["error"]
                .as_str()
                .unwrap_or_default()
                .contains("not yet supported"),
            "expected honest unsupported scan error on fallback var, got: {legacy_res}"
        );

        // Data observability collect: reads `probeConnectionVariable` first (reports missing env var by that exact name).
        let obs_store = json!({
            "dataStoreId": "store-obs-1",
            "probeConnectionVariable": "PG_STORE_CONN",
            "connectionEnvironmentVariable": "LEGACY_PG_CONN",
        });
        let obs_res = collect_data_observability_store(&obs_store, &|_| None).await;
        assert_eq!(obs_res["dataStoreId"], json!("store-obs-1"));
        assert_eq!(obs_res["succeeded"], json!(false));
        let err_msg = obs_res["error"].as_str().unwrap_or_default();
        assert!(
            err_msg.contains("PG_STORE_CONN"),
            "expected error to reference probeConnectionVariable, got: {err_msg}"
        );

        // Fallback to `connectionEnvironmentVariable` when `probeConnectionVariable` is blank.
        let obs_fallback = json!({
            "dataStoreId": "store-obs-2",
            "probeConnectionVariable": "   ",
            "connectionEnvironmentVariable": "LEGACY_PG_CONN",
        });
        let obs_fallback_res = collect_data_observability_store(&obs_fallback, &|_| None).await;
        let fallback_err = obs_fallback_res["error"].as_str().unwrap_or_default();
        assert!(
            fallback_err.contains("LEGACY_PG_CONN"),
            "expected fallback error to reference connectionEnvironmentVariable, got: {fallback_err}"
        );

        Ok(())
    }

    #[tokio::test]
    async fn packet_capture_fails_honestly_when_tool_exits_nonzero_or_writes_no_file() -> TestResult
    {
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:9999"),
            ("PROBE_ID", "probe-pcap"),
            ("PROBE_KEY", "a-strong-random-key-pcap-12345"),
            ("PROBE_PACKET_CAPTURE_ENABLED", "true"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let (_tx, rx) = oneshot::channel();
        // `false` exits with code 1 without producing a pcap file.
        let job = json!({
            "id": "pcap-fail-1",
            "interfaceName": "eth0",
            "maxDurationInSeconds": 2,
        });
        let report = run_packet_capture_with_program("false", &job, &cfg, rx).await;
        assert_eq!(
            report["status"],
            json!("Failed"),
            "non-zero exit without pcap must report Failed, never Completed: {report}"
        );
        assert!(report.get("pcapBase64").is_none());

        // `true` exits 0 without writing any pcap file -> must ALSO report Failed.
        let (_tx2, rx2) = oneshot::channel();
        let report_empty = run_packet_capture_with_program("true", &job, &cfg, rx2).await;
        assert_eq!(
            report_empty["status"],
            json!("Failed"),
            "missing pcap file must report Failed, never Completed: {report_empty}"
        );
        Ok(())
    }

    #[test]
    fn pcap_trimmer_counts_whole_packets_and_rejects_non_pcap_bytes() {
        assert!(trim_pcap_to_whole_packets(b"not a pcap", 1024).is_none());

        // Build a valid little-endian libpcap header (24 bytes) + 2 packets of 4 bytes each.
        let mut buf = Vec::new();
        buf.extend_from_slice(&[0xd4, 0xc3, 0xb2, 0xa1]); // magic LE
        buf.extend_from_slice(&[0x02, 0x00, 0x04, 0x00]); // v2.4
        buf.extend_from_slice(&[0u8; 16]); // zone, sigfigs, snaplen, network
        for payload in [[1u8, 2, 3, 4], [5u8, 6, 7, 8]] {
            buf.extend_from_slice(&0u32.to_le_bytes()); // ts_sec
            buf.extend_from_slice(&0u32.to_le_bytes()); // ts_usec
            buf.extend_from_slice(&4u32.to_le_bytes()); // incl_len
            buf.extend_from_slice(&4u32.to_le_bytes()); // orig_len
            buf.extend_from_slice(&payload);
        }
        // Full buffer: 24 + 2*(16+4) = 64 bytes, 2 packets.
        let (full_slice, count, hit_limit) =
            trim_pcap_to_whole_packets(&buf, 1024).unwrap_or((&[], 0, false));
        assert_eq!(full_slice.len(), 64);
        assert_eq!(count, 2);
        assert!(!hit_limit);

        // Size limit of 50 bytes must cut cleanly after packet 1 (44 bytes).
        let (trimmed, count_trimmed, hit_limit_trimmed) =
            trim_pcap_to_whole_packets(&buf, 50).unwrap_or((&[], 0, false));
        assert_eq!(trimmed.len(), 44);
        assert_eq!(count_trimmed, 1);
        assert!(hit_limit_trimmed);
    }
}
