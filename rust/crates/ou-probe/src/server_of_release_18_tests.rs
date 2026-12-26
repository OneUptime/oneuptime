//! A probe of this release at a server of release 18.8, as while OneUptime is updated: what that
//! server's own handlers answered to each request for work.

use crate::agentless::AgentlessCoordinator;
use crate::client::ProbeApiClient;
use crate::config::ProbeConfig;
use crate::daemon::ProbeDaemon;
use crate::monitors::snmp::{SnmpValue, SnmpVarbind};
use crate::packet_capture::runner::failed;
use crate::packet_capture::PacketCaptures;
use crate::pending_work::ProbePendingWorkGate;
use crate::server_busy::ServerBusyTracker;
use crate::test_support::{
    capture_logs, decode_json_body, joined, loopback_ssrf_policy, serve,
    spawn_mock_snmp_walk_agent, wait_until,
};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::routing::post;
use axum::{Json, Router};
use ou_config::EnvSource;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

const WORK: &str = include_str!("../tests/fixtures/node_probe_work_lists.json");
const DEVICES: &str = include_str!("../../ou-ingest/tests/fixtures/node_network_device_work.json");

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Answers each request for work with `work`, and keeps everything else it is sent.
#[derive(Clone)]
struct Server {
    work: Arc<Value>,
    reports: Arc<Mutex<Vec<(String, Value)>>>,
}

async fn answer(
    State(server): State<Server>,
    Path(route): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Json<Value> {
    if let Some(work) = server.work.get(format!("/{route}")) {
        return Json(work.clone());
    }
    let report = decode_json_body(&headers, &body);
    server.reports.lock().push((route, report));
    Json(json!({ "accepted": true }))
}

impl Server {
    fn new(work: Value) -> Self {
        Self {
            work: Arc::new(work),
            reports: Arc::default(),
        }
    }

    /// The settings of a probe that is connected to it.
    async fn probe(&self) -> TestResult<ProbeConfig> {
        let app = Router::new()
            .route("/probe-ingest/{*route}", post(answer))
            .with_state(self.clone());
        let url = format!("http://{}", serve(app).await?);
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", url.as_str()),
            ("PROBE_ID", "a-probe"),
            ("PROBE_KEY", "a-strong-random-key-for-a-probe"),
            ("PROBE_PACKET_CAPTURE_ENABLED", "true"),
            ("PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS", "0"),
        ]);
        Ok(ProbeConfig::from_env(&env, None)?)
    }

    /// The last report to this route.
    fn report(&self, route: &str) -> TestResult<Value> {
        let reports = self.reports.lock();
        let of_route = reports.iter().rev().find(|(sent_to, _)| sent_to == route);
        let (_, report) = of_route.ok_or_else(|| format!("no report to {route}: {reports:?}"))?;
        Ok(report.clone())
    }
}

fn coordinator(config: &ProbeConfig) -> TestResult<AgentlessCoordinator> {
    Ok(AgentlessCoordinator::new(
        config.clone(),
        ProbeApiClient::new(config)?,
        ProbePendingWorkGate::new(),
        ServerBusyTracker::new(),
    ))
}

#[tokio::test]
async fn a_discovery_scan_of_a_server_of_release_18_runs_and_is_reported() -> TestResult {
    let named = SnmpVarbind {
        oid: "1.3.6.1.2.1.1.5.0".to_string(),
        value: SnmpValue::OctetString(b"edge-1".to_vec()),
    };
    let (agent, serving, stop) = spawn_mock_snmp_walk_agent(vec![named]).await?;
    let mut work: Value = serde_json::from_str(WORK)?;
    let scan = &mut work["/probe/discovery-scan/list"]["data"][0];
    let id = scan["_id"].clone();
    scan["snmpConfigs"][0]["snmpPort"] = json!(agent.port());
    let server = Server::new(work);
    let coordinator = coordinator(&server.probe().await?)?;

    assert_eq!(coordinator.poll_discovery_scans_once(1_000).await?, 1);
    coordinator.wait_for_discovery_scans().await;

    let report = server.report("probe/discovery-scan/result")?;
    assert_eq!(report["scanId"], id);
    assert_eq!(report["success"], true, "{report}");
    let found = &report["discoveredDevices"][0];
    assert_eq!(found["ipAddress"], "127.0.0.1", "{report}");
    assert_eq!(found["sysName"], "edge-1", "{report}");
    let _ = stop.send(());
    joined(serving).await?;
    Ok(())
}

#[tokio::test]
async fn scans_that_were_handed_out_and_not_read_are_in_the_log() -> TestResult {
    let (logs, _guard) = capture_logs();
    let warned = "found none in its answer";
    for (answer, warnings) in [
        (json!({ "scansOfAnotherRelease": [{}], "count": 1 }), 1),
        (
            json!({ "data": [{ "cidr": "127.0.0.1/32" }], "count": 1 }),
            2,
        ),
        (json!({ "data": [], "count": 0 }), 2),
    ] {
        let server = Server::new(json!({ "/probe/discovery-scan/list": answer }));
        let coordinator = coordinator(&server.probe().await?)?;
        assert_eq!(coordinator.poll_discovery_scans_once(1_000).await?, 0);
        assert_eq!(logs.count(warned), warnings, "{answer}");
    }
    Ok(())
}

#[tokio::test]
async fn every_other_kind_of_work_of_a_server_of_release_18_is_done_and_reported() -> TestResult {
    let mut work: Value = serde_json::from_str(WORK)?;
    let devices: Value = serde_json::from_str(DEVICES)?;
    for (list, name, is_wanted) in [
        (
            "/probe/network-device/list",
            "devices",
            ("pollMode", "ping"),
        ),
        (
            "/probe/network-device-diagnostic/list",
            "diagnostics",
            ("diagnosticType", "Ping"),
        ),
    ] {
        let jobs = devices["answers"][0][name].as_array().ok_or(name)?;
        let of_kind = jobs.iter().find(|job| job[is_wanted.0] == is_wanted.1);
        let mut job = of_kind.ok_or(name)?.clone();
        job["hostname"] = json!("127.0.0.1");
        work[list] = json!({ name: [job] });
    }
    let server = Server::new(work.clone());
    let config = server.probe().await?;
    let coordinator = coordinator(&config)?;
    let executor = crate::monitors::MonitorExecutor::from_config(&config)
        .with_ssrf_policy(loopback_ssrf_policy());
    let daemon = ProbeDaemon::new(config.clone())?.with_executor(executor);

    assert_eq!(daemon.poll_and_execute_network_devices_once().await?, 1);
    assert_eq!(
        daemon
            .poll_and_execute_network_device_diagnostics_once()
            .await?,
        1
    );
    assert_eq!(coordinator.poll_host_work_once(1_000).await?, 2);
    coordinator.wait_for_host_tasks().await;
    assert_eq!(coordinator.poll_storage_array_work_once(1_000).await?, 2);
    coordinator.wait_for_storage_array_tasks().await;
    assert_eq!(coordinator.poll_vmware_work_once(1_000).await?, 2);
    coordinator.wait_for_vmware_tasks().await;
    assert_eq!(coordinator.poll_xcp_ng_work_once(1_000).await?, 2);
    coordinator.wait_for_xcp_ng_tasks().await;
    assert_eq!(coordinator.poll_openstack_work_once(1_000).await?, 2);
    coordinator.wait_for_openstack_tasks().await;
    assert_eq!(coordinator.poll_openstack_checks_once(1_000).await?, 1);
    coordinator.wait_for_openstack_check_tasks().await;
    // The connection string is not on this probe, which is what it says of the store.
    let observed = coordinator.poll_data_observability_once(1_000, &|_| None);
    assert_eq!(observed.await?, 1);
    let scanned = coordinator.poll_data_security_once(1_000, &|_| None);
    assert_eq!(scanned.await?, 1);
    let captures = PacketCaptures::new(
        config.packet_capture.clone(),
        ProbeApiClient::new(&config)?,
        ProbePendingWorkGate::new(),
        ServerBusyTracker::new(),
        Duration::from_secs(10),
    )
    .with_runner(Arc::new(|options| {
        Box::pin(async move { failed(format!("not run: {}", options.job["bpfFilter"])) })
    }));
    let handed_out = captures.fetch(1, &[]).await;
    assert_eq!(
        json!(handed_out.stop_packet_capture_ids),
        work["/probe/packet-capture/list"]["stopPacketCaptureIds"]
    );
    assert_eq!(captures.poll_once(1_000).await, 1);
    wait_until(&|| captures.running_ids().is_empty()).await?;

    // Each is about the job that was handed out.
    let kinds = "
        network-device-diagnostic/list diagnostics id network-device-diagnostic/response/ingest networkDeviceDiagnosticId
        packet-capture/list packetCaptures id packet-capture/response/ingest packetCaptureId
        host/work collections hostId host/collection hostId
        host/work tests hostConnectionTestId host/test hostConnectionTestId
        storage-array/work collections storageArrayConnectionId storage-array/collection storageArrayConnectionId
        storage-array/work tests storageArrayConnectionTestId storage-array/test storageArrayConnectionTestId
        vmware/work collections vmwareVCenterId vmware/collection vmwareVCenterId
        vmware/work tests vmwareVCenterConnectionTestId vmware/test vmwareVCenterConnectionTestId
        xcp-ng/work collections xcpNgConnectionId xcp-ng/collection xcpNgConnectionId
        xcp-ng/work tests xcpNgConnectionTestId xcp-ng/test xcpNgConnectionTestId
        openstack/work collections openStackCloudId openstack/collection openStackCloudId
        openstack/work tests openStackCloudConnectionTestId openstack/test openStackCloudConnectionTestId
        openstack/checks/work apiChecks openStackCloudCheckId openstack/checks/report openStackCloudCheckId
        data-observability/work stores dataStoreId data-observability/result dataStoreId
        data-security/work stores dataStoreId data-security/result dataStoreId";
    for kind in kinds.lines().map(str::trim).filter(|kind| !kind.is_empty()) {
        let words: Vec<&str> = kind.split(' ').collect();
        let [list, jobs, id, route, reported_as] = words[..] else {
            return Err(kind.into());
        };
        let handed_out = &work[format!("/probe/{list}")][jobs][0][id];
        let report = server.report(&format!("probe/{route}"))?;
        assert!(handed_out.is_string(), "{kind}");
        assert_eq!(&report[reported_as], handed_out, "{kind}: {report}");
    }
    let polled = server.report("probe/network-device/response/ingest-batch")?;
    assert_eq!(
        polled["responses"][0]["networkDeviceId"],
        work["/probe/network-device/list"]["devices"][0]["networkDeviceId"]
    );
    Ok(())
}
