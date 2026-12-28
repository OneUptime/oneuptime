use super::*;
use crate::pinned_tls::{CertRejection, PinnedHttpError, PresentedCertificate};
use crate::storage_array::powermax::read_api_version_number;
use crate::storage_array::transport::{
    classify_transport_error, resolve_storage_array_addresses, StorageArrayErrorContext,
};
use crate::storage_array::types::{encode_uri_component, json_to_bool, json_to_f64, json_to_text};
use crate::test_support::self_signed_localhost_leaf;
use crate::trusted_ca::TrustedCas;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use parking_lot::Mutex;
use rustls_pki_types::CertificateDer;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;
type RespFn = Arc<
    dyn Fn(&StorageArrayHttpRequest) -> Result<StorageArrayHttpResponse, StorageArrayTransportError>
        + Send
        + Sync,
>;

struct FnTransport {
    requests: Arc<Mutex<Vec<StorageArrayHttpRequest>>>,
    handler: RespFn,
}

impl std::fmt::Debug for FnTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FnTransport").finish()
    }
}

#[async_trait]
impl StorageArrayTransport for FnTransport {
    async fn send(
        &self,
        request: StorageArrayHttpRequest,
    ) -> Result<StorageArrayHttpResponse, StorageArrayTransportError> {
        self.requests.lock().push(request.clone());
        (self.handler)(&request)
    }
}

fn json_ok(
    status: u16,
    body: Value,
) -> Result<StorageArrayHttpResponse, StorageArrayTransportError> {
    Ok(StorageArrayHttpResponse {
        status,
        headers: BTreeMap::new(),
        body: body.to_string(),
    })
}

fn raw_ok(status: u16, body: &str) -> Result<StorageArrayHttpResponse, StorageArrayTransportError> {
    Ok(StorageArrayHttpResponse {
        status,
        headers: BTreeMap::new(),
        body: body.to_string(),
    })
}

fn make_deps(
    requests: Arc<Mutex<Vec<StorageArrayHttpRequest>>>,
    handler: RespFn,
    max_payload_bytes: usize,
    now_fn: Option<Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>>,
) -> StorageArrayPollerDeps {
    StorageArrayPollerDeps {
        resolve: Arc::new(|_, _| {
            Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 10, 10, 20))]) })
        }),
        create_transport: Arc::new(move |_, _, _| {
            Arc::new(FnTransport {
                requests: Arc::clone(&requests),
                handler: Arc::clone(&handler),
            })
        }),
        now: now_fn.unwrap_or_else(|| Arc::new(Utc::now)),
        scope_version: "test-2.0".to_string(),
        max_payload_bytes,
        collection_timeout: None,
        test_timeout: None,
    }
}

fn pm_job(address: &str) -> StorageArrayCollectionJob {
    StorageArrayCollectionJob {
        storage_array_connection_id: "pm-conn-1".to_string(),
        connection_name: "PowerMax Prod".to_string(),
        storage_system: STORAGE_SYSTEM_DELL_POWERMAX.to_string(),
        address: address.to_string(),
        username: "monitor".to_string(),
        password: "secret".to_string(),
        trusted_certificate_fingerprint: None,
        collection_interval_in_minutes: 5,
        settings_version: 3,
    }
}

fn pm_test_job(address: &str) -> StorageArrayConnectionTestJob {
    StorageArrayConnectionTestJob {
        storage_array_connection_test_id: "pm-test-1".to_string(),
        storage_system: STORAGE_SYSTEM_DELL_POWERMAX.to_string(),
        address: address.to_string(),
        username: "monitor".to_string(),
        password: "secret".to_string(),
        trusted_certificate_fingerprint: None,
    }
}

// ---------------------------------------------------------------------------
// 1. Dell PowerMax: API 103 full perf + alerts + fallbacks + API 101 + errors
// ---------------------------------------------------------------------------

#[tokio::test]
async fn powermax_covers_full_103_perf_ports_srdf_alerts_trimming_101_and_errors() -> TestResult {
    let api_ver = Arc::new(Mutex::new("103".to_string()));
    let sg_400_once = Arc::new(AtomicBool::new(true));
    let diag_enabled = Arc::new(AtomicBool::new(true));
    let perf_403 = Arc::new(AtomicBool::new(false));
    let version_mode = Arc::new(Mutex::new("ok".to_string()));
    let list_mode = Arc::new(Mutex::new("normal".to_string()));

    let av_c = Arc::clone(&api_ver);
    let sg400_c = Arc::clone(&sg_400_once);
    let diag_c = Arc::clone(&diag_enabled);
    let p403_c = Arc::clone(&perf_403);
    let vm_c = Arc::clone(&version_mode);
    let lm_c = Arc::clone(&list_mode);

    let handler: RespFn = Arc::new(move |req| {
        let p = req.path.as_str();
        let ver = av_c.lock().clone();
        if p == "/univmax/restapi/version" {
            return match vm_c.lock().as_str() {
                "401" => json_ok(401, json!({"message": "Unauthorized"})),
                "403" => json_ok(403, json!({"message": "Forbidden"})),
                "404" => json_ok(404, json!({})),
                "500" => json_ok(500, json!({"message": "Internal err"})),
                "html" => raw_ok(200, "<html>login</html>"),
                "no_ver" => json_ok(200, json!({"foo": "bar"})),
                "old" => json_ok(200, json!({"version": "T9.2.0.1", "api_version": "92"})),
                _ => json_ok(
                    200,
                    json!({
                        "version": format!("T10.{}.0.50", &ver[2..]),
                        "api_version": ver,
                        "supported_api_versions": [ver]
                    }),
                ),
            };
        }
        if p.ends_with("/system/symmetrix") {
            return match lm_c.lock().as_str() {
                "403" => json_ok(403, json!({"message": "No list"})),
                "empty" => json_ok(200, json!({"symmetrixId": []})),
                "one_remote" => json_ok(200, json!({"symmetrixId": ["000197900999"]})),
                "two_remote" => json_ok(
                    200,
                    json!({"symmetrixId": ["000197900998", "000197900999"]}),
                ),
                "forbidden_only" => json_ok(200, json!({"symmetrixId": ["000197900403"]})),
                _ => json_ok(
                    200,
                    json!({"symmetrixId": ["000197900111", "000197900403", "000197900999"]}),
                ),
            };
        }
        if p.ends_with("/system/symmetrix/000197900403") {
            return json_ok(403, json!({"message": "Array denied"}));
        }
        if p.ends_with("/system/symmetrix/000197900999")
            || p.ends_with("/system/symmetrix/000197900998")
        {
            return json_ok(
                200,
                json!({"symmetrixId": "000197900999", "model": "PowerMax_2000", "local": false}),
            );
        }
        if p.ends_with("/system/symmetrix/000197900111") {
            return json_ok(
                200,
                json!({
                    "symmetrixId": "000197900111",
                    "model": "PowerMax_8500",
                    "microcode": "6079.275.0",
                    "local": true
                }),
            );
        }
        if p.ends_with("/sloprovisioning/symmetrix/000197900111/srp") {
            return json_ok(200, json!({"srpId": ["SRP_1"]}));
        }
        if p.ends_with("/sloprovisioning/symmetrix/000197900111/srp/SRP_1") {
            return json_ok(
                200,
                json!({
                    "srpId": "SRP_1",
                    "emulation": "FBA",
                    "srp_capacity": { "usable_total_tb": 80.0, "usable_used_tb": 30.0, "subscribed_total_tb": 95.0 },
                    "srp_efficiency": { "data_reduction_ratio_to_one": 3.2 }
                }),
            );
        }
        if p.ends_with("/sloprovisioning/symmetrix/000197900111") {
            // Omit system_capacity so read_capacity falls back to summing SRPs!
            return json_ok(
                200,
                json!({"system_efficiency": { "data_reduction_ratio_to_one": 3.2 }}),
            );
        }
        if p.ends_with("/system/symmetrix/000197900111/health") {
            return json_ok(
                200,
                json!({
                    "health_score_metric": [
                        {"metric": "OVERALL", "health_score": 92, "expired": false},
                        {"metric": "EXPIRED", "health_score": 10, "expired": true}
                    ]
                }),
            );
        }
        if p.contains("/performance/Array/registrationdetails/") {
            if p403_c.load(Ordering::SeqCst) {
                return json_ok(403, json!({"message": "PerfMonitor required"}));
            }
            return json_ok(
                200,
                json!({
                    "registrationDetailsInfo": [{
                        "diagnostic": diag_c.load(Ordering::SeqCst),
                        "realtime": true,
                        "selectedSGs": "sg-prod, sg-dr"
                    }]
                }),
            );
        }
        // Storage groups (triggers 400 fallback on first call, plus SRDF state follow-up)
        if p.starts_with("/univmax/rest/v1/systems/000197900111/storage-groups") {
            if p.contains("rdf_infos.states") {
                return json_ok(
                    200,
                    json!({
                        "storage_groups": [{
                            "id": "sg-prod",
                            "rdf_infos": [{
                                "states": ["Suspended", "Synchronized"],
                                "modes": ["Asynchronous"],
                                "local_rdf_group": {"id": "11"}
                            }]
                        }]
                    }),
                );
            }
            if p.contains("data_reduction_ratio_to_one") && sg400_c.swap(false, Ordering::SeqCst) {
                return json_ok(400, json!({"message": "Unsupported select field"}));
            }
            return json_ok(
                200,
                json!({
                    "storage_groups": [
                        {
                            "id": "sg-prod",
                            "type": "Standalone",
                            "srp": {"id": "SRP_1"},
                            "service_level": {"id": "Diamond"},
                            "num_of_volumes": 2,
                            "cap_gb": 500.0,
                            "effective_used_capacity_gb": 220.0,
                            "data_reduction_ratio_to_one": 2.4,
                            "num_of_rdf_infos": 1
                        },
                        {
                            "id": "sg-dr",
                            "type": "Child",
                            "srp": "SRP_1",
                            "num_of_volumes": 1,
                            "cap_gb": 100.0,
                            "effective_used_capacity_gb": 40.0
                        }
                    ],
                    "paging": {"total_instances": 2, "remaining_instances": 0}
                }),
            );
        }
        // Volumes with `next: "/rest/..."` pagination
        if p.starts_with("/univmax/rest/v1/systems/000197900111/volumes") {
            if p.contains("page2") {
                return json_ok(
                    200,
                    json!({
                        "volumes": [{
                            "id": "00002",
                            "identifier": "vol-log",
                            "status": "Ready",
                            "emulation": "FBA",
                            "cap_gb": 100.0,
                            "effective_used_capacity_gb": 25.0,
                            "storage_groups": [{"id": "sg-prod"}]
                        }],
                        "paging": {"total_instances": 2, "remaining_instances": 0}
                    }),
                );
            }
            return json_ok(
                200,
                json!({
                    "volumes": [{
                        "id": "00001",
                        "identifier": "vol-data",
                        "status": "Ready",
                        "emulation": "FBA",
                        "cap_gb": 400.0,
                        "effective_used_capacity_gb": 180.0,
                        "storage_groups": [{"id": "sg-prod"}]
                    }],
                    "paging": {
                        "total_instances": 2,
                        "remaining_instances": 1,
                        "resume_token": "tok-v",
                        "next": "/rest/v1/systems/000197900111/volumes?page2=1"
                    }
                }),
            );
        }
        // SRDF groups (both async with lag and offline)
        if p.starts_with("/univmax/rest/v1/systems/000197900111/rdf-groups") {
            return json_ok(
                200,
                json!({
                    "rdf_groups": [
                        {
                            "id": "11",
                            "label": "async-dr",
                            "modes": ["Asynchronous"],
                            "offline": false,
                            "async": true,
                            "cap_gb": 500.0,
                            "num_of_volumes": 2,
                            "remote_rdf_group": {"id": "12", "system": {"id": "000197900999"}},
                            "rdfa_properties": {"r1_to_r2_lag_time": 12.5},
                            "ports": [{"director": {"id": "RF-1D"}, "port_number": "1"}]
                        },
                        {
                            "id": "15",
                            "label": "offline-grp",
                            "modes": ["Synchronous"],
                            "offline": true,
                            "async": false,
                            "cap_gb": 50.0,
                            "num_of_volumes": 1
                        }
                    ],
                    "paging": {"total_instances": 2, "remaining_instances": 0}
                }),
            );
        }
        // Directors (enhanced 103 + classic 101)
        if p.starts_with("/univmax/rest/v1/systems/000197900111/directors") {
            return json_ok(
                200,
                json!({
                    "directors": [
                        {"id": "FA-1D", "status": "Online", "engine_number": 1, "slot_number": 1},
                        {"id": "DF-1C", "status": "Online", "engine_number": 1, "slot_number": 2},
                        {"id": "RF-1D", "status": "Offline", "engine_number": 1, "slot_number": 3},
                        {"id": "IM-1A", "status": "Online", "engine_number": 1, "slot_number": 4}
                    ],
                    "paging": {"total_instances": 4, "remaining_instances": 0}
                }),
            );
        }
        if p.ends_with("/system/symmetrix/000197900111/director") {
            return json_ok(200, json!({"directorId": ["FA-1D", "DF-1C"]}));
        }
        if p.contains("/system/symmetrix/000197900111/director/") {
            let id = p.rsplit('/').next().unwrap_or("FA-1D");
            return json_ok(
                200,
                json!({"directorId": id, "availability": "Online", "director_slot_number": 1}),
            );
        }
        // Ports covering every protocol branch!
        if p.starts_with("/univmax/rest/v1/systems/000197900111/ports") {
            return json_ok(
                200,
                json!({
                    "ports": [
                        {"director": {"id": "FA-1D"}, "port_number": "0", "protocol": "SCSI_FC", "port_status": "ON", "negotiated_speed": 32, "num_of_masking_views": 2, "rx_power_level_mw": 0.4, "tx_power_level_mw": 0.5},
                        {"director": {"id": "FA-1D"}, "port_number": "1", "protocol": "NVMe_TCP", "nvmetcp_endpoint": true, "port_status": "OFFLINE", "max_speed": 25, "num_of_port_groups": 1},
                        {"director": {"id": "RF-1D"}, "port_number": "1", "protocol": "RDF_GigE", "type": "RDF", "port_status": "Online", "max_speed": 10},
                        {"director": {"id": "RF-1D"}, "port_number": "2", "protocol": "RDF_FC", "type": "RDF", "port_status": "ON", "max_speed": 16},
                        {"director": {"id": "FA-1D"}, "port_number": "2", "protocol": "iSCSI", "iscsi_endpoint": true, "port_status": "ON", "max_speed": 10},
                        {"director": {"id": "FA-1D"}, "port_number": "3", "protocol": "NVMe_FC", "port_status": "ON", "max_speed": 32},
                        {"director": {"id": "FA-1D"}, "port_number": "4", "protocol": "FICON", "port_status": "ON", "max_speed": 16},
                        {"director": {"id": "FA-1D"}, "port_number": "5", "protocol": "GigE", "port_status": "ON", "max_speed": 10},
                        {"director": {"id": "FA-1D"}, "port_number": "6", "type": "CustomType", "port_status": "ON"}
                    ],
                    "paging": {"total_instances": 9, "remaining_instances": 0}
                }),
            );
        }
        // Alerts: FATAL/CRITICAL/WARNING/MINOR + CLEARED + 404 skipped
        if p.contains("/system/symmetrix/000197900111/alert?") {
            if p.contains("FATAL") {
                return json_ok(
                    200,
                    json!({"alertId": ["al-crit", "al-gone", "al-cleared"]}),
                );
            }
            if p.contains("WARNING") {
                return json_ok(200, json!({"alertId": ["al-warn", "al-acked"]}));
            }
            return json_ok(200, json!({"alertId": []}));
        }
        if p.ends_with("/alert/al-crit") {
            return json_ok(
                200,
                json!({
                    "alertId": "al-crit",
                    "severity": "CRITICAL",
                    "state": "NEW",
                    "acknowledged": false,
                    "type": "HARDWARE",
                    "object": "RF-1D",
                    "object_type": "Director",
                    "description": "Director offline",
                    "created_date_milliseconds": 1_700_000_000_000_i64
                }),
            );
        }
        if p.ends_with("/alert/al-warn") {
            return json_ok(
                200,
                json!({"alertId": "al-warn", "severity": "WARNING", "state": "OPEN", "description": "Temp high"}),
            );
        }
        if p.ends_with("/alert/al-cleared") {
            return json_ok(
                200,
                json!({"alertId": "al-cleared", "severity": "CRITICAL", "state": "CLEARED"}),
            );
        }
        if p.ends_with("/alert/al-acked") {
            return json_ok(
                200,
                json!({"alertId": "al-acked", "severity": "WARNING", "acknowledged": true}),
            );
        }
        if p.ends_with("/alert/al-gone") {
            return json_ok(404, json!({"message": "Gone"}));
        }
        // Performance categories (ALL 11 categories!)
        if p.ends_with("/performance-categories") {
            if p403_c.load(Ordering::SeqCst) {
                return json_ok(403, json!({"message": "No PerfMonitor"}));
            }
            return json_ok(
                200,
                json!({
                    "performance_categories": [
                        {"id": "Array"}, {"id": "StorageGroup"}, {"id": "SRP"},
                        {"id": "FEDirector"}, {"id": "FEPort"}, {"id": "BEDirector"},
                        {"id": "BEPort"}, {"id": "RDFDirector"}, {"id": "RDFPort"},
                        {"id": "RDFA"}, {"id": "RDFS"}
                    ]
                }),
            );
        }
        if p.ends_with("/performance-categories/Array") {
            return json_ok(
                200,
                json!({"metric_instances": [{
                    "id": "000197900111",
                    "metrics": [{"timestamp": 1_700_000_000_000_i64, "HostIOs": 5000.0, "HostMBs": 400.0, "PercentReads": 60.0, "ReadResponseTime": 0.4, "WriteResponseTime": 0.6, "PercentHit": 95.0, "PercentCacheWP": 12.0, "FEUtilization": 25.0, "BEUtilization": 18.0, "RDFUtilization": 9.0}]
                }]}),
            );
        }
        if p.ends_with("/performance-categories/StorageGroup") {
            return json_ok(
                200,
                json!({"metric_instances": [{
                    "id": "sg-prod",
                    "metrics": [{"timestamp": 1_700_000_000_000_i64, "ResponseTime": 0.5, "ReadResponseTime": 0.4, "WriteResponseTime": 0.6, "HostIOs": 3000.0, "HostReads": 1800.0, "HostWrites": 1200.0, "HostMBs": 250.0, "HostMBReads": 150.0, "HostMBWritten": 100.0, "PercentHit": 90.0}]
                }]}),
            );
        }
        if p.ends_with("/performance-categories/SRP") {
            return json_ok(
                200,
                json!({"metric_instances": [{
                    "id": "SRP_1",
                    "metrics": [{"timestamp": 1_700_000_000_000_i64, "ResponseTime": 0.5, "HostIOs": 4000.0, "HostMBs": 300.0}]
                }]}),
            );
        }
        if p.ends_with("/performance-categories/FEDirector")
            || p.ends_with("/performance-categories/BEDirector")
            || p.ends_with("/performance-categories/RDFDirector")
        {
            let id = if p.ends_with("FEDirector") {
                "FA-1D"
            } else if p.ends_with("BEDirector") {
                "DF-1C"
            } else {
                "RF-1D"
            };
            return json_ok(
                200,
                json!({"metric_instances": [{
                    "id": id,
                    "metrics": [{"timestamp": 1_700_000_000_000_i64, "PercentBusy": 22.0, "HostIOs": 1000.0, "IOs": 800.0, "HostMBs": 100.0, "MBs": 80.0}]
                }]}),
            );
        }
        if p.ends_with("/performance-categories/FEPort")
            || p.ends_with("/performance-categories/BEPort")
            || p.ends_with("/performance-categories/RDFPort")
        {
            let id = if p.ends_with("RDFPort") {
                "RF-1D:1"
            } else {
                "FA-1D:0"
            };
            return json_ok(
                200,
                json!({"metric_instances": [{
                    "id": id,
                    "metrics": [{"timestamp": 1_700_000_000_000_i64, "PercentBusy": 15.0, "IOs": 600.0, "MBs": 70.0, "MBRead": 40.0, "MBWritten": 30.0}]
                }]}),
            );
        }
        if p.ends_with("/performance-categories/RDFA")
            || p.ends_with("/performance-categories/RDFS")
        {
            return json_ok(
                200,
                json!({"metric_instances": [{
                    "id": "11",
                    "metrics": [{"timestamp": 1_700_000_000_000_i64, "NumberOfCycleSwitches": 5.0, "RDF_R1_R2_Lag_Time": 4.0, "HostIOs": 500.0, "HostMBs": 45.0, "PercentCacheWP": 6.0}]
                }]}),
            );
        }
        // Realtime metrics help, SG realtime (both direct ResponseTime & derived), volume perf
        if p.contains("/performance/realtime/help/") {
            return json_ok(
                200,
                json!({"metricName": ["HostIOs", "HostMBs", "ReadResponseTime", "WriteResponseTime", "HostReads", "HostWrites"]}),
            );
        }
        if p == "/univmax/restapi/performance/realtime/metrics" {
            let is_dr = req.body.as_deref().is_some_and(|b| b.contains("sg-dr"));
            if is_dr {
                return json_ok(500, json!({"message": "RT busy"}));
            }
            return json_ok(
                200,
                json!({"resultList": {"result": [
                    {"timestamp": 1_700_000_000_000_i64, "HostIOs": 2500.0, "HostMBs": 200.0, "ReadResponseTime": 0.3, "WriteResponseTime": 0.7, "HostReads": 1500.0, "HostWrites": 1000.0}
                ]}}),
            );
        }
        if p == "/univmax/restapi/performance/Volume/metrics" {
            return json_ok(
                200,
                json!({"resultList": {"result": [{
                    "volumeId": "00001",
                    "volumeResult": [{"timestamp": 1_700_000_000_000_i64, "IoRate": 900.0, "HostMBs": 85.0, "ResponseTime": 0.45, "ReadResponseTime": 0.35, "WriteResponseTime": 0.55}]
                }]}}),
            );
        }
        raw_ok(200, "")
    });

    let reqs: Arc<Mutex<Vec<StorageArrayHttpRequest>>> = Arc::default();
    let state = StorageArrayPollerState::new();
    let deps = make_deps(
        Arc::clone(&reqs),
        Arc::clone(&handler),
        48 * 1024 * 1024,
        None,
    );

    // Full API 103 collect (exercises all 11 perf cats, realtime, volume perf, alerts, fallback, SRP cap fallback)
    let rep = collect_storage_array(&pm_job("https://uni.lab:8443"), &state, &deps).await;
    assert_eq!(rep.status, "Succeeded");
    assert_eq!(state.powermax_alerts.len(), 4);
    assert!(!state.powermax_alerts.is_empty());
    let m_json = serde_json::to_string(&rep.resource_metrics).unwrap_or_default();
    assert!(m_json.contains("powermax_array_iops"));
    assert!(m_json.contains("powermax_srdf_group_info"));
    assert!(m_json.contains("powermax_director_info"));
    assert!(m_json.contains("powermax_port_info"));
    assert!(m_json.contains("powermax_volume_iops"));
    assert!(m_json.contains("powermax_alert_open"));

    // Payload trimming: drop volumes first, then PayloadTooLarge on tiny budget
    let full_size = serde_json::to_vec(&rep.resource_metrics)
        .map(|v| v.len())
        .unwrap_or(0);
    let trim_deps = make_deps(
        Arc::clone(&reqs),
        Arc::clone(&handler),
        full_size.saturating_sub(200),
        None,
    );
    let rep_trim = collect_storage_array(&pm_job("https://uni.lab:8443"), &state, &trim_deps).await;
    assert_eq!(rep_trim.status, "Succeeded");
    assert!(rep_trim
        .summary
        .as_ref()
        .is_some_and(|s| s.warnings.iter().any(|w| w.contains("volumes"))));

    let tiny_deps = make_deps(Arc::clone(&reqs), Arc::clone(&handler), 100, None);
    let rep_tiny = collect_storage_array(&pm_job("https://uni.lab:8443"), &state, &tiny_deps).await;
    assert_eq!(
        rep_tiny.error_code,
        Some(StorageArrayCollectionErrorCode::PayloadTooLarge)
    );

    // API 101 legacy path: classic directors + derived SRDF groups + upgrade warning on collect & test
    *api_ver.lock() = "101".to_string();
    let rep_101 = collect_storage_array(&pm_job("https://uni.lab:8443"), &state, &deps).await;
    assert_eq!(rep_101.status, "Succeeded");
    assert!(rep_101
        .summary
        .as_ref()
        .is_some_and(|s| s.warnings.iter().any(|w| w.contains("10.3"))));
    let test_101 = test_storage_array(&pm_test_job("https://uni.lab:8443"), &deps).await;
    assert_eq!(test_101.status, "Succeeded");
    assert!(test_101
        .summary
        .as_ref()
        .is_some_and(|s| s.warnings.iter().any(|w| w.contains("10.3"))));

    // test_powermax with diagnostic=false warning and PerfMonitor 403 warning
    *api_ver.lock() = "103".to_string();
    diag_enabled.store(false, Ordering::SeqCst);
    let test_nodiag = test_storage_array(&pm_test_job("https://uni.lab:8443"), &deps).await;
    assert_eq!(test_nodiag.status, "Succeeded");
    assert!(test_nodiag
        .summary
        .as_ref()
        .is_some_and(|s| s.arrays.iter().any(|a| a
            .warnings
            .iter()
            .any(|w| w.contains("Performance collection is off")))));
    diag_enabled.store(true, Ordering::SeqCst);
    perf_403.store(true, Ordering::SeqCst);
    let test_p403 = test_storage_array(&pm_test_job("https://uni.lab:8443"), &deps).await;
    assert_eq!(test_p403.status, "Succeeded");
    perf_403.store(false, Ordering::SeqCst);

    // Error paths: version 401/403/404/500/html/no_ver/old, list 403/empty/remote/forbidden
    for (mode, expected) in [
        ("401", StorageArrayCollectionErrorCode::InvalidLogin),
        ("403", StorageArrayCollectionErrorCode::MissingRole),
        ("404", StorageArrayCollectionErrorCode::NotManagementServer),
        ("500", StorageArrayCollectionErrorCode::ApiError),
        ("html", StorageArrayCollectionErrorCode::NotManagementServer),
        (
            "no_ver",
            StorageArrayCollectionErrorCode::NotManagementServer,
        ),
        ("old", StorageArrayCollectionErrorCode::UnsupportedVersion),
    ] {
        *version_mode.lock() = mode.to_string();
        assert_eq!(
            collect_storage_array(&pm_job("https://uni.lab:8443"), &state, &deps)
                .await
                .error_code,
            Some(expected),
            "version_mode={mode}"
        );
    }
    *version_mode.lock() = "ok".to_string();
    for (lmode, expected) in [
        ("403", StorageArrayCollectionErrorCode::MissingRole),
        ("empty", StorageArrayCollectionErrorCode::NoArrays),
        ("one_remote", StorageArrayCollectionErrorCode::NoArrays),
        ("two_remote", StorageArrayCollectionErrorCode::NoArrays),
        (
            "forbidden_only",
            StorageArrayCollectionErrorCode::MissingRole,
        ),
    ] {
        *list_mode.lock() = lmode.to_string();
        assert_eq!(
            test_storage_array(&pm_test_job("https://uni.lab:8443"), &deps)
                .await
                .error_code,
            Some(expected),
            "list_mode={lmode}"
        );
    }
    *list_mode.lock() = "normal".to_string();
    assert_eq!(
        collect_storage_array(&pm_job("http://bad"), &state, &deps)
            .await
            .error_code,
        Some(StorageArrayCollectionErrorCode::InvalidAddress)
    );
    assert_eq!(read_api_version_number("T10.3.0.1"), Some(103));
    assert_eq!(read_api_version_number("101"), Some(101));
    assert_eq!(read_api_version_number(""), None);
    assert_eq!(read_api_version_number("invalid"), None);
    Ok(())
}

// ---------------------------------------------------------------------------
// 2. HPE WSAPI: full collection + parsers + fallbacks + test + errors
// ---------------------------------------------------------------------------

#[tokio::test]
async fn hpe_wsapi_covers_full_collect_parsers_fallbacks_test_and_errors() -> TestResult {
    let mode = Arc::new(Mutex::new("ok".to_string()));
    let no_perf = Arc::new(AtomicBool::new(false));
    let nodes_404 = Arc::new(AtomicBool::new(false));
    let m_c = Arc::clone(&mode);
    let np_c = Arc::clone(&no_perf);
    let n404_c = Arc::clone(&nodes_404);

    let handler: RespFn = Arc::new(move |req| {
        let p = req.path.as_str();
        if p == "/api/v1" {
            return match m_c.lock().as_str() {
                "401" => json_ok(401, json!({"desc": "Auth failed"})),
                "403" => json_ok(403, json!({"message": "Forbidden"})),
                "404" => json_ok(404, json!({})),
                "500" => json_ok(500, json!({"ref": "err-ref"})),
                "not_json" => raw_ok(200, "not-json"),
                "no_ver" => json_ok(200, json!({"hello": "world"})),
                "str_ver" => json_ok(200, json!({"apiVersion": "v1.6.2"})),
                "bad_major" => json_ok(200, json!({"major": 0, "minor": 5})),
                _ => json_ok(200, json!({"major": 1, "minor": 6, "revision": 1})),
            };
        }
        if p == "/api/v1/credentials" {
            return match m_c.lock().as_str() {
                "login_401" => json_ok(401, json!({"desc": "Bad password"})),
                "login_403" => json_ok(403, json!({"desc": "Locked"})),
                "login_no_key" => json_ok(200, json!({})),
                "login_arr" => json_ok(200, json!([1, 2])),
                _ => json_ok(201, json!({"key": "wsapi-key-1"})),
            };
        }
        if req.method == "DELETE" && p.starts_with("/api/v1/credentials/") {
            return raw_ok(200, "");
        }
        if p == "/api/v1/system" {
            return match m_c.lock().as_str() {
                "sys_403" => json_ok(403, json!({"desc": "No browse"})),
                "sys_empty" => json_ok(200, json!({})),
                _ => json_ok(
                    200,
                    json!({
                        "serialNumber": "CZ20250011",
                        "name": "alletra-9000",
                        "model": "HPE_Alletra_9060",
                        "systemVersion": "4.3.1",
                        "masterNode": 0,
                        "onlineNodes": [0, 1],
                        "totalNodes": 2,
                        "totalCapacityMiB": 100_000.0,
                        "freeCapacityMiB": 60_000.0,
                        "failedCapacityMiB": 0.0,
                        "capacityEfficiency": {"deduplication": 2.5, "compaction": 3.0}
                    }),
                ),
            };
        }
        if p == "/api/v1/capacity" {
            if n404_c.load(Ordering::SeqCst) {
                return json_ok(403, json!({"desc": "Denied"}));
            }
            return json_ok(
                200,
                json!({
                    "allCapacity": {
                        "totalMiB": 100_000.0,
                        "allocated": {"totalAllocatedMiB": 40_000.0},
                        "capacityEfficiency": {"dataReduction": 2.8, "compaction": 3.4}
                    }
                }),
            );
        }
        if p.contains("/vlunstatistics/hires;groupby:VV_NAME") {
            return json_ok(404, json!({"desc": "Not supported"}));
        }
        if p == "/api/v1/systemreporter/attime/vlunstatistics/hires" {
            if np_c.load(Ordering::SeqCst) {
                return json_ok(501, json!({"desc": "No SR"}));
            }
            return json_ok(
                200,
                json!({"members": [
                    {"vvName": "vol-prod", "IO": {"read": 120.0, "write": 80.0}, "KBytes": {"read": 1024.0, "write": 512.0}, "serviceTimeMS": {"read": 0.5, "write": 0.8}},
                    {"vvName": "vol-idle", "IO": {"read": 0.0, "write": 0.0}, "serviceTimeMS": {"read": 0.2, "write": 0.3}},
                    {"vvName": ".internal", "IO": {"read": 1.0}}
                ]}),
            );
        }
        if p == "/api/v1/systemreporter/attime/portstatistics/hires" {
            if np_c.load(Ordering::SeqCst) {
                return json_ok(404, json!({}));
            }
            return json_ok(
                200,
                json!({"members": [
                    {"portPos": {"node": 0, "slot": 1, "cardPort": 1}, "IO": {"read": 50.0, "write": 60.0}, "Kbytes": {"read": 500.0, "write": 600.0}, "busyPct": 14.5},
                    {"portPos": "1:1:1", "IO": {"total": 10.0}, "busyPct": 2.0}
                ]}),
            );
        }
        if p == "/api/v1/systemreporter/attime/cpustatistics/hires" {
            if np_c.load(Ordering::SeqCst) {
                return json_ok(500, json!({"desc": "SR down"}));
            }
            return json_ok(
                200,
                json!({"members": [
                    {"node": 0, "totalPct": 28.0},
                    {"node": 1, "idlePct": 80.0},
                    {"node": 2, "userPct": 10.0, "sysPct": 5.0}
                ]}),
            );
        }
        if p == "/api/v1/cpgs" {
            return json_ok(
                200,
                json!({"members": [
                    {
                        "name": "SSD_r6",
                        "domain": "prod",
                        "state": 2,
                        "failedStates": ["disk_down"],
                        "degradedStates": ["rebuild"],
                        "UsrUsage": {"totalMiB": 50000.0, "usedMiB": 25000.0},
                        "SAUsage": {"totalMiB": 1000.0, "usedMiB": 500.0},
                        "SDUsage": {"totalMiB": 2000.0, "usedMiB": 1000.0},
                        "SDGrowth": {"limitMiB": 80000.0, "LDLayout": {"RAIDType": 4, "diskPatterns": [{"diskType": 3}]}},
                        "numTPVVs": 10, "numFPVVs": 2, "numTDVVs": 5
                    }
                ]}),
            );
        }
        if p == "/api/v1/volumes" {
            return json_ok(
                200,
                json!({"members": [
                    {
                        "name": "vol-prod",
                        "wwn": "60002AC00000000000000001",
                        "state": 1,
                        "provisioningType": 2,
                        "userCPG": "SSD_r6",
                        "sizeMiB": 10240.0,
                        "userSpace": {"usedMiB": 4096.0},
                        "snapshotSpace": {"usedMiB": 512.0},
                        "adminSpace": {"usedMiB": 128.0},
                        "capacityEfficiency": {"dataReduction": 2.4}
                    },
                    {"name": ".srdata", "state": 1, "sizeMiB": 100.0}
                ]}),
            );
        }
        if p == "/api/v1/vluns" {
            return json_ok(
                200,
                json!({"members": [{"hostname": "esxi-01"}, {"hostname": "esxi-01"}]}),
            );
        }
        if p == "/api/v1/hosts" {
            return json_ok(
                200,
                json!({"members": [
                    {"name": "esxi-01", "domain": "prod", "persona": 11, "descriptors": {"os": "ESXi 8"}, "FCPaths": [{"portPos": {"node": 0, "slot": 1, "cardPort": 1}}]},
                    {"name": "esxi-02", "iSCSIPaths": [{"portPos": null}]}
                ]}),
            );
        }
        if p == "/api/v1/nodes" {
            if n404_c.load(Ordering::SeqCst) {
                return json_ok(404, json!({}));
            }
            return json_ok(
                200,
                json!({"members": [
                    {"id": 0, "name": "Node 0", "state": 1, "master": true, "model": "A9060", "version": "4.3.1"},
                    {"id": 1, "state": 2, "isMaster": false},
                    {"node": 2, "state": "offline"}
                ]}),
            );
        }
        if p == "/api/v1/physicaldisks" {
            return json_ok(
                200,
                json!({"members": [
                    {"id": "1", "state": 1, "type": 3, "totalSizeMiB": 3840000.0, "manufacturer": "HPE", "model": "MO003840", "fwVersion": "HPD1", "position": {"cage": 0, "sled": 1, "diskPos": 2}, "temperature": 31.0},
                    {"name": "PD-2", "state": 3, "type": 1, "sizeMiB": 900000.0, "vendor": "SEAGATE", "firmwareVersion": "1.0", "cage": 1, "temperature": 42.0}
                ]}),
            );
        }
        if p == "/api/v1/ports" {
            return json_ok(
                200,
                json!({"members": [
                    {"portPos": {"node": 0, "slot": 1, "cardPort": 1}, "linkState": 4, "failoverState": 4, "mode": 2, "type": 1, "protocol": 1, "speed": "32Gbps"},
                    {"node": 1, "slot": 1, "port": 1, "linkState": 5, "failoverState": 1, "mode": 2, "type": 8, "protocol": 2, "linkSpeed": "10000Mbps"},
                    {"portPos": "0:2:1", "linkState": 10, "type": 3, "speed": 16}
                ]}),
            );
        }
        if p == "/api/v1/remotecopygroups" {
            return json_ok(
                200,
                json!({"members": [
                    {"name": "rcg-prod", "targets": [{"targetName": "dr-array", "role": 1, "mode": 1, "state": 3, "syncStatus": 3}], "volumes": [{"vvName": "vol-prod"}]},
                    {"name": "rcg-broken", "targets": [{"targetName": "dr-2", "role": 1, "mode": 3, "state": 5, "syncStatus": 4}], "volumes": []}
                ]}),
            );
        }
        if p == "/api/v1/alerts" {
            return json_ok(
                200,
                json!({"members": [
                    {"id": "a1", "state": 1, "severity": 1, "component": "pd:2", "messageCode": "0x1", "message": "Disk failed"},
                    {"id": "a2", "state": "open", "severity": "warning", "resourceName": "cpg:1", "description": "CPG degraded"},
                    {"id": "a3", "state": 2, "severity": 1, "message": "Acked ignored"},
                    {"id": "a4", "state": "closed", "severity": "critical"},
                    {"id": "a5", "state": 1, "severity": 6, "message": "Info ignored"}
                ]}),
            );
        }
        json_ok(200, json!({}))
    });

    let reqs: Arc<Mutex<Vec<StorageArrayHttpRequest>>> = Arc::default();
    let state = StorageArrayPollerState::new();
    let deps = make_deps(
        Arc::clone(&reqs),
        Arc::clone(&handler),
        48 * 1024 * 1024,
        None,
    );
    let job = StorageArrayCollectionJob {
        storage_system: STORAGE_SYSTEM_HPE_3PAR.to_string(),
        address: "https://alletra.lab".to_string(),
        ..pm_job("https://alletra.lab")
    };
    let tjob = StorageArrayConnectionTestJob {
        storage_system: STORAGE_SYSTEM_HPE_3PAR.to_string(),
        address: "https://alletra.lab".to_string(),
        ..pm_test_job("https://alletra.lab")
    };

    // Full collect + test
    let rep = collect_storage_array(&job, &state, &deps).await;
    assert_eq!(rep.status, "Succeeded");
    assert!(reqs.lock().iter().any(|r| r.method == "DELETE")); // logout called!
    let trep = test_storage_array(&tjob, &deps).await;
    assert_eq!(trep.status, "Succeeded");

    // Fallback when nodes 404 & System Reporter unavailable
    no_perf.store(true, Ordering::SeqCst);
    nodes_404.store(true, Ordering::SeqCst);
    *mode.lock() = "str_ver".to_string();
    let rep_fb = collect_storage_array(&job, &state, &deps).await;
    assert_eq!(rep_fb.status, "Succeeded");
    let trep_fb = test_storage_array(&tjob, &deps).await;
    assert_eq!(trep_fb.status, "Succeeded");
    no_perf.store(false, Ordering::SeqCst);
    nodes_404.store(false, Ordering::SeqCst);

    // PayloadTooLarge
    let tiny_deps = make_deps(Arc::clone(&reqs), Arc::clone(&handler), 100, None);
    assert_eq!(
        collect_storage_array(&job, &state, &tiny_deps)
            .await
            .error_code,
        Some(StorageArrayCollectionErrorCode::PayloadTooLarge)
    );

    // Budget exceeded -> TimedOut
    let ticks = Arc::new(AtomicUsize::new(0));
    let base = Utc::now();
    let clock: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync> = Arc::new(move || {
        let n = ticks.fetch_add(1, Ordering::SeqCst) as i64;
        base + ChronoDuration::seconds(n * 400)
    });
    let mut slow_deps = make_deps(
        Arc::clone(&reqs),
        Arc::clone(&handler),
        48 * 1024 * 1024,
        Some(clock),
    );
    slow_deps.collection_timeout = Some(Duration::from_secs(10));
    assert_eq!(
        collect_storage_array(&job, &state, &slow_deps)
            .await
            .error_code,
        Some(StorageArrayCollectionErrorCode::TimedOut)
    );

    // Error paths
    for (m, expected) in [
        ("401", StorageArrayCollectionErrorCode::ApiError),
        ("403", StorageArrayCollectionErrorCode::ApiError),
        ("404", StorageArrayCollectionErrorCode::NotManagementServer),
        ("500", StorageArrayCollectionErrorCode::ApiError),
        (
            "not_json",
            StorageArrayCollectionErrorCode::NotManagementServer,
        ),
        (
            "no_ver",
            StorageArrayCollectionErrorCode::NotManagementServer,
        ),
        (
            "bad_major",
            StorageArrayCollectionErrorCode::UnsupportedVersion,
        ),
        ("login_401", StorageArrayCollectionErrorCode::InvalidLogin),
        ("login_403", StorageArrayCollectionErrorCode::InvalidLogin),
        (
            "login_no_key",
            StorageArrayCollectionErrorCode::NotManagementServer,
        ),
        (
            "login_arr",
            StorageArrayCollectionErrorCode::NotManagementServer,
        ),
        ("sys_403", StorageArrayCollectionErrorCode::MissingRole),
        ("sys_empty", StorageArrayCollectionErrorCode::NoArrays),
    ] {
        *mode.lock() = m.to_string();
        assert_eq!(
            test_storage_array(&tjob, &deps).await.error_code,
            Some(expected),
            "wsapi mode={m}"
        );
    }
    assert_eq!(
        collect_storage_array(
            &StorageArrayCollectionJob {
                address: "http://bad".into(),
                ..job
            },
            &state,
            &deps
        )
        .await
        .error_code,
        Some(StorageArrayCollectionErrorCode::InvalidAddress)
    );
    Ok(())
}

/// An HPE 3PAR whose System Reporter has no samples says that its performance is not collected,
/// and why (#18691).
#[tokio::test]
async fn an_hpe_3par_without_a_performance_sample_says_so() -> TestResult {
    let none = || json!([]);
    // What System Reporter says of the volumes, the ports and the controllers.
    let cases = [
        (false, [none(), none(), none()]),
        // Rows that measure nothing.
        (
            false,
            [
                json!([{"vvName": "vol-prod"}]),
                json!([{"portPos": "0:1:1"}]),
                json!([{"node": 0}]),
            ],
        ),
        // An idle volume is a sample.
        (
            true,
            [
                json!([{"vvName": "vol-prod", "IO": {"read": 0, "write": 0}}]),
                none(),
                none(),
            ],
        ),
        (
            true,
            [
                none(),
                json!([{"portPos": "0:1:1", "busyPct": 2.0}]),
                none(),
            ],
        ),
        (
            true,
            [none(), none(), json!([{"node": 0, "totalPct": 28.0}])],
        ),
    ];
    for (is_collected, [volumes, ports, controllers]) in cases {
        let handler: RespFn = Arc::new(move |request| {
            let members = match request.path.as_str() {
                "/api/v1" => return json_ok(200, json!({"major": 1, "minor": 6})),
                "/api/v1/credentials" => return json_ok(201, json!({"key": "wsapi-key-1"})),
                "/api/v1/system" => return json_ok(200, json!({"serialNumber": "CZ20250011"})),
                "/api/v1/volumes" => json!([{"name": "vol-prod", "sizeMiB": 1024.0}]),
                "/api/v1/ports" => json!([{"portPos": "0:1:1", "linkState": 4}]),
                path if path.contains("/vlunstatistics/") => volumes.clone(),
                path if path.contains("/portstatistics/") => ports.clone(),
                path if path.contains("/cpustatistics/") => controllers.clone(),
                _ => none(),
            };
            json_ok(200, json!({"members": members}))
        });
        let deps = make_deps(Arc::default(), handler, 48 * 1024 * 1024, None);
        let job = StorageArrayCollectionJob {
            storage_system: STORAGE_SYSTEM_HPE_3PAR.to_string(),
            ..pm_job("https://alletra.lab")
        };
        let report = collect_storage_array(&job, &StorageArrayPollerState::new(), &deps).await;
        let test_job = StorageArrayConnectionTestJob {
            storage_system: STORAGE_SYSTEM_HPE_3PAR.to_string(),
            ..pm_test_job("https://alletra.lab")
        };
        let test = test_storage_array(&test_job, &deps).await;

        for summary in [&report.summary, &test.summary] {
            let array = &summary.as_ref().ok_or("no summary")?.arrays[0];
            assert_eq!(array.is_performance_collected, Some(Some(is_collected)));
            let mut warnings = array.warnings.iter();
            let says_why = warnings.any(|warning| warning.contains("no performance samples"));
            assert_eq!(says_why, !is_collected, "{:?}", array.warnings);
        }
        let resources = report.resource_metrics.ok_or("no metrics")?;
        let metrics = resources[0]["scopeMetrics"][0]["metrics"].as_array();
        let metrics = metrics.ok_or("no metrics")?;
        let mut has_a_sample = false;
        for metric in metrics {
            let name = metric["name"].as_str().unwrap_or_default();
            if name == "hpewsapi_array_performance_collection" {
                let value = &metric["gauge"]["dataPoints"][0]["asDouble"];
                assert_eq!(value.as_f64(), Some(f64::from(u8::from(is_collected))));
            }
            has_a_sample |= name.ends_with("_iops") || name.ends_with("_busy_percent");
        }
        assert_eq!(has_a_sample, is_collected);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 3. HPE Nimble: multi-array, paging, all parsers, test & errors
// ---------------------------------------------------------------------------

#[tokio::test]
async fn hpe_nimble_covers_multi_array_paging_parsers_test_and_errors() -> TestResult {
    let mode = Arc::new(Mutex::new("ok".to_string()));
    let m_c = Arc::clone(&mode);

    let handler: RespFn = Arc::new(move |req| {
        let p = req.path.as_str();
        if p == "/v1/tokens" {
            return match m_c.lock().as_str() {
                "401" => json_ok(401, json!({"messages": [{"text": "Invalid creds"}]})),
                "403" => json_ok(403, json!({"message": "Forbidden"})),
                "404" => json_ok(404, json!({})),
                "500" => json_ok(500, json!({"error": "Boom"})),
                "not_json" => raw_ok(200, "<html>nope</html>"),
                "no_data" => json_ok(200, json!({})),
                "no_tok" => json_ok(200, json!({"data": {}})),
                _ => json_ok(
                    200,
                    json!({"data": {"id": "tok-1", "session_token": "sec-tok"}}),
                ),
            };
        }
        if req.method == "DELETE" && p.starts_with("/v1/tokens/") {
            return raw_ok(200, "");
        }
        if p.starts_with("/v1/groups/detail") {
            return match m_c.lock().as_str() {
                "grp_403" => json_ok(403, json!({"message": "No group"})),
                "no_arrays" => json_ok(200, json!({"data": []})),
                "not_obj" => json_ok(200, json!([1, 2])),
                "no_arr" => json_ok(200, json!({"foo": 1})),
                _ => json_ok(
                    200,
                    json!({"data": [{
                        "id": "grp-1",
                        "name": "nimble-prod-grp",
                        "version_current": "6.1.2.400-100000",
                        "usable_capacity_bytes": 10_000_000_000.0,
                        "compressed_vol_usage_bytes": 3_000_000_000.0,
                        "compressed_snap_usage_bytes": 1_000_000_000.0,
                        "vol_usage_uncompressed_bytes": 9_000_000_000.0,
                        "snap_usage_uncompressed_bytes": 3_000_000_000.0,
                        "compression_ratio": 2.0,
                        "dedupe_ratio": 1.5
                    }], "totalRows": 1}),
                ),
            };
        }
        if p.starts_with("/v1/arrays/detail") {
            if m_c.lock().as_str() == "no_arrays" {
                return json_ok(200, json!({"data": []}));
            }
            return json_ok(
                200,
                json!({"data": [
                    {"name": "arr-1", "serial": "AF-10001", "role": "leader", "extended_model": "HF40", "usable_capacity_bytes": 5_000_000_000.0, "vol_usage_bytes": 1_500_000_000.0, "snap_usage_bytes": 500_000_000.0, "available_bytes": 3_000_000_000.0},
                    {"name": "arr-2", "serial": "AF-10002", "role": "member", "model": "HF40", "usable_capacity_bytes": 5_000_000_000.0, "usage": 2_000_000_000.0}
                ], "totalRows": 2}),
            );
        }
        if p.starts_with("/v1/pools/detail") {
            return json_ok(
                200,
                json!({"data": [
                    {"name": "default", "capacity": 10_000_000_000.0, "free_space": 6_000_000_000.0, "all_flash": true, "dedupe_enabled": true, "vol_count": 2},
                    {"name": "archive", "capacity": 5_000_000_000.0, "usage": 1_000_000_000.0, "usage_valid": false, "vol_count": 1}
                ], "totalRows": 2}),
            );
        }
        // Volumes: 2-page pagination!
        if p.starts_with("/v1/volumes/detail") {
            if p.contains("startRow=1") {
                return json_ok(
                    200,
                    json!({"data": [{
                        "name": "vol-2",
                        "pool_name": "archive",
                        "size": 1024.0,
                        "online": false,
                        "thinly_provisioned": false,
                        "vol_usage_compressed_bytes": 500_000.0,
                        "vol_usage_uncompressed_bytes": 1_500_000.0,
                        "avg_stats_last_5mins": {"read_latency": 200.0, "write_latency": 300.0, "read_iops": 0.0, "write_iops": 0.0}
                    }], "totalRows": 2}),
                );
            }
            return json_ok(
                200,
                json!({"data": [{
                    "name": "vol-1",
                    "serial_number": "sn-v1",
                    "pool_name": "default",
                    "vol_state": "online",
                    "thinly_provisioned": true,
                    "dedupe_enabled": true,
                    "perfpolicy_name": "SQL",
                    "size": 10240.0,
                    "vol_usage_compressed_bytes": 2_000_000.0,
                    "snap_usage_compressed_bytes": 500_000.0,
                    "data_reduction_ratio": 2.5,
                    "access_control_records": [{"initiator_group_name": "ig-esx"}],
                    "avg_stats_last_5mins": {"read_latency": 350.0, "write_latency": 450.0, "read_iops": 400.0, "write_iops": 200.0, "read_throughput": 50_000_000.0, "write_throughput": 25_000_000.0}
                }], "totalRows": 2}),
            );
        }
        if p.starts_with("/v1/initiator_groups/detail") {
            return json_ok(
                200,
                json!({"data": [
                    {"name": "ig-esx", "access_protocol": "iscsi", "iscsi_initiators": [{"iqn": "iqn.1"}]},
                    {"name": "ig-fc", "fc_initiators": [{"wwpn": "aa:bb"}]},
                    {"name": "ig-custom", "access_protocol": "nvme"}
                ], "totalRows": 3}),
            );
        }
        if p.starts_with("/v1/controllers/detail") {
            return json_ok(
                200,
                json!({"data": [
                    {"name": "A", "array_name": "arr-1", "state": "active", "power_status": "power_ok", "fan_status": "fan_ok", "temp_status": "temperature_ok", "nvdimm_status": "ok", "model": "HF40", "version": "6.1.2", "temperature_sensors": [{"current_value": 36.0}]},
                    {"name": "Controller B", "array_name": "arr-1", "state": "solo", "power_status": "power_degraded", "fan_status": "fan_failed", "temp_status": "temp_warn", "battery_status": "low", "temperature_sensors": [{"value": 48.0}]},
                    {"ctrlr_side": "B", "array_name": "arr-2", "state": "offline"}
                ], "totalRows": 3}),
            );
        }
        if p.starts_with("/v1/disks/detail") {
            return json_ok(
                200,
                json!({"data": [
                    {"slot": "1", "shelf_location": "A", "array_name": "arr-1", "state": "in use", "raid_state": "okay", "type": "ssd", "is_dfc": true, "size": 1_920_000_000_000.0, "model": "SSD1", "firmware_version": "1.2", "temperature": 33.0},
                    {"serial": "DSK-FAIL", "array_name": "arr-2", "state": "valid", "raid_state": "degraded", "type": "hdd", "size": 4_000_000_000_000.0},
                    {"slot": "3", "array_name": "arr-2", "state": "failed", "raid_state": "failed"}
                ], "totalRows": 3}),
            );
        }
        if p.starts_with("/v1/shelves/detail") {
            return json_ok(
                200,
                json!({"data": [
                    {"shelf_serial": "SH-1", "array_name": "arr-1", "chassis_type": "head", "status": "ok", "psu_overall_status": "ok", "fan_overall_status": "ok", "temp_overall_status": "ok", "model_ext": "ES3", "ctrlrs": [{"ctrlr_sensors": [{"temperature": 31.0}]}]},
                    {"id": "sh-2", "array_name": "arr-2", "status": "degraded", "psu_overall_status": "psu_failed", "fan_overall_status": "warn", "temp_overall_status": "high", "model": "ES3"}
                ], "totalRows": 2}),
            );
        }
        if p.starts_with("/v1/network_interfaces/detail") {
            return json_ok(
                200,
                json!({"data": [
                    {"name": "eth1a", "array_name": "arr-1", "controller_name": "A", "is_present": true, "nic_type": "mgmt", "link_status": "link_status_up", "link_speed": "10000Mbps"},
                    {"name": "eth2a", "array_name": "arr-1", "ip_list": ["10.0.0.5"], "link_status": "link_status_down", "link_speed": "10Gbps"},
                    {"name": "eth3a", "array_name": "arr-1", "link_status": "link_status_down", "max_link_speed": 1000},
                    {"name": "eth4a", "array_name": "arr-1", "is_present": false}
                ], "totalRows": 4}),
            );
        }
        if p.starts_with("/v1/fibre_channel_ports/detail") {
            if m_c.lock().as_str() == "no_fc" {
                return json_ok(404, json!({}));
            }
            return json_ok(
                200,
                json!({"data": [
                    {"name": "fc1a", "array_name": "arr-1", "controller_name": "A", "online": true, "link_info": {"operational_status": "operational", "link_speed": "16Gbps"}},
                    {"id": "fc2a", "array_name": "arr-1", "online": true, "link_info": {"operational_status": "link_down", "max_link_speed": 32}},
                    {"name": "fc3a", "array_name": "arr-1", "online": false, "link_info": {"operational_status": "unknown"}}
                ], "totalRows": 3}),
            );
        }
        if p.starts_with("/v1/replication_partners/detail") {
            return json_ok(
                200,
                json!({"data": [
                    {"name": "dr-site", "hostname": "10.1.2.3", "partner_type": "group", "is_alive": true, "paused": false},
                    {"name": "dr-down", "repl_hostname": "10.1.2.4", "is_alive": false},
                    {"name": "dr-paused", "is_alive": true, "paused": true},
                    {"name": "dr-err", "is_alive": true, "last_sync_error": "timeout"}
                ], "totalRows": 4}),
            );
        }
        if p.starts_with("/v1/alarms/detail") {
            return json_ok(
                200,
                json!({"data": [
                    {"id": "al-1", "status": "open", "severity": "critical", "category": "hardware", "object_name": "arr-1", "activity": "PSU fault"},
                    {"curr_onset_event_id": "al-2", "status": "open", "severity": "warning", "category": "space"},
                    {"id": "al-3", "status": "closed", "severity": "critical"},
                    {"id": "al-4", "status": "open", "ack_time": 100, "severity": "critical"},
                    {"id": "al-5", "status": "open", "severity": "info"}
                ], "totalRows": 5}),
            );
        }
        json_ok(200, json!({"data": []}))
    });

    let reqs: Arc<Mutex<Vec<StorageArrayHttpRequest>>> = Arc::default();
    let state = StorageArrayPollerState::new();
    let deps = make_deps(
        Arc::clone(&reqs),
        Arc::clone(&handler),
        48 * 1024 * 1024,
        None,
    );
    let job = StorageArrayCollectionJob {
        storage_system: STORAGE_SYSTEM_HPE_NIMBLE.to_string(),
        address: "https://nimble.lab:5392".to_string(),
        ..pm_job("https://nimble.lab:5392")
    };
    let tjob = StorageArrayConnectionTestJob {
        storage_system: STORAGE_SYSTEM_HPE_NIMBLE.to_string(),
        address: "https://nimble.lab:5392".to_string(),
        ..pm_test_job("https://nimble.lab:5392")
    };

    let rep = collect_storage_array(&job, &state, &deps).await;
    assert_eq!(rep.status, "Succeeded");
    assert_eq!(
        rep.summary
            .as_ref()
            .and_then(|s| s.arrays.first())
            .and_then(|a| a.counts.get("Volume")),
        Some(&2)
    );
    let trep = test_storage_array(&tjob, &deps).await;
    assert_eq!(trep.status, "Succeeded");

    // 404 on fibre_channel_ports is silently ignored (ignore_not_found = true)
    *mode.lock() = "no_fc".to_string();
    let rep_nofc = collect_storage_array(&job, &state, &deps).await;
    assert_eq!(rep_nofc.status, "Succeeded");
    *mode.lock() = "ok".to_string();

    // PayloadTooLarge
    let tiny_deps = make_deps(Arc::clone(&reqs), Arc::clone(&handler), 100, None);
    assert_eq!(
        collect_storage_array(&job, &state, &tiny_deps)
            .await
            .error_code,
        Some(StorageArrayCollectionErrorCode::PayloadTooLarge)
    );

    // Budget exceeded -> TimedOut
    let ticks = Arc::new(AtomicUsize::new(0));
    let base = Utc::now();
    let clock: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync> = Arc::new(move || {
        let n = ticks.fetch_add(1, Ordering::SeqCst) as i64;
        base + ChronoDuration::seconds(n * 400)
    });
    let mut slow_deps = make_deps(
        Arc::clone(&reqs),
        Arc::clone(&handler),
        48 * 1024 * 1024,
        Some(clock),
    );
    slow_deps.collection_timeout = Some(Duration::from_secs(10));
    assert_eq!(
        collect_storage_array(&job, &state, &slow_deps)
            .await
            .error_code,
        Some(StorageArrayCollectionErrorCode::TimedOut)
    );

    // Error paths
    for (m, expected) in [
        ("401", StorageArrayCollectionErrorCode::InvalidLogin),
        ("403", StorageArrayCollectionErrorCode::MissingRole),
        ("404", StorageArrayCollectionErrorCode::NotManagementServer),
        ("500", StorageArrayCollectionErrorCode::ApiError),
        (
            "not_json",
            StorageArrayCollectionErrorCode::NotManagementServer,
        ),
        (
            "no_data",
            StorageArrayCollectionErrorCode::NotManagementServer,
        ),
        (
            "no_tok",
            StorageArrayCollectionErrorCode::NotManagementServer,
        ),
        ("grp_403", StorageArrayCollectionErrorCode::MissingRole),
        ("no_arrays", StorageArrayCollectionErrorCode::NoArrays),
        (
            "not_obj",
            StorageArrayCollectionErrorCode::NotManagementServer,
        ),
        (
            "no_arr",
            StorageArrayCollectionErrorCode::NotManagementServer,
        ),
    ] {
        *mode.lock() = m.to_string();
        assert_eq!(
            test_storage_array(&tjob, &deps).await.error_code,
            Some(expected),
            "nimble mode={m}"
        );
    }
    assert_eq!(
        collect_storage_array(
            &StorageArrayCollectionJob {
                address: "http://bad".into(),
                ..job
            },
            &state,
            &deps
        )
        .await
        .error_code,
        Some(StorageArrayCollectionErrorCode::InvalidAddress)
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// 4. Transport error classification, live pinned TLS, types, and dispatcher
// ---------------------------------------------------------------------------

#[tokio::test]
async fn storage_array_transport_types_and_dispatch_cover_all_branches() -> TestResult {
    // 1. All classify_transport_error variants
    let ctx = StorageArrayErrorContext {
        host: "arr.local",
        port: 8443,
        username: "mon",
        server_name: "Unisphere",
    };
    let cert = Box::new(PresentedCertificate {
        fingerprint256: "AA:BB".to_string(),
        subject: "CN=arr".to_string(),
        issuer: "CN=arr".to_string(),
        valid_from: None,
        valid_to: None,
        subject_alt_name: None,
        is_self_signed: true,
        verification_error: Some("UNTRUSTED".to_string()),
    });
    let cases = [
        (
            StorageArrayTransportError::CertificateUntrusted {
                message: "vCenter cert".to_string(),
                presented: cert.clone(),
            },
            StorageArrayCollectionErrorCode::UntrustedCertificate,
        ),
        (
            StorageArrayTransportError::CertificateChanged {
                message: "vCenter changed".to_string(),
                presented: cert,
            },
            StorageArrayCollectionErrorCode::CertificateChanged,
        ),
        (
            StorageArrayTransportError::ConnectionTimedOut("t".to_string()),
            StorageArrayCollectionErrorCode::ConnectionTimedOut,
        ),
        (
            StorageArrayTransportError::RequestTimedOut("vSphere slow".to_string()),
            StorageArrayCollectionErrorCode::TimedOut,
        ),
        (
            StorageArrayTransportError::ResponseTooLarge("vSphere huge".to_string()),
            StorageArrayCollectionErrorCode::ApiError,
        ),
        (
            StorageArrayTransportError::AddressNotFound {
                host: String::new(),
                detail: "d".to_string(),
            },
            StorageArrayCollectionErrorCode::AddressNotFound,
        ),
        (
            StorageArrayTransportError::AddressNotAllowed {
                host: "127.0.0.1".to_string(),
                detail: "d".to_string(),
            },
            StorageArrayCollectionErrorCode::AddressNotAllowed,
        ),
        (
            StorageArrayTransportError::TlsFailed("bad hs".to_string()),
            StorageArrayCollectionErrorCode::TlsFailed,
        ),
        (
            StorageArrayTransportError::ConnectionFailed {
                code: "ENOTFOUND".to_string(),
                message: "dns".to_string(),
            },
            StorageArrayCollectionErrorCode::AddressNotFound,
        ),
        (
            StorageArrayTransportError::ConnectionFailed {
                code: "ECONNREFUSED".to_string(),
                message: "refused".to_string(),
            },
            StorageArrayCollectionErrorCode::ConnectionRefused,
        ),
        (
            StorageArrayTransportError::ConnectionFailed {
                code: "ETIMEDOUT".to_string(),
                message: "to".to_string(),
            },
            StorageArrayCollectionErrorCode::ConnectionTimedOut,
        ),
        (
            StorageArrayTransportError::ConnectionFailed {
                code: "ECONNRESET".to_string(),
                message: "rst".to_string(),
            },
            StorageArrayCollectionErrorCode::ConnectionFailed,
        ),
        (
            StorageArrayTransportError::ConnectionFailed {
                code: "ERR_TLS_FAIL".to_string(),
                message: "tls".to_string(),
            },
            StorageArrayCollectionErrorCode::TlsFailed,
        ),
        (
            StorageArrayTransportError::ConnectionFailed {
                code: "OTHER".to_string(),
                message: "misc".to_string(),
            },
            StorageArrayCollectionErrorCode::ConnectionFailed,
        ),
    ];
    for (err, expected) in cases {
        let mapped = classify_transport_error(err, ctx);
        assert_eq!(mapped.code, expected);
        assert!(!mapped.message.contains("vCenter"));
        assert!(!mapped.message.contains("vSphere"));
    }

    // 2. LiveStorageArrayTransport over local self-signed HTTPS server (untrusted -> changed -> pinned OK -> refused)
    let (cert_der, key_der) = self_signed_localhost_leaf()?;
    let fp = Sha256::digest(&cert_der)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":");
    let server_cfg = Arc::new(
        rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(cert_der)], key_der)?,
    );
    let acceptor = TlsAcceptor::from(server_cfg);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let srv = tokio::spawn(async move {
        for _ in 0..3 {
            if let Ok((stream, _)) = listener.accept().await {
                let acc = acceptor.clone();
                tokio::spawn(async move {
                    if let Ok(mut tls) = acc.accept(stream).await {
                        let mut buf = [0u8; 1024];
                        let _ = tls.read(&mut buf).await;
                        let body = r#"{"ok":true}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = tls.write_all(resp.as_bytes()).await;
                        let _ = tls.shutdown().await;
                    }
                });
            }
        }
    });

    let addr = StorageArrayAddress {
        url: format!("https://localhost:{port}"),
        host: "localhost".to_string(),
        port,
        is_ip_address: false,
    };
    let req = StorageArrayHttpRequest {
        method: "GET".to_string(),
        path: "/ping".to_string(),
        headers: BTreeMap::new(),
        body: None,
    };
    let tx_untrusted = LiveStorageArrayTransport::new(
        &addr,
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        None,
        TrustedCas::default(),
    );
    assert!(matches!(
        tx_untrusted.send(req.clone()).await,
        Err(StorageArrayTransportError::CertificateUntrusted { .. })
    ));

    let tx_changed = LiveStorageArrayTransport::new(
        &addr,
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        Some("00:11:22:33".to_string()),
        TrustedCas::default(),
    );
    assert!(matches!(
        tx_changed.send(req.clone()).await,
        Err(StorageArrayTransportError::CertificateChanged { .. })
    ));

    let tx_pinned = LiveStorageArrayTransport::new(
        &addr,
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        Some(fp),
        TrustedCas::default(),
    );
    let ok = tx_pinned
        .send(req.clone())
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(ok.status, 200);
    assert!(ok.body.contains("ok"));
    let _ = srv.await;

    // Closed port -> ConnectionFailed(ECONNREFUSED)
    let closed_listener = TcpListener::bind("127.0.0.1:0").await?;
    let closed_port = closed_listener.local_addr()?.port();
    drop(closed_listener);
    let tx_refused = LiveStorageArrayTransport::new(
        &StorageArrayAddress {
            url: format!("https://localhost:{closed_port}"),
            host: "localhost".to_string(),
            port: closed_port,
            is_ip_address: false,
        },
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        None,
        TrustedCas::default(),
    );
    assert!(matches!(
        tx_refused.send(req).await,
        Err(StorageArrayTransportError::ConnectionFailed { ref code, .. }) if code == "ECONNREFUSED"
    ));

    // resolve_storage_array_addresses
    assert!(matches!(
        resolve_storage_array_addresses("", 443).await,
        Err(StorageArrayTransportError::AddressNotAllowed { .. })
    ));
    assert!(matches!(
        resolve_storage_array_addresses("127.0.0.1", 443).await,
        Err(StorageArrayTransportError::AddressNotAllowed { .. })
    ));
    assert_eq!(
        resolve_storage_array_addresses("10.1.2.3", 8443).await.ok(),
        Some(vec![IpAddr::V4(Ipv4Addr::new(10, 1, 2, 3))])
    );

    // 3. Types, JSON parsing, Debug redaction, unsupported platform dispatch
    assert_eq!(supported_storage_systems().len(), 3);
    let _ = production_deps(TrustedCas::default(), "1.0.0");
    let cj = StorageArrayCollectionJob::from_json(&json!({
        "storageArrayConnectionId": "c1",
        "connectionName": "N",
        "storageSystem": "unknown.vendor",
        "address": "10.0.0.1",
        "username": "u",
        "password": "topsecret-password",
        "trustedCertificateFingerprint": "AA:BB",
        "collectionIntervalInMinutes": 10,
        "settingsVersion": 2
    }))
    .ok_or("job parse failed")?;
    assert!(!format!("{cj:?}").contains("topsecret-password"));
    let tj = StorageArrayConnectionTestJob::from_json(&json!({
        "id": "t1",
        "storageSystem": "",
        "managementUrl": "10.0.0.1",
        "username": "u",
        "password": "topsecret-password"
    }))
    .ok_or("test job parse failed")?;
    assert!(!format!("{tj:?}").contains("topsecret-password"));

    let state = StorageArrayPollerState::new();
    let deps = StorageArrayPollerDeps::production(TrustedCas::default(), "1.0");
    let unsup_col = collect_storage_array(&cj, &state, &deps).await;
    assert_eq!(
        unsup_col.error_code,
        Some(StorageArrayCollectionErrorCode::PlatformNotSupported)
    );
    assert!(report_to_json(&unsup_col)["errorCode"] == "PlatformNotSupported");
    let unsup_test = test_storage_array(&tj, &deps).await;
    assert_eq!(
        unsup_test.error_code,
        Some(StorageArrayCollectionErrorCode::PlatformNotSupported)
    );
    assert!(test_report_to_json(&unsup_test)["errorCode"] == "PlatformNotSupported");

    for code in [
        StorageArrayCollectionErrorCode::InvalidAddress,
        StorageArrayCollectionErrorCode::AddressNotAllowed,
        StorageArrayCollectionErrorCode::AddressNotFound,
        StorageArrayCollectionErrorCode::ConnectionRefused,
        StorageArrayCollectionErrorCode::ConnectionTimedOut,
        StorageArrayCollectionErrorCode::ConnectionFailed,
        StorageArrayCollectionErrorCode::TlsFailed,
        StorageArrayCollectionErrorCode::UntrustedCertificate,
        StorageArrayCollectionErrorCode::CertificateChanged,
        StorageArrayCollectionErrorCode::NotManagementServer,
        StorageArrayCollectionErrorCode::UnsupportedVersion,
        StorageArrayCollectionErrorCode::InvalidLogin,
        StorageArrayCollectionErrorCode::MissingRole,
        StorageArrayCollectionErrorCode::NoArrays,
        StorageArrayCollectionErrorCode::ApiError,
        StorageArrayCollectionErrorCode::TimedOut,
        StorageArrayCollectionErrorCode::PayloadTooLarge,
        StorageArrayCollectionErrorCode::ProbeNotAllowed,
        StorageArrayCollectionErrorCode::ProbeNotAvailable,
        StorageArrayCollectionErrorCode::PlatformNotSupported,
        StorageArrayCollectionErrorCode::Internal,
    ] {
        assert!(!code.as_str().is_empty());
    }

    let shape = StorageArrayAddressShape {
        default_port: 8443,
        accepted_paths: &["/"],
    };
    assert!(normalize_storage_array_address("", shape).is_err());
    assert!(normalize_storage_array_address("a b", shape).is_err());
    assert!(normalize_storage_array_address("ftp://x", shape).is_err());
    assert!(normalize_storage_array_address("https://x?q=1", shape).is_err());
    assert!(normalize_storage_array_address("//10.0.0.5:8443", shape).is_ok());
    assert!(normalize_storage_array_address("https://[fd00::1]:8443", shape).is_ok());

    assert_eq!(json_to_f64(Some(&json!(" 12.5 "))), Some(12.5));
    assert_eq!(json_to_text(Some(&json!(42))), Some("42".to_string()));
    assert_eq!(json_to_text(Some(&json!(3.5))), Some("3.5".to_string()));
    assert_eq!(json_to_bool(Some(&json!("true"))), Some(true));
    assert_eq!(json_to_bool(Some(&json!("false"))), Some(false));
    assert_eq!(encode_uri_component("a/b c"), "a%2Fb%20c");

    // Suppress unused import lint if needed while verifying error types
    let _ = std::mem::size_of::<PinnedHttpError>();
    let _ = std::mem::size_of::<CertRejection>();
    let _ = Map::<String, Value>::new();
    Ok(())
}

#[tokio::test]
async fn powermax_d5_covers_perf_403_realtime_errors_and_volume_drop_upload_fitting() -> TestResult
{
    let perf_403 = Arc::new(AtomicBool::new(false));
    let rt_500 = Arc::new(AtomicBool::new(false));
    let p403_c = Arc::clone(&perf_403);
    let r500_c = Arc::clone(&rt_500);
    let reqs = Arc::new(Mutex::new(Vec::new()));
    let handler: RespFn = Arc::new(move |req| {
        let p = req.path.as_str();
        if p == "/univmax/restapi/version" || p == "/univmax/restapi/system/version" {
            return json_ok(
                200,
                json!({"version": "T10.3.0.50", "api_version": "103", "supported_api_versions": ["103"]}),
            );
        }
        if p.ends_with("/system/symmetrix") {
            return json_ok(200, json!({"symmetrixId": ["000197900111"]}));
        }
        if p.ends_with("/system/symmetrix/000197900111") {
            return json_ok(
                200,
                json!({"symmetrixId": "000197900111", "model": "PowerMax_2500", "microcode": "6079.225", "local": true}),
            );
        }
        if p.contains("/performance/Array/registrationdetails") {
            return json_ok(
                200,
                json!({"registrationDetailsInfo": [{"diagnostic": true, "realtime": true, "selectedSGs": "sg-1"}]}),
            );
        }
        if p.contains("/performance/Array/keys")
            || p.contains("/performance/Array/metrics")
            || p.contains("/performance/categories")
        {
            if p403_c.load(Ordering::SeqCst) {
                return json_ok(403, json!({"message": "Forbidden: PerfMonitor required"}));
            }
            return json_ok(500, json!({"message": "perf backend error"}));
        }
        if p.contains("/performance/StorageGroup/metrics")
            || p.contains("/performance/Volume/metrics")
        {
            if r500_c.load(Ordering::SeqCst) {
                return json_ok(500, json!({"message": "realtime unavailable"}));
            }
            return json_ok(200, json!({"resultList": {"result": []}}));
        }
        if p.contains("/performance/StorageGroup/keys") {
            return json_ok(
                200,
                json!({"storageGroupInfo": [{"storageGroupId": "sg-1"}]}),
            );
        }
        if p.starts_with("/univmax/rest/v1/systems/000197900111/volumes") {
            let mut vols = Vec::new();
            for i in 0..25 {
                vols.push(json!({
                    "id": format!("{i:05}"),
                    "identifier": format!("vol-big-{i:05}"),
                    "status": "Ready",
                    "emulation": "FBA",
                    "cap_gb": 100.0,
                    "effective_used_capacity_gb": 50.0,
                    "storage_groups": [{"id": "sg-1"}]
                }));
            }
            return json_ok(
                200,
                json!({"volumes": vols, "paging": {"total_instances": 25, "remaining_instances": 0}}),
            );
        }
        json_ok(200, json!({}))
    });

    let make_deps = |max_bytes: usize| {
        let reqs_c = Arc::clone(&reqs);
        let h_c = Arc::clone(&handler);
        StorageArrayPollerDeps {
            resolve: Arc::new(|_, _| {
                Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))]) })
            }),
            create_transport: Arc::new(move |_, _, _| {
                Arc::new(FnTransport {
                    requests: Arc::clone(&reqs_c),
                    handler: Arc::clone(&h_c),
                })
            }),
            now: Arc::new(Utc::now),
            scope_version: "18.8.0".to_string(),
            max_payload_bytes: max_bytes,
            collection_timeout: Some(Duration::from_secs(5)),
            test_timeout: Some(Duration::from_secs(5)),
        }
    };
    let job = pm_job("https://10.0.0.5:8443");

    // 1. Perf 403 warning + realtime 500 warnings + tight max_payload_bytes that forces volume metrics to be dropped!
    perf_403.store(true, Ordering::SeqCst);
    rt_500.store(true, Ordering::SeqCst);
    let state = StorageArrayPollerState::new();
    let rep_full = collect_storage_array(&job, &state, &make_deps(10_000_000)).await;
    assert_eq!(rep_full.status, "Succeeded");
    let full_size = serde_json::to_vec(&rep_full.resource_metrics)?.len();
    let rep_drop = collect_storage_array(
        &job,
        &state,
        &make_deps(full_size.saturating_sub(2_000).max(5_000)),
    )
    .await;
    assert_eq!(rep_drop.status, "Succeeded", "rep_drop={rep_drop:?}");
    let warnings = rep_drop
        .summary
        .as_ref()
        .map(|s| s.warnings.clone())
        .unwrap_or_default();
    assert!(
        warnings.iter().any(|w| w.contains("volumes")),
        "warnings={warnings:?}"
    );

    // 2. Perf 500 warning + ultra-tiny max_payload_bytes -> PayloadTooLarge!
    perf_403.store(false, Ordering::SeqCst);
    let rep_big = collect_storage_array(&job, &state, &make_deps(100)).await;
    assert_eq!(
        rep_big.error_code,
        Some(StorageArrayCollectionErrorCode::PayloadTooLarge)
    );

    // 3. UnisphereError::into_classified HTTP 401/403/500/empty-500/NotRestApi via collect_storage_array
    for (status, body, expected_code) in [
        (
            401u16,
            json!({"message": "bad auth"}).to_string(),
            StorageArrayCollectionErrorCode::InvalidLogin,
        ),
        (
            403u16,
            json!({"message": "denied"}).to_string(),
            StorageArrayCollectionErrorCode::MissingRole,
        ),
        (
            500u16,
            json!({"message": "oops"}).to_string(),
            StorageArrayCollectionErrorCode::ApiError,
        ),
        (
            502u16,
            String::new(),
            StorageArrayCollectionErrorCode::ApiError,
        ),
        (
            200u16,
            "<html>login page</html>".to_string(),
            StorageArrayCollectionErrorCode::NotManagementServer,
        ),
    ] {
        let h_err: RespFn = Arc::new(move |_| {
            Ok(StorageArrayHttpResponse {
                status,
                headers: BTreeMap::new(),
                body: body.clone(),
            })
        });
        let reqs_e = Arc::clone(&reqs);
        let deps_e = StorageArrayPollerDeps {
            resolve: Arc::new(|_, _| {
                Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))]) })
            }),
            create_transport: Arc::new(move |_, _, _| {
                Arc::new(FnTransport {
                    requests: Arc::clone(&reqs_e),
                    handler: Arc::clone(&h_err),
                })
            }),
            now: Arc::new(Utc::now),
            scope_version: "18.8.0".to_string(),
            max_payload_bytes: 1_000_000,
            collection_timeout: Some(Duration::from_secs(5)),
            test_timeout: Some(Duration::from_secs(5)),
        };
        let r = collect_storage_array(&job, &state, &deps_e).await;
        assert_eq!(r.error_code, Some(expected_code), "status={status} r={r:?}");
    }

    // 4. HPE Nimble error branches: arrays 403 -> MissingRole, empty arrays+groups -> NoArrays, bad serial -> NoArrays
    for (arr_status, arr_body, grp_body, expected) in [
        (
            403u16,
            json!({"messages": [{"text": "denied"}]}),
            json!({"data": []}),
            StorageArrayCollectionErrorCode::MissingRole,
        ),
        (
            200u16,
            json!({"data": []}),
            json!({"data": []}),
            StorageArrayCollectionErrorCode::NoArrays,
        ),
        (
            200u16,
            json!({"data": [{}]}),
            json!({"data": [{}]}),
            StorageArrayCollectionErrorCode::NoArrays,
        ),
    ] {
        let h_nim: RespFn = Arc::new(move |req| {
            if req.path.contains("/tokens") {
                return json_ok(200, json!({"data": {"session_token": "tok-nim"}}));
            }
            if req.path.contains("/groups") {
                return json_ok(200, grp_body.clone());
            }
            if req.path.contains("/arrays") {
                return json_ok(arr_status, arr_body.clone());
            }
            json_ok(200, json!({"data": []}))
        });
        let reqs_n = Arc::clone(&reqs);
        let deps_n = StorageArrayPollerDeps {
            resolve: Arc::new(|_, _| {
                Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))]) })
            }),
            create_transport: Arc::new(move |_, _, _| {
                Arc::new(FnTransport {
                    requests: Arc::clone(&reqs_n),
                    handler: Arc::clone(&h_nim),
                })
            }),
            now: Arc::new(Utc::now),
            scope_version: "18.8.0".to_string(),
            max_payload_bytes: 1_000_000,
            collection_timeout: Some(Duration::from_secs(5)),
            test_timeout: Some(Duration::from_secs(5)),
        };
        let njob = StorageArrayCollectionJob {
            storage_system: STORAGE_SYSTEM_HPE_NIMBLE.to_string(),
            address: "https://10.0.0.5:5392".to_string(),
            ..job.clone()
        };
        let nr = collect_storage_array(&njob, &state, &deps_n).await;
        assert_eq!(nr.error_code, Some(expected));
    }

    // 5. PowerMax test_storage_array covering:
    //    - count 500 warning + perf categories 403 (PerfMonitor) + API 101 warning
    //    - perf categories 500 warning + diagnostic=false warning
    //    - optional list 403/500 warnings in collect_storage_array
    //    - test_timeout -> TimedOut
    for (ver, diag, perf_st, expect_warn) in [
        ("101", true, 403u16, "PerfMonitor"),
        ("103", true, 500u16, "did not answer the performance"),
        ("103", false, 200u16, "Performance collection is off"),
    ] {
        let h_t: RespFn = Arc::new(move |req| {
            let p = req.path.as_str();
            if p == "/univmax/restapi/version" {
                return json_ok(
                    200,
                    json!({"version": format!("T10.{}.0.1", &ver[2..]), "api_version": ver, "supported_api_versions": [ver]}),
                );
            }
            if p.ends_with("/system/symmetrix") {
                return json_ok(200, json!({"symmetrixId": ["000197900111"]}));
            }
            if p.ends_with("/system/symmetrix/000197900111") {
                return json_ok(
                    200,
                    json!({"symmetrixId": "000197900111", "model": "PowerMax_2500", "microcode": "6079", "local": true}),
                );
            }
            if p.contains("/performance/Array/registrationdetails") {
                return json_ok(
                    200,
                    json!({"registrationDetailsInfo": [{"diagnostic": diag, "realtime": false}]}),
                );
            }
            if p.contains("/performance/Array/keys")
                || p.contains("/performance/categories")
                || p.contains("/performance-categories")
            {
                return json_ok(perf_st, json!({"message": "perf err"}));
            }
            if p.contains("/storage-groups") {
                return json_ok(500, json!({"message": "sg err"}));
            }
            if p.contains("/directors") || p.contains("/director") {
                return json_ok(403, json!({"message": "dir denied"}));
            }
            json_ok(200, json!({}))
        });
        let reqs_t = Arc::clone(&reqs);
        let deps_t = StorageArrayPollerDeps {
            resolve: Arc::new(|_, _| {
                Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))]) })
            }),
            create_transport: Arc::new(move |_, _, _| {
                Arc::new(FnTransport {
                    requests: Arc::clone(&reqs_t),
                    handler: Arc::clone(&h_t),
                })
            }),
            now: Arc::new(Utc::now),
            scope_version: "18.8.0".to_string(),
            max_payload_bytes: 1_000_000,
            collection_timeout: Some(Duration::from_secs(5)),
            test_timeout: Some(Duration::from_secs(5)),
        };
        let tjob = pm_test_job("https://10.0.0.5:8443");
        let trep = test_storage_array(&tjob, &deps_t).await;
        assert_eq!(trep.status, "Succeeded");
        let all_w: Vec<String> = trep
            .summary
            .as_ref()
            .map(|s| {
                let mut v = s.warnings.clone();
                for a in &s.arrays {
                    v.extend(a.warnings.clone());
                }
                v
            })
            .unwrap_or_default();
        assert!(
            all_w.iter().any(|w| w.contains(expect_warn)),
            "all_w={all_w:?}"
        );
        if ver == "103" && diag {
            let crep = collect_storage_array(&job, &state, &deps_t).await;
            assert_eq!(crep.status, "Succeeded");
            let cw: Vec<String> = crep
                .summary
                .as_ref()
                .map(|s| {
                    let mut v = s.warnings.clone();
                    for a in &s.arrays {
                        v.extend(a.warnings.clone());
                    }
                    v
                })
                .unwrap_or_default();
            assert!(cw.iter().any(|w| w.contains("Monitor role")), "cw={cw:?}");
        }
    }

    // Timeout on test_storage_array
    #[derive(Debug)]
    struct SlowPmTransport;
    #[async_trait]
    impl StorageArrayTransport for SlowPmTransport {
        async fn send(
            &self,
            _req: StorageArrayHttpRequest,
        ) -> Result<StorageArrayHttpResponse, StorageArrayTransportError> {
            tokio::time::sleep(Duration::from_millis(200)).await;
            json_ok(200, json!({}))
        }
    }
    let slow_deps = StorageArrayPollerDeps {
        resolve: Arc::new(|_, _| {
            Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))]) })
        }),
        create_transport: Arc::new(|_, _, _| Arc::new(SlowPmTransport)),
        now: Arc::new(Utc::now),
        scope_version: "18.8.0".to_string(),
        max_payload_bytes: 1_000_000,
        collection_timeout: Some(Duration::from_millis(20)),
        test_timeout: Some(Duration::from_millis(20)),
    };
    let to_rep = test_storage_array(&pm_test_job("https://10.0.0.5:8443"), &slow_deps).await;
    assert_eq!(
        to_rep.error_code,
        Some(StorageArrayCollectionErrorCode::TimedOut)
    );
    let col_to_rep = collect_storage_array(
        &pm_job("https://10.0.0.5:8443"),
        &StorageArrayPollerState::new(),
        &slow_deps,
    )
    .await;
    assert_eq!(
        col_to_rep.error_code,
        Some(StorageArrayCollectionErrorCode::TimedOut)
    );

    // PowerMax diagnostic performance per-category non-fatal 500 warning and fatal 401 abort.
    for (cat_status, expect_status) in [(500u16, "Succeeded"), (401u16, "Failed")] {
        let diag_handler: RespFn = Arc::new(move |req| {
            let p = req.path.as_str();
            if p == "/univmax/restapi/version" {
                return json_ok(
                    200,
                    json!({"version": "T10.3.0.1", "api_version": "103", "supported_api_versions": ["103"]}),
                );
            }
            if p.ends_with("/system/symmetrix") {
                return json_ok(200, json!({"symmetrixId": ["000197900111"]}));
            }
            if p.ends_with("/system/symmetrix/000197900111") {
                return json_ok(
                    200,
                    json!({"symmetrixId": "000197900111", "model": "PowerMax_2500", "microcode": "6079", "local": true}),
                );
            }
            if p.contains("/performance/Array/registrationdetails") {
                return json_ok(
                    200,
                    json!({"registrationDetailsInfo": [{"diagnostic": true, "realtime": false}]}),
                );
            }
            if p.ends_with("/performance-categories") {
                return json_ok(200, json!({"performance_categories": [{"id": "Array"}]}));
            }
            if p.contains("/performance-categories/Array") {
                return json_ok(cat_status, json!({"message": "perf fault"}));
            }
            json_ok(200, json!({}))
        });
        let diag_deps = self::make_deps(Arc::default(), diag_handler, 48 * 1024 * 1024, None);
        let rep = collect_storage_array(
            &pm_job("https://10.0.0.5:8443"),
            &StorageArrayPollerState::new(),
            &diag_deps,
        )
        .await;
        assert_eq!(rep.status, expect_status, "cat_status={cat_status}");
        if cat_status == 500 {
            let warns = rep
                .summary
                .as_ref()
                .map(|s| {
                    s.arrays
                        .iter()
                        .flat_map(|a| a.warnings.iter().cloned())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            assert!(
                warns
                    .iter()
                    .any(|w| w.contains("did not answer the Array performance")),
                "warns={warns:?}"
            );
        }
    }
    Ok(())
}
