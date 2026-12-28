use super::*;
use crate::config::ProbeConfig;
use crate::openstack::checks::OpenStackCheckDeps;
use crate::openstack::keystone::OpenStackBackoffMemory;
use crate::openstack::types::OpenStackCheckReport;
use crate::trusted_ca::TrustedCas;
use ou_config::EnvSource;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

fn cfg_for(
    url: &str,
    global: bool,
) -> Result<ProbeConfig, Box<dyn std::error::Error + Send + Sync>> {
    let mut map = BTreeMap::new();
    map.insert(
        "PROBE_ID".to_string(),
        "11111111-2222-3333-4444-555555555555".to_string(),
    );
    map.insert(
        "PROBE_KEY".to_string(),
        "k-valid-1234567890abcdef".to_string(),
    );
    map.insert("ONEUPTIME_URL".to_string(), url.to_string());
    if global {
        map.insert(
            "REGISTER_PROBE_KEY".to_string(),
            "reg-key-valid-1234567890abcdef".to_string(),
        );
        map.insert("BILLING_ENABLED".to_string(), "true".to_string());
    }
    Ok(ProbeConfig::from_env(&EnvSource::from_pairs(map), None)?)
}

#[tokio::test]
async fn agentless_covers_invalid_openstack_reports_post_retries_rejected_ingests_and_global_guard(
) -> TestResult {
    // 1. Direct invalid OpenStack job report builders (collection, test, api check, lifecycle check with/without regions)
    let raw_bad_url = json!({
        "openStackCloudId": "c1",
        "authUrl": "http://insecure:5000",
        "regions": ["R1", "R2"],
        "settingsVersion": 4
    });
    let why = |reason: &str| classify_invalid_openstack_job(&raw_bad_url, reason.to_string());
    let bad_col = failed_openstack_collection(&raw_bad_url, "c1", why("bad auth"));
    assert_eq!(bad_col.status, "Failed");
    assert_eq!(bad_col.settings_version, 4);

    let bad_test = failed_openstack_test("t1", why("bad test"));
    assert_eq!(bad_test.status, "Failed");
    assert_eq!(bad_test.open_stack_cloud_connection_test_id, "t1");

    let bad_api = failed_openstack_api_check(Vec::new(), why("bad api"));
    assert_eq!(bad_api.token.status, "Failed");

    let bad_lc_regions = failed_openstack_lifecycle_runs(&raw_bad_url, "bad lc".into());
    assert_eq!(bad_lc_regions.len(), 2);
    assert_eq!(bad_lc_regions[0].region_name, "R1");
    let bad_lc_empty =
        failed_openstack_lifecycle_runs(&json!({"authUrl": "http://bad"}), "bad".into());
    assert_eq!(bad_lc_empty.len(), 1);
    assert_eq!(bad_lc_empty[0].region_name, "");

    // 2. Mock control-plane server testing:
    // - post_openstack_check_report: 200 accepted=true, 200 accepted=false (no retry), 500 -> retries & fails!
    // - AgentlessCoordinator polling with invalid jobs & accepted=false & 500 ingest responses across VMware/XCP-ng/StorageArray/OpenStack/OpenStackChecks!
    let post_hits = Arc::new(AtomicUsize::new(0));
    let ph_c = Arc::clone(&post_hits);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let ph = Arc::clone(&ph_c);
            tokio::spawn(async move {
                let mut buf = [0u8; 16_384];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or("");
                let (status, body) = if first.contains("/probe/openstack/checks/report") {
                    let h = ph.fetch_add(1, Ordering::SeqCst);
                    match h {
                        0 => ("200 OK", json!({"accepted": true}).to_string()),
                        1 => (
                            "200 OK",
                            json!({"accepted": false, "reason": "stale"}).to_string(),
                        ),
                        _ => (
                            "500 Internal Server Error",
                            json!({"error": "busy"}).to_string(),
                        ),
                    }
                } else if first.contains("/probe/vmware/work") {
                    ("200 OK", json!({
                        "collections": [{"vmwareVCenterId": "vc-1", "vcenterName": "VC1", "address": "http://bad", "username": "u", "password": "p"}],
                        "tests": [{"vmwareVCenterConnectionTestId": "vct-1", "address": "http://bad", "username": "u", "password": "p"}]
                    }).to_string())
                } else if first.contains("/probe/xcp-ng/work") {
                    ("200 OK", json!({
                        "collections": [{"xcpNgConnectionId": "x-1", "connectionName": "X1", "address": "http://bad", "authMethod": "Token", "token": "t"}],
                        "tests": [{"xcpNgConnectionTestId": "xt-1", "address": "http://bad", "authMethod": "Token", "token": "t"}]
                    }).to_string())
                } else if first.contains("/probe/storage-array/work") {
                    ("200 OK", json!({
                        "collections": [{"storageArrayConnectionId": "sa-1", "connectionName": "SA1", "storageSystem": "dell.powermax", "address": "http://bad", "username": "u", "password": "p"}],
                        "tests": [{"storageArrayConnectionTestId": "sat-1", "storageSystem": "dell.powermax", "address": "http://bad", "username": "u", "password": "p"}]
                    }).to_string())
                } else if first.contains("/probe/openstack/work") {
                    ("200 OK", json!({
                        "collections": [{"openStackCloudId": "os-bad", "authUrl": "http://bad"}],
                        "tests": [{"openStackCloudConnectionTestId": "ost-bad", "authUrl": "http://bad"}]
                    }).to_string())
                } else if first.contains("/probe/openstack/checks/work") {
                    ("200 OK", json!({
                        "apiChecks": [{"openStackCloudCheckId": "ac-bad", "openStackCloudId": "c1", "authUrl": "http://bad"}],
                        "lifecycleChecks": [{"openStackCloudCheckId": "lc-bad", "openStackCloudId": "c1", "authUrl": "http://bad", "regions": ["R1"]}]
                    }).to_string())
                } else if first.contains("/collection") {
                    (
                        "200 OK",
                        json!({"accepted": false, "reason": "rejected-by-test"}).to_string(),
                    )
                } else if first.contains("/test") {
                    (
                        "500 Internal Server Error",
                        json!({"error": "test ingest failed"}).to_string(),
                    )
                } else {
                    ("200 OK", json!({}).to_string())
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });

    let base_url = format!("http://127.0.0.1:{port}");
    let cfg = cfg_for(&base_url, false)?;
    let client = ProbeApiClient::new(&cfg)?;

    let dummy_report = OpenStackCheckReport {
        open_stack_cloud_check_id: "chk-1".into(),
        settings_version: 1,
        kind: "api".into(),
        api: None,
        lifecycle: None,
    };
    assert!(post_openstack_check_report(&client, &dummy_report, 2, Duration::from_millis(1)).await);
    assert!(
        !post_openstack_check_report(&client, &dummy_report, 2, Duration::from_millis(1)).await
    ); // accepted=false -> no retry!
    assert!(
        !post_openstack_check_report(&client, &dummy_report, 2, Duration::from_millis(1)).await
    ); // 500 -> retried 2x!

    let coord = AgentlessCoordinator::new(
        cfg,
        client,
        ProbePendingWorkGate::default(),
        ServerBusyTracker::default(),
    );
    assert!(coord.poll_vmware_work_once(1000).await? >= 1);
    coord.wait_for_vmware_tasks().await;
    assert!(coord.poll_xcp_ng_work_once(1000).await? >= 1);
    coord.wait_for_xcp_ng_tasks().await;
    assert!(coord.poll_storage_array_work_once(1000).await? >= 1);
    coord.wait_for_storage_array_tasks().await;
    assert!(coord.poll_openstack_work_once(1000).await? >= 1);
    coord.wait_for_openstack_tasks().await;
    let mut check_deps = OpenStackCheckDeps::live(
        Arc::new(OpenStackBackoffMemory::default()),
        TrustedCas::default(),
    );
    check_deps.report_retry_delay = Duration::from_millis(1);
    assert!(
        coord
            .poll_openstack_checks_once_with_deps(1000, Arc::new(check_deps))
            .await?
            >= 1
    );
    coord.wait_for_openstack_check_tasks().await;

    // Global probe with billing enabled refuses customer-credential agentless work!
    let global_cfg = cfg_for(&base_url, true)?;
    let global_client = ProbeApiClient::new(&global_cfg)?;
    let global_coord = AgentlessCoordinator::new(
        global_cfg,
        global_client,
        ProbePendingWorkGate::default(),
        ServerBusyTracker::default(),
    );
    assert!(!global_coord.is_agentless_allowed());
    assert_eq!(global_coord.poll_vmware_work_once(1000).await?, 0);
    assert_eq!(global_coord.poll_xcp_ng_work_once(1000).await?, 0);
    assert_eq!(global_coord.poll_storage_array_work_once(1000).await?, 0);
    assert_eq!(global_coord.poll_openstack_work_once(1000).await?, 0);
    assert_eq!(global_coord.poll_openstack_checks_once(1000).await?, 0);
    assert_eq!(global_coord.poll_host_work_once(1000).await?, 0);

    srv.abort();
    Ok(())
}

#[tokio::test]
async fn agentless_virtualization_and_storage_covers_guards_concurrency_busy_and_ingest_branches(
) -> TestResult {
    let mode = Arc::new(Mutex::new("happy".to_string()));
    let mode_c = Arc::clone(&mode);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let m = Arc::clone(&mode_c);
            tokio::spawn(async move {
                let mut buf = [0u8; 32_768];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or("");
                let cur = m.lock().clone();
                let (status, body) = match cur.as_str() {
                    "busy" => (
                        "429 Too Many Requests",
                        json!({"error": "rate limited"}).to_string(),
                    ),
                    "err500" => (
                        "500 Internal Server Error",
                        json!({"error": "boom"}).to_string(),
                    ),
                    "empty" => (
                        "200 OK",
                        json!({"collections": [], "tests": []}).to_string(),
                    ),
                    _ => {
                        if first.contains("/probe/vmware/work") {
                            let mut cols = vec![json!({"bad": true})];
                            for i in 0..=VMWARE_PROBE_COLLECTION_CONCURRENCY + 1 {
                                cols.push(json!({
                                    "vmwareVCenterId": format!("vc-{i}"),
                                    "vcenterName": if i == 0 { "" } else { "VC" },
                                    "address": "http://bad",
                                    "username": "u",
                                    "password": "p"
                                }));
                            }
                            cols.push(json!({
                                "vmwareVCenterId": "vc-0",
                                "vcenterName": "dup",
                                "address": "http://bad",
                                "username": "u",
                                "password": "p"
                            }));
                            let tests = vec![
                                json!({"bad": true}),
                                json!({"vmwareVCenterConnectionTestId": "vt-0", "address": "http://bad", "username": "u", "password": "p"}),
                                json!({"vmwareVCenterConnectionTestId": "vt-0", "address": "http://bad", "username": "u", "password": "p"}),
                            ];
                            (
                                "200 OK",
                                json!({"collections": cols, "tests": tests}).to_string(),
                            )
                        } else if first.contains("/probe/xcp-ng/work") {
                            let mut cols = vec![json!({"bad": true})];
                            for i in 0..=XCP_NG_PROBE_COLLECTION_CONCURRENCY + 1 {
                                cols.push(json!({
                                    "xcpNgConnectionId": format!("x-{i}"),
                                    "connectionName": if i == 0 { "" } else { "X" },
                                    "address": "http://bad",
                                    "connectionType": "xenOrchestra",
                                    "openMetricsSecret": "s"
                                }));
                            }
                            cols.push(json!({
                                "xcpNgConnectionId": "x-0",
                                "connectionName": "dup",
                                "address": "http://bad",
                                "connectionType": "xenOrchestra",
                                "openMetricsSecret": "s"
                            }));
                            let tests = vec![
                                json!({"bad": true}),
                                json!({"xcpNgConnectionTestId": "xt-0", "address": "http://bad", "connectionType": "xenOrchestra", "openMetricsSecret": "s"}),
                                json!({"xcpNgConnectionTestId": "xt-0", "address": "http://bad", "connectionType": "xenOrchestra", "openMetricsSecret": "s"}),
                            ];
                            (
                                "200 OK",
                                json!({"collections": cols, "tests": tests}).to_string(),
                            )
                        } else if first.contains("/probe/storage-array/work") {
                            let mut cols = vec![json!({"bad": true})];
                            for i in 0..=STORAGE_ARRAY_PROBE_COLLECTION_CONCURRENCY + 1 {
                                cols.push(json!({
                                    "storageArrayConnectionId": format!("sa-{i}"),
                                    "connectionName": if i == 0 { "" } else { "SA" },
                                    "storageSystem": "dell.powermax",
                                    "address": "http://bad",
                                    "username": "u",
                                    "password": "p"
                                }));
                            }
                            cols.push(json!({
                                "storageArrayConnectionId": "sa-0",
                                "connectionName": "dup",
                                "address": "http://bad",
                                "storageSystem": "dell.powermax",
                                "username": "u",
                                "password": "p"
                            }));
                            let tests = vec![
                                json!({"bad": true}),
                                json!({"storageArrayConnectionTestId": "sat-0", "storageSystem": "dell.powermax", "address": "http://bad", "username": "u", "password": "p"}),
                                json!({"storageArrayConnectionTestId": "sat-0", "storageSystem": "dell.powermax", "address": "http://bad", "username": "u", "password": "p"}),
                            ];
                            (
                                "200 OK",
                                json!({"collections": cols, "tests": tests}).to_string(),
                            )
                        } else if cur == "ingest_err" {
                            (
                                "500 Internal Server Error",
                                json!({"error": "ingest failed"}).to_string(),
                            )
                        } else if first.contains("/test") {
                            (
                                "200 OK",
                                json!({"accepted": false, "reason": "stale-test"}).to_string(),
                            )
                        } else {
                            (
                                "200 OK",
                                json!({"accepted": false, "reason": "rejected"}).to_string(),
                            )
                        }
                    }
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });

    let base_url = format!("http://127.0.0.1:{port}");
    let cfg = cfg_for(&base_url, false)?;
    let client = ProbeApiClient::new(&cfg)?;
    let coord = AgentlessCoordinator::new(
        cfg,
        client,
        ProbePendingWorkGate::default(),
        ServerBusyTracker::default(),
    );

    // 1. In-flight atomic fetch guards return Ok(0) immediately for all 3 pollers.
    coord.vmware_fetch_in_progress.store(true, Ordering::SeqCst);
    assert_eq!(coord.poll_vmware_work_once(1000).await?, 0);
    coord
        .vmware_fetch_in_progress
        .store(false, Ordering::SeqCst);

    coord.xcp_ng_fetch_in_progress.store(true, Ordering::SeqCst);
    assert_eq!(coord.poll_xcp_ng_work_once(1000).await?, 0);
    coord
        .xcp_ng_fetch_in_progress
        .store(false, Ordering::SeqCst);

    coord
        .storage_array_fetch_in_progress
        .store(true, Ordering::SeqCst);
    assert_eq!(coord.poll_storage_array_work_once(1000).await?, 0);
    coord
        .storage_array_fetch_in_progress
        .store(false, Ordering::SeqCst);

    // 2. Pending-work gate skipping when feature is not pending (already polled recently).
    coord.pending_work.update_from_alive_response(
        &json!({
            "pendingWork": { "vmware": false, "xcpNg": false, "storageArray": false },
            "pendingWorkRefreshInMs": 60_000
        }),
        1_000,
    );
    coord
        .pending_work
        .mark_polled(ProbePendingWorkFeature::VMware, 1_000);
    coord
        .pending_work
        .mark_polled(ProbePendingWorkFeature::XcpNg, 1_000);
    coord
        .pending_work
        .mark_polled(ProbePendingWorkFeature::StorageArray, 1_000);
    assert_eq!(coord.poll_vmware_work_once(1_500).await?, 0);
    assert_eq!(coord.poll_xcp_ng_work_once(1_500).await?, 0);
    assert_eq!(coord.poll_storage_array_work_once(1_500).await?, 0);

    // Re-enable all 3 features on pending work gate.
    coord.pending_work.update_from_alive_response(
        &json!({
            "pendingWork": { "vmware": true, "xcpNg": true, "storageArray": true },
            "pendingWorkRefreshInMs": 60_000
        }),
        2_000,
    );

    // 3. Server-busy (429) triggers backoff and subsequent poll skips via is_backing_off!
    *mode.lock() = "busy".to_string();
    assert_eq!(coord.poll_vmware_work_once(2_100).await?, 0);
    assert_eq!(coord.poll_vmware_work_once(2_200).await?, 0);
    assert_eq!(coord.poll_xcp_ng_work_once(2_100).await?, 0);
    assert_eq!(coord.poll_xcp_ng_work_once(2_200).await?, 0);
    assert_eq!(coord.poll_storage_array_work_once(2_100).await?, 0);
    assert_eq!(coord.poll_storage_array_work_once(2_200).await?, 0);

    // Fresh coordinator without backoff for 500 error propagation, concurrency cap, duplicates, accepted=false, ingest 500.
    let cfg2 = cfg_for(&base_url, false)?;
    let client2 = ProbeApiClient::new(&cfg2)?;
    let coord2 = AgentlessCoordinator::new(
        cfg2,
        client2,
        ProbePendingWorkGate::default(),
        ServerBusyTracker::default(),
    );
    *mode.lock() = "err500".to_string();
    assert!(coord2.poll_vmware_work_once(10_000).await.is_err());
    assert!(coord2.poll_xcp_ng_work_once(10_000).await.is_err());
    assert!(coord2.poll_storage_array_work_once(10_000).await.is_err());

    // 4. Concurrency limit + duplicate IDs + invalid JSON + empty names + accepted=false on collection & test ingest!
    *mode.lock() = "happy".to_string();
    let v_started = coord2.poll_vmware_work_once(20_000).await?;
    assert_eq!(v_started, VMWARE_PROBE_COLLECTION_CONCURRENCY + 1);
    let _ = coord2.running_vmware_vcenter_ids();
    coord2.wait_for_vmware_tasks().await;
    assert!(coord2.running_vmware_vcenter_ids().is_empty());

    let x_started = coord2.poll_xcp_ng_work_once(20_000).await?;
    assert_eq!(x_started, XCP_NG_PROBE_COLLECTION_CONCURRENCY + 1);
    let _ = coord2.running_xcp_ng_connection_ids();
    coord2.wait_for_xcp_ng_tasks().await;
    assert!(coord2.running_xcp_ng_connection_ids().is_empty());

    let sa_started = coord2.poll_storage_array_work_once(20_000).await?;
    assert_eq!(sa_started, STORAGE_ARRAY_PROBE_COLLECTION_CONCURRENCY + 1);
    let _ = coord2.running_storage_array_connection_ids();
    coord2.wait_for_storage_array_tasks().await;
    assert!(coord2.running_storage_array_connection_ids().is_empty());

    // 5. Ingest 500 error branch on collection & test reporting.
    *mode.lock() = "happy".to_string();
    // Flip to ingest_err right after work poll would race; test deterministic ingest 500 via custom mode below:
    // Actually our server checks `first.contains("/probe/.../work")` BEFORE `cur == "ingest_err"`!
    *mode.lock() = "ingest_err".to_string();
    assert!(coord2.poll_vmware_work_once(30_000).await? >= 1);
    coord2.wait_for_vmware_tasks().await;
    assert!(coord2.poll_xcp_ng_work_once(30_000).await? >= 1);
    coord2.wait_for_xcp_ng_tasks().await;
    assert!(coord2.poll_storage_array_work_once(30_000).await? >= 1);
    coord2.wait_for_storage_array_tasks().await;

    srv.abort();
    Ok(())
}

#[tokio::test]
async fn agentless_host_data_and_openstack_pollers_cover_guards_busy_500_and_rejected_ingests(
) -> TestResult {
    let mode = Arc::new(Mutex::new("happy".to_string()));
    let mode_c = Arc::clone(&mode);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let m = Arc::clone(&mode_c);
            tokio::spawn(async move {
                let mut buf = [0u8; 32_768];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or("");
                let cur = m.lock().clone();
                let (status, body) = match cur.as_str() {
                    "busy" => (
                        "429 Too Many Requests",
                        json!({"error": "busy"}).to_string(),
                    ),
                    "err500" => (
                        "500 Internal Server Error",
                        json!({"error": "fail"}).to_string(),
                    ),
                    _ => {
                        if first.contains("/probe/host/work") {
                            ("200 OK", json!({
                                "collections": [
                                    {"bad": true},
                                    {"hostId": "h-1", "hostName": "", "protocol": "ssh", "address": "127.0.0.1", "port": 1, "username": "u"},
                                    {"hostId": "h-1", "hostName": "dup", "protocol": "ssh", "address": "127.0.0.1", "port": 1, "username": "u"}
                                ],
                                "tests": [
                                    {"bad": true},
                                    {"hostConnectionTestId": "ht-1", "protocol": "ssh", "address": "127.0.0.1", "port": 1, "username": "u"},
                                    {"hostConnectionTestId": "ht-1", "protocol": "ssh", "address": "127.0.0.1", "port": 1, "username": "u"}
                                ]
                            }).to_string())
                        } else if first.contains("/probe/data-observability/work") {
                            ("200 OK", json!({
                                "stores": [
                                    {"bad": true},
                                    {"dataStoreId": "ds-1", "engine": "postgresql", "probeConnectionVariable": "MISSING_DO_ENV"}
                                ]
                            }).to_string())
                        } else if first.contains("/probe/data-security/work") {
                            ("200 OK", json!({
                                "stores": [
                                    {"bad": true},
                                    {"dataStoreId": "dsec-1", "engine": "postgresql", "probeConnectionVariable": "MISSING_DS_ENV"}
                                ]
                            }).to_string())
                        } else if first.contains("/probe/openstack/work") {
                            ("200 OK", json!({
                                "collections": [
                                    {"bad": true},
                                    {"openStackCloudId": "oc-1", "authUrl": "http://bad"},
                                    {"openStackCloudId": "oc-1", "authUrl": "http://bad"}
                                ],
                                "tests": [
                                    {"bad": true},
                                    {"openStackCloudConnectionTestId": "oct-1", "authUrl": "http://bad"},
                                    {"openStackCloudConnectionTestId": "oct-1", "authUrl": "http://bad"}
                                ]
                            }).to_string())
                        } else if first.contains("/probe/openstack/checks/work") {
                            ("200 OK", json!({
                                "apiChecks": [
                                    {"bad": true},
                                    {"openStackCloudCheckId": "ac-1", "openStackCloudId": "oc-1", "authUrl": "http://bad"},
                                    {"openStackCloudCheckId": "ac-1", "openStackCloudId": "oc-1", "authUrl": "http://bad"}
                                ],
                                "lifecycleChecks": [
                                    {"bad": true},
                                    {"openStackCloudCheckId": "lc-1", "openStackCloudId": "oc-1", "authUrl": "http://bad", "regions": ["R1"]},
                                    {"openStackCloudCheckId": "lc-1", "openStackCloudId": "oc-1", "authUrl": "http://bad", "regions": ["R1"]}
                                ]
                            }).to_string())
                        } else if cur == "ingest_err" {
                            (
                                "500 Internal Server Error",
                                json!({"error": "ingest failed"}).to_string(),
                            )
                        } else {
                            (
                                "200 OK",
                                json!({"accepted": false, "reason": "test-rejected"}).to_string(),
                            )
                        }
                    }
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });

    let base_url = format!("http://127.0.0.1:{port}");
    let cfg = cfg_for(&base_url, false)?;
    let client = ProbeApiClient::new(&cfg)?;
    let coord = AgentlessCoordinator::new(
        cfg,
        client,
        ProbePendingWorkGate::default(),
        ServerBusyTracker::default(),
    );
    let no_env = |_name: &str| -> Option<String> { None };

    // 1. Atomic in-flight guards skip immediately
    coord.host_fetch_in_progress.store(true, Ordering::SeqCst);
    assert_eq!(coord.poll_host_work_once(1_000).await?, 0);
    coord.host_fetch_in_progress.store(false, Ordering::SeqCst);

    coord
        .data_observability_in_progress
        .store(true, Ordering::SeqCst);
    assert_eq!(coord.poll_data_observability_once(1_000, &no_env).await?, 0);
    coord
        .data_observability_in_progress
        .store(false, Ordering::SeqCst);

    coord
        .data_security_in_progress
        .store(true, Ordering::SeqCst);
    assert_eq!(coord.poll_data_security_once(1_000, &no_env).await?, 0);
    coord
        .data_security_in_progress
        .store(false, Ordering::SeqCst);

    coord
        .openstack_fetch_in_progress
        .store(true, Ordering::SeqCst);
    assert_eq!(coord.poll_openstack_work_once(1_000).await?, 0);
    coord
        .openstack_fetch_in_progress
        .store(false, Ordering::SeqCst);

    coord
        .openstack_checks_fetch_in_progress
        .store(true, Ordering::SeqCst);
    assert_eq!(coord.poll_openstack_checks_once(1_000).await?, 0);
    coord
        .openstack_checks_fetch_in_progress
        .store(false, Ordering::SeqCst);

    // 2. Pending-work gate skip
    coord.pending_work.update_from_alive_response(
        &json!({
            "pendingWork": {
                "hostCollection": false,
                "dataObservability": false,
                "dataSecurity": false,
                "openStackWork": false,
                "openStackChecks": false
            },
            "pendingWorkRefreshInMs": 60_000
        }),
        1_000,
    );
    for feat in [
        ProbePendingWorkFeature::HostCollection,
        ProbePendingWorkFeature::DataObservability,
        ProbePendingWorkFeature::DataSecurity,
        ProbePendingWorkFeature::OpenStackWork,
        ProbePendingWorkFeature::OpenStackChecks,
    ] {
        coord.pending_work.mark_polled(feat, 1_000);
    }
    assert_eq!(coord.poll_host_work_once(1_500).await?, 0);
    assert_eq!(coord.poll_data_observability_once(1_500, &no_env).await?, 0);
    assert_eq!(coord.poll_data_security_once(1_500, &no_env).await?, 0);
    assert_eq!(coord.poll_openstack_work_once(1_500).await?, 0);
    assert_eq!(coord.poll_openstack_checks_once(1_500).await?, 0);

    // 3. Re-enable & exercise 429 busy -> backoff skip!
    coord.pending_work.update_from_alive_response(
        &json!({
            "pendingWork": {
                "hostCollection": true,
                "dataObservability": true,
                "dataSecurity": true,
                "openStackWork": true,
                "openStackChecks": true
            },
            "pendingWorkRefreshInMs": 60_000
        }),
        2_000,
    );
    *mode.lock() = "busy".to_string();
    assert_eq!(coord.poll_host_work_once(2_100).await?, 0);
    assert_eq!(coord.poll_host_work_once(2_200).await?, 0);
    assert_eq!(coord.poll_data_observability_once(2_100, &no_env).await?, 0);
    assert_eq!(coord.poll_data_observability_once(2_200, &no_env).await?, 0);
    assert_eq!(coord.poll_data_security_once(2_100, &no_env).await?, 0);
    assert_eq!(coord.poll_data_security_once(2_200, &no_env).await?, 0);
    assert_eq!(coord.poll_openstack_work_once(2_100).await?, 0);
    assert_eq!(coord.poll_openstack_work_once(2_200).await?, 0);
    assert_eq!(coord.poll_openstack_checks_once(2_100).await?, 0);
    assert_eq!(coord.poll_openstack_checks_once(2_200).await?, 0);

    // 4. Fresh coordinator: 500 propagation, accepted=false & ingest 500 error reporting!
    let cfg2 = cfg_for(&base_url, false)?;
    let client2 = ProbeApiClient::new(&cfg2)?;
    let coord2 = AgentlessCoordinator::new(
        cfg2,
        client2,
        ProbePendingWorkGate::default(),
        ServerBusyTracker::default(),
    );
    *mode.lock() = "err500".to_string();
    assert!(coord2.poll_host_work_once(10_000).await.is_err());
    assert!(coord2
        .poll_data_observability_once(10_000, &no_env)
        .await
        .is_err());
    assert!(coord2
        .poll_data_security_once(10_000, &no_env)
        .await
        .is_err());
    assert!(coord2.poll_openstack_work_once(10_000).await.is_err());
    assert!(coord2.poll_openstack_checks_once(10_000).await.is_err());

    *mode.lock() = "happy".to_string();
    assert!(coord2.poll_host_work_once(20_000).await? >= 2);
    coord2.wait_for_host_tasks().await;
    assert_eq!(
        coord2.poll_data_observability_once(20_000, &no_env).await?,
        1
    );
    assert_eq!(coord2.poll_data_security_once(20_000, &no_env).await?, 1);
    assert!(coord2.poll_openstack_work_once(20_000).await? >= 2);
    coord2.wait_for_openstack_tasks().await;
    let mut check_deps = OpenStackCheckDeps::live(
        Arc::new(OpenStackBackoffMemory::default()),
        TrustedCas::default(),
    );
    check_deps.report_retry_delay = Duration::from_millis(1);
    assert!(
        coord2
            .poll_openstack_checks_once_with_deps(20_000, Arc::new(check_deps))
            .await?
            >= 2
    );
    coord2.wait_for_openstack_check_tasks().await;

    *mode.lock() = "ingest_err".to_string();
    assert!(coord2.poll_host_work_once(30_000).await? >= 2);
    coord2.wait_for_host_tasks().await;
    assert_eq!(
        coord2.poll_data_observability_once(30_000, &no_env).await?,
        1
    );
    assert_eq!(coord2.poll_data_security_once(30_000, &no_env).await?, 1);
    assert!(coord2.poll_openstack_work_once(30_000).await? >= 2);
    coord2.wait_for_openstack_tasks().await;

    srv.abort();
    Ok(())
}
