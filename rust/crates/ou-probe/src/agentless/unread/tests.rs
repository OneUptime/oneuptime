//! A collection or a connection test, of every kind, that the probe's own code fails in.

use crate::agentless::AgentlessCoordinator;
use crate::client::ProbeApiClient;
use crate::config::ProbeConfig;
use crate::host::HostCollectorDeps;
use crate::openstack::checks::OpenStackCheckDeps;
use crate::openstack::client::OpenStackClock;
use crate::openstack::keystone::{OpenStackBackoffMemory, OpenStackCollectorMemory};
use crate::openstack::types::get_openstack_check_key;
use crate::openstack::OpenStackCollectorDeps;
use crate::pending_work::ProbePendingWorkGate;
use crate::server_busy::ServerBusyTracker;
use crate::storage_array::StorageArrayPollerDeps;
use crate::test_support::{capture_logs, decode_json_body, serve, BoxError};
use crate::trusted_ca::TrustedCas;
use crate::vmware::VMwareCollectorDeps;
use crate::xcp_ng::XcpNgCollectorDeps;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Uri};
use axum::{Json, Router};
use ou_config::EnvSource;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::panic;
use std::sync::Arc;
use std::time::Duration;

/// What the probe told the server, and on which path.
type Told = Arc<Mutex<Vec<(String, Value)>>>;

/// An error in the probe's own code.
fn fails<T>() -> T {
    panic::resume_unwind(Box::new("index out of bounds"))
}

/// The clock that a collection reads, and fails in.
#[derive(Debug)]
struct FailingClock;

#[async_trait]
impl OpenStackClock for FailingClock {
    fn now_ms(&self) -> i64 {
        fails()
    }

    async fn sleep(&self, _milliseconds: u64) {}

    fn random(&self) -> f64 {
        0.0
    }
}

/// The work of each kind: one collection and one connection test, or one check of each kind.
fn work_of(kind: &str) -> Option<Value> {
    let ssh = json!({
        "protocol": "SSH", "authMethod": "SshPassword", "username": "monitor", "password": "s"
    });
    let application = json!({ "kind": "applicationCredential", "id": "app-1", "secret": "s" });
    let cloud = json!({
        "cloudName": "Cloud 1",
        "authUrl": "https://keystone.example.com:5000/v3",
        "regions": ["RegionOne"],
        "endpointInterface": "public",
        "trustedCertificateFingerprints": [],
        "settingsVersion": 5,
        "credential": application
    });
    let of_the_cloud = |own: Value| {
        let mut job = cloud.clone();
        if let (Some(job), Some(own)) = (job.as_object_mut(), own.as_object()) {
            job.extend(own.clone());
        }
        job
    };
    let (collection, test) = match kind {
        "host" => (
            json!({
                "hostId": "id-1", "hostIdentifier": "app-1", "hostName": "App 1",
                "protocol": "SSH", "address": "192.0.2.1", "port": 22, "useTls": false,
                "credentials": ssh, "collectionIntervalInMinutes": 1, "settingsVersion": 5
            }),
            json!({
                "hostConnectionTestId": "test-1", "protocol": "SSH", "address": "192.0.2.1",
                "port": 22, "useTls": false, "credentials": ssh
            }),
        ),
        "vmware" => (
            json!({
                "vmwareVCenterId": "id-1", "vcenterName": "vCenter 1",
                "vcenterUrl": "https://vcenter.example.com", "username": "u", "password": "s",
                "collectionIntervalInMinutes": 2, "settingsVersion": 5
            }),
            json!({
                "vmwareVCenterConnectionTestId": "test-1",
                "vcenterUrl": "https://vcenter.example.com", "username": "u", "password": "s"
            }),
        ),
        "xcp-ng" => (
            json!({
                "xcpNgConnectionId": "id-1", "connectionName": "XO 1",
                "connectionType": "XenOrchestra", "address": "https://xo.example.com",
                "openMetricsSecret": "s", "collectionIntervalInMinutes": 1, "settingsVersion": 5
            }),
            json!({
                "xcpNgConnectionTestId": "test-1", "connectionType": "XenOrchestra",
                "address": "https://xo.example.com", "openMetricsSecret": "s"
            }),
        ),
        "storage-array" => (
            json!({
                "storageArrayConnectionId": "id-1", "connectionName": "Array 1",
                "storageSystem": "hpe.nimble", "address": "https://array.example.com:5392",
                "username": "u", "password": "s", "collectionIntervalInMinutes": 5,
                "settingsVersion": 5
            }),
            json!({
                "storageArrayConnectionTestId": "test-1", "storageSystem": "hpe.nimble",
                "address": "https://array.example.com:5392", "username": "u", "password": "s"
            }),
        ),
        "openstack" => (
            of_the_cloud(json!({ "openStackCloudId": "id-1", "collectionIntervalInMinutes": 5 })),
            of_the_cloud(json!({ "openStackCloudConnectionTestId": "test-1" })),
        ),
        "openstack/checks" => {
            let check = |id: &str, own: Value| {
                let mut check = of_the_cloud(json!({
                    "openStackCloudCheckId": id, "openStackCloudId": "id-1",
                    "intervalInMinutes": 30
                }));
                if let (Some(check), Some(own)) = (check.as_object_mut(), own.as_object()) {
                    check.extend(own.clone());
                }
                check
            };
            let lifecycle = json!({
                "checkKey": get_openstack_check_key("check-2"),
                "expectedProjectName": "canary",
                "options": {}
            });
            return Some(json!({
                "apiChecks": [check("check-1", json!({}))],
                "lifecycleChecks": [check("check-2", lifecycle)]
            }));
        }
        _ => return None,
    };
    Some(json!({ "collections": [collection], "tests": [test] }))
}

/// Hands out the work of every kind, and keeps what it is told.
fn server(told: &Told) -> Router {
    Router::new()
        .fallback(
            |State(told): State<Told>, uri: Uri, headers: HeaderMap, body: Bytes| async move {
                let path = uri.path().trim_start_matches("/probe-ingest/probe/");
                if let Some(work) = path.strip_suffix("/work").and_then(work_of) {
                    return Json(work);
                }
                let said = decode_json_body(&headers, &body);
                told.lock().push((path.to_string(), said));
                Json(json!({ "accepted": true }))
            },
        )
        .with_state(Arc::clone(told))
}

#[tokio::test]
async fn a_collection_and_a_connection_test_that_cannot_be_read_are_answered(
) -> Result<(), BoxError> {
    let told = Told::default();
    let base = format!("http://{}", serve(server(&told)).await?);
    let env = EnvSource::from_pairs([
        ("ONEUPTIME_URL", base.as_str()),
        ("PROBE_ID", "probe-unread"),
        ("PROBE_KEY", "a-strong-random-key-for-this-probe"),
    ]);
    let cfg = ProbeConfig::from_env(&env, None)?;
    let client = ProbeApiClient::new(&cfg)?;
    let (work, busy) = (ProbePendingWorkGate::new(), ServerBusyTracker::new());
    let probe = AgentlessCoordinator::new(cfg, client, work, busy);
    let (logs, _guard) = capture_logs();

    let production = HostCollectorDeps::production(TrustedCas::default());
    let hosts = HostCollectorDeps {
        now: Arc::new(fails),
        ..production
    };
    assert_eq!(
        probe
            .poll_host_work_once_with_deps(0, Arc::new(hosts))
            .await?,
        2
    );
    probe.wait_for_host_tasks().await;
    let vmware = VMwareCollectorDeps {
        resolve: Arc::new(|_, _| fails()),
        create_transport: Arc::new(|_, _, _| fails()),
        now: Arc::new(fails),
        scope_version: String::new(),
        collect_vsan: false,
        max_payload_bytes: 1,
        collection_timeout: None,
        test_timeout: None,
    };
    assert_eq!(
        probe
            .poll_vmware_work_once_with_deps(0, Arc::new(vmware))
            .await?,
        2
    );
    probe.wait_for_vmware_tasks().await;
    let xcp_ng = XcpNgCollectorDeps {
        resolve: Arc::new(|_, _, _| fails()),
        create_transport: Arc::new(|_, _, _, _| fails()),
        now: Arc::new(fails),
        scope_version: String::new(),
        max_payload_bytes: 1,
        collection_timeout: None,
        test_timeout: None,
        token_check_interval: None,
    };
    assert_eq!(
        probe
            .poll_xcp_ng_work_once_with_deps(0, Arc::new(xcp_ng))
            .await?,
        2
    );
    probe.wait_for_xcp_ng_tasks().await;
    let arrays = StorageArrayPollerDeps {
        resolve: Arc::new(|_, _| fails()),
        create_transport: Arc::new(|_, _, _| fails()),
        now: Arc::new(fails),
        scope_version: String::new(),
        max_payload_bytes: 1,
        collection_timeout: None,
        test_timeout: None,
    };
    let started = probe.poll_storage_array_work_once_with_deps(0, Arc::new(arrays));
    assert_eq!(started.await?, 2);
    probe.wait_for_storage_array_tasks().await;
    let clouds = OpenStackCollectorDeps {
        resolve: Arc::new(|_| fails()),
        create_transport: Arc::new(|_, _| fails()),
        clock: Arc::new(FailingClock),
        memory: Arc::new(OpenStackCollectorMemory::new()),
        scope_version: String::new(),
        max_payload_bytes: None,
        collection_timeout_in_ms: None,
        test_timeout_in_ms: None,
        request_timeout_in_ms: None,
        page_size: None,
        summary_mode_instance_limit: None,
        rolling_bytes_per_collection: None,
    };
    assert_eq!(
        probe
            .poll_openstack_work_once_with_deps(0, Arc::new(clouds))
            .await?,
        2
    );
    probe.wait_for_openstack_tasks().await;
    let checks = OpenStackCheckDeps {
        resolve: Arc::new(|_| fails()),
        create_transport: Arc::new(|_, _, _| fails()),
        clock: Arc::new(FailingClock),
        ping: Arc::new(|_, _| Box::pin(async { false })),
        random_hex: Arc::new(|_| String::new()),
        random_uuid: Arc::new(String::new),
        backoff: Arc::new(OpenStackBackoffMemory::default()),
        user_agent: String::new(),
        report_retry_delay: Duration::ZERO,
    };
    let started = probe.poll_openstack_checks_once_with_deps(0, Arc::new(checks));
    assert_eq!(started.await?, 2);
    probe.wait_for_openstack_check_tasks().await;

    let cannot = |target: &str| {
        format!("The probe could not read what {target} answered. The probe's log says why.")
    };
    let told = told.lock().clone();
    let of = |path: &str, id: &str, value: &str| {
        told.iter()
            .find(|(told_on, said)| told_on == path && said[id] == value)
            .map(|(_, said)| said.clone())
            .ok_or(format!("nothing on {path} of {value}: {told:?}"))
    };
    for (kind, id, test_id, target, code) in [
        (
            "host",
            "hostId",
            "hostConnectionTestId",
            "this host",
            json!("Unknown"),
        ),
        (
            "vmware",
            "vmwareVCenterId",
            "vmwareVCenterConnectionTestId",
            "this vCenter",
            Value::Null,
        ),
        (
            "xcp-ng",
            "xcpNgConnectionId",
            "xcpNgConnectionTestId",
            "this XCP-ng pool",
            Value::Null,
        ),
        (
            "storage-array",
            "storageArrayConnectionId",
            "storageArrayConnectionTestId",
            "this storage array",
            json!("Internal"),
        ),
        (
            "openstack",
            "openStackCloudId",
            "openStackCloudConnectionTestId",
            "this cloud",
            json!("Internal"),
        ),
    ] {
        let collection = of(&format!("{kind}/collection"), id, "id-1")?;
        // The server keeps a report of the settings it knows only.
        assert_eq!(collection["settingsVersion"], 5, "{kind}");
        let test = of(&format!("{kind}/test"), test_id, "test-1")?;
        for report in [collection, test] {
            assert_eq!(report["errorMessage"], cannot(target), "{kind}: {report}");
            assert_eq!(report["errorCode"], code, "{kind}: {report}");
            if kind == "host" {
                assert_eq!(report["succeeded"], false, "{report}");
            } else {
                assert_eq!(report["status"], "Failed", "{kind}: {report}");
            }
        }
    }
    let api = of("openstack/checks/report", "kind", "api")?;
    assert_eq!(api["openStackCloudCheckId"], "check-1");
    assert_eq!(api["api"]["token"]["status"], "Failed", "{api}");
    assert_eq!(
        api["api"]["token"]["message"],
        cannot("this cloud"),
        "{api}"
    );
    let lifecycle = of("openstack/checks/report", "kind", "lifecycle")?;
    assert_eq!(lifecycle["openStackCloudCheckId"], "check-2");
    assert_eq!(lifecycle["lifecycle"][0]["status"], "Failed", "{lifecycle}");
    let why = &lifecycle["lifecycle"][0]["fault"]["message"];
    assert_eq!(*why, cannot("this cloud"), "{lifecycle}");

    // Each place is given back, and the log names what failed and where.
    assert!(probe.running_host_ids().is_empty());
    assert!(probe.running_vmware_vcenter_ids().is_empty());
    assert!(probe.running_xcp_ng_connection_ids().is_empty());
    assert!(probe.running_storage_array_connection_ids().is_empty());
    assert!(probe.running_openstack_cloud_ids().is_empty());
    assert!(probe.running_openstack_api_check_ids().is_empty());
    assert!(probe.running_openstack_lifecycle_check_ids().is_empty());
    assert_eq!(
        logs.count("an error in OneUptime's code: index out of bounds"),
        12
    );
    Ok(())
}
