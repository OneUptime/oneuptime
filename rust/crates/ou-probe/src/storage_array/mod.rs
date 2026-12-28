//! Agentless storage array probe collector (#14260, ported from
//! `packages/Probe/Jobs/StorageArray/FetchStorageArrayWork.ts` and
//! `packages/Probe/Utils/StorageArray/*` at `9d77202ce4e`).
//!
//! Dispatches collections and connection tests by `storageSystem`:
//! - `dell.powermax` -> Dell PowerMax via Unisphere for PowerMax REST API (`powermax`)
//! - `hpe.3par` -> HPE 3PAR / Primera / Alletra 9000 via WSAPI v1 (`hpe_wsapi`)
//! - `hpe.nimble` -> HPE Alletra 6000 / 5000 & HPE Nimble Storage via REST API v1 (`hpe_nimble`)

pub mod hpe_nimble;
pub mod hpe_wsapi;
pub mod otlp;
pub mod powermax;
pub mod transport;
pub mod types;

#[cfg(test)]
mod coverage_tests;

pub use powermax::PowerMaxAlertCache;
pub use transport::{
    LiveStorageArrayTransport, StorageArrayHttpRequest, StorageArrayHttpResponse,
    StorageArrayPollerDeps, StorageArrayTransport, StorageArrayTransportError,
};
pub use types::{
    normalize_storage_array_address, StorageArrayAddress, StorageArrayAddressShape,
    StorageArrayCollectionArraySummary, StorageArrayCollectionErrorCode, StorageArrayCollectionJob,
    StorageArrayCollectionReport, StorageArrayCollectionSummary, StorageArrayConnectionTestJob,
    StorageArrayConnectionTestReport, StorageArrayPresentedCertificate,
    STORAGE_ARRAY_COLLECTION_MAX_PAYLOAD_BYTES, STORAGE_ARRAY_PROBE_COLLECTION_CONCURRENCY,
    STORAGE_ARRAY_PROBE_TEST_BATCH_SIZE, STORAGE_SYSTEM_DELL_POWERMAX, STORAGE_SYSTEM_HPE_3PAR,
    STORAGE_SYSTEM_HPE_NIMBLE,
};

use chrono::SecondsFormat;
use std::sync::Arc;

/// Persistent cross-poll state for storage array pollers (PowerMax alert cache).
#[derive(Debug, Default)]
pub struct StorageArrayPollerState {
    pub powermax_alerts: PowerMaxAlertCache,
}

impl StorageArrayPollerState {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Returns the list of `storage.system` values this probe can collect.
pub const fn supported_storage_systems() -> &'static [&'static str] {
    &[
        STORAGE_SYSTEM_DELL_POWERMAX,
        STORAGE_SYSTEM_HPE_3PAR,
        STORAGE_SYSTEM_HPE_NIMBLE,
    ]
}

fn not_supported_message(storage_system: &str) -> String {
    let label = if storage_system.is_empty() {
        "this platform"
    } else {
        storage_system
    };
    format!("This probe cannot read {label}. Update the probe to the latest OneUptime version.")
}

/// Dispatches one storage array collection job to its platform poller.
pub async fn collect_storage_array(
    job: &StorageArrayCollectionJob,
    state: &StorageArrayPollerState,
    deps: &StorageArrayPollerDeps,
) -> StorageArrayCollectionReport {
    match job.storage_system.as_str() {
        STORAGE_SYSTEM_DELL_POWERMAX => {
            powermax::collect_powermax(job, &state.powermax_alerts, deps).await
        }
        STORAGE_SYSTEM_HPE_3PAR => hpe_wsapi::collect_hpe_wsapi(job, deps).await,
        STORAGE_SYSTEM_HPE_NIMBLE => hpe_nimble::collect_hpe_nimble(job, deps).await,
        other => StorageArrayCollectionReport {
            storage_array_connection_id: job.storage_array_connection_id.clone(),
            settings_version: job.settings_version,
            collected_at: (deps.now)().to_rfc3339_opts(SecondsFormat::Millis, true),
            status: "Failed".to_string(),
            error_code: Some(StorageArrayCollectionErrorCode::PlatformNotSupported),
            error_message: Some(not_supported_message(other)),
            presented_certificate: None,
            summary: None,
            resource_metrics: None,
            duration_in_ms: 0,
        },
    }
}

/// Dispatches one storage array connection test job to its platform poller.
pub async fn test_storage_array(
    job: &StorageArrayConnectionTestJob,
    deps: &StorageArrayPollerDeps,
) -> StorageArrayConnectionTestReport {
    match job.storage_system.as_str() {
        STORAGE_SYSTEM_DELL_POWERMAX => powermax::test_powermax(job, deps).await,
        STORAGE_SYSTEM_HPE_3PAR => hpe_wsapi::test_hpe_wsapi(job, deps).await,
        STORAGE_SYSTEM_HPE_NIMBLE => hpe_nimble::test_hpe_nimble(job, deps).await,
        other => StorageArrayConnectionTestReport {
            storage_array_connection_test_id: job.storage_array_connection_test_id.clone(),
            status: "Failed".to_string(),
            error_code: Some(StorageArrayCollectionErrorCode::PlatformNotSupported),
            error_message: Some(not_supported_message(other)),
            presented_certificate: None,
            summary: None,
            duration_in_ms: 0,
        },
    }
}

/// Convenience helper for converting a collection report into wire JSON.
pub fn report_to_json(report: &StorageArrayCollectionReport) -> serde_json::Value {
    serde_json::to_value(report).unwrap_or_else(|_| {
        serde_json::json!({
            "storageArrayConnectionId": report.storage_array_connection_id,
            "settingsVersion": report.settings_version,
            "collectedAt": report.collected_at,
            "status": "Failed",
            "errorCode": "Internal",
            "errorMessage": "Failed to serialize storage array collection report.",
            "durationInMs": report.duration_in_ms,
        })
    })
}

/// Convenience helper for converting a connection test report into wire JSON.
pub fn test_report_to_json(report: &StorageArrayConnectionTestReport) -> serde_json::Value {
    serde_json::to_value(report).unwrap_or_else(|_| {
        serde_json::json!({
            "storageArrayConnectionTestId": report.storage_array_connection_test_id,
            "status": "Failed",
            "errorCode": "Internal",
            "errorMessage": "Failed to serialize storage array connection test report.",
            "durationInMs": report.duration_in_ms,
        })
    })
}

/// Creates production poller dependencies with the probe's trusted CAs and version.
pub fn production_deps(
    trusted_cas: crate::trusted_ca::TrustedCas,
    probe_version: impl Into<String>,
) -> Arc<StorageArrayPollerDeps> {
    Arc::new(StorageArrayPollerDeps::production(
        trusted_cas,
        probe_version,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::self_signed_localhost_leaf;
    use crate::trusted_ca::TrustedCas;
    use async_trait::async_trait;
    use chrono::Utc;
    use parking_lot::Mutex;
    use rustls_pki_types::CertificateDer;
    use serde_json::{json, Value};
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;
    use std::net::{IpAddr, Ipv4Addr};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;
    type MockHandlerFn =
        Arc<dyn Fn(&StorageArrayHttpRequest) -> StorageArrayHttpResponse + Send + Sync>;

    struct MockTransport {
        requests: Arc<Mutex<Vec<StorageArrayHttpRequest>>>,
        handler: MockHandlerFn,
    }

    impl std::fmt::Debug for MockTransport {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("MockTransport").finish()
        }
    }

    #[async_trait]
    impl StorageArrayTransport for MockTransport {
        async fn send(
            &self,
            request: StorageArrayHttpRequest,
        ) -> Result<StorageArrayHttpResponse, StorageArrayTransportError> {
            self.requests.lock().push(request.clone());
            Ok((self.handler)(&request))
        }
    }

    fn mock_deps(
        requests: Arc<Mutex<Vec<StorageArrayHttpRequest>>>,
        handler: MockHandlerFn,
        max_payload_bytes: usize,
    ) -> StorageArrayPollerDeps {
        StorageArrayPollerDeps {
            resolve: Arc::new(|_, _| {
                Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 5, 20))]) })
            }),
            create_transport: Arc::new(move |_, _, _| {
                Arc::new(MockTransport {
                    requests: Arc::clone(&requests),
                    handler: Arc::clone(&handler),
                })
            }),
            now: Arc::new(Utc::now),
            scope_version: "test-1.0".to_string(),
            max_payload_bytes,
            collection_timeout: None,
            test_timeout: None,
        }
    }

    fn json_resp(status: u16, body: Value) -> StorageArrayHttpResponse {
        StorageArrayHttpResponse {
            status,
            headers: BTreeMap::new(),
            body: body.to_string(),
        }
    }

    fn metric_names_from_resource(res: &Value) -> Vec<String> {
        res["scopeMetrics"][0]["metrics"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| {
                        m.get("name")
                            .and_then(Value::as_str)
                            .map(ToString::to_string)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn powermax_collect_and_test_reads_local_arrays_caches_alerts_and_skips_remote(
    ) -> TestResult {
        let requests: Arc<Mutex<Vec<StorageArrayHttpRequest>>> = Arc::default();
        let alert_detail_fetches = Arc::new(AtomicUsize::new(0));
        let alert_fetches_c = Arc::clone(&alert_detail_fetches);

        let handler: MockHandlerFn = Arc::new(move |req| {
            let p = req.path.as_str();
            if p == "/univmax/restapi/version" {
                return json_resp(
                    200,
                    json!({
                        "version": "T10.3.0.100",
                        "api_version": "103",
                        "supported_api_versions": ["101", "102", "103"]
                    }),
                );
            }
            if p == "/univmax/restapi/103/system/symmetrix" {
                return json_resp(
                    200,
                    json!({ "symmetrixId": ["000197900111", "000197900222"] }),
                );
            }
            if p == "/univmax/restapi/103/system/symmetrix/000197900111" {
                return json_resp(
                    200,
                    json!({
                        "symmetrixId": "000197900111",
                        "model": "PowerMax_8500",
                        "ucode": "6079.275.0",
                        "local": true
                    }),
                );
            }
            if p == "/univmax/restapi/103/system/symmetrix/000197900222" {
                return json_resp(
                    200,
                    json!({
                        "symmetrixId": "000197900222",
                        "model": "PowerMax_2500",
                        "local": false
                    }),
                );
            }
            if p == "/univmax/restapi/103/sloprovisioning/symmetrix/000197900111/srp" {
                return json_resp(200, json!({ "srpId": ["SRP_1"] }));
            }
            if p == "/univmax/restapi/103/sloprovisioning/symmetrix/000197900111/srp/SRP_1" {
                return json_resp(
                    200,
                    json!({
                        "srpId": "SRP_1",
                        "emulation": "FBA",
                        "srp_capacity": { "usable_total_tb": 100.0, "usable_used_tb": 40.0, "subscribed_total_tb": 120.0 },
                        "srp_efficiency": { "data_reduction_ratio_to_one": 3.5 }
                    }),
                );
            }
            if p == "/univmax/restapi/103/sloprovisioning/symmetrix/000197900111" {
                return json_resp(
                    200,
                    json!({
                        "system_capacity": { "usable_total_tb": 100.0, "usable_used_tb": 40.0, "subscribed_total_tb": 120.0 },
                        "system_efficiency": { "data_reduction_ratio_to_one": 3.5 }
                    }),
                );
            }
            if p == "/univmax/restapi/103/system/symmetrix/000197900111/health" {
                return json_resp(
                    200,
                    json!({
                        "health_score_metric": [
                            { "metric": "OVERALL", "health_score": 95, "expired": false },
                            { "metric": "OLD", "health_score": 50, "expired": true }
                        ]
                    }),
                );
            }
            if p == "/univmax/restapi/performance/Array/registrationdetails/000197900111" {
                return json_resp(
                    200,
                    json!({
                        "registrationDetailsInfo": [{
                            "diagnostic": true,
                            "realtime": true,
                            "selectedSGs": ["prod-db"]
                        }]
                    }),
                );
            }
            if p.starts_with("/univmax/rest/v1/systems/000197900111/storage-groups") {
                if p.contains("rdf_infos.states") {
                    return json_resp(
                        200,
                        json!({
                            "storage_groups": [{
                                "id": "prod-db",
                                "rdf_infos": [{
                                    "states": ["Synchronized"],
                                    "modes": ["Synchronous"],
                                    "local_rdf_group": { "id": "11" }
                                }]
                            }]
                        }),
                    );
                }
                return json_resp(
                    200,
                    json!({
                        "storage_groups": [{
                            "id": "prod-db",
                            "type": "Standalone",
                            "srp": { "id": "SRP_1" },
                            "service_level": { "id": "Diamond" },
                            "num_of_volumes": 2,
                            "cap_gb": 500.0,
                            "effective_used_capacity_gb": 200.0,
                            "data_reduction_ratio_to_one": 2.5,
                            "num_of_rdf_infos": 1
                        }],
                        "paging": { "total_instances": 1, "remaining_instances": 0 }
                    }),
                );
            }
            if p.starts_with("/univmax/rest/v1/systems/000197900111/volumes") {
                if p.contains("resume_token=tok2") {
                    return json_resp(
                        200,
                        json!({
                            "volumes": [{
                                "id": "00002",
                                "identifier": "db-log",
                                "status": "Ready",
                                "emulation": "FBA",
                                "cap_gb": 100.0,
                                "effective_used_capacity_gb": 30.0,
                                "storage_groups": [{ "id": "prod-db" }]
                            }],
                            "paging": { "total_instances": 2, "remaining_instances": 0 }
                        }),
                    );
                }
                return json_resp(
                    200,
                    json!({
                        "volumes": [{
                            "id": "00001",
                            "identifier": "db-data",
                            "status": "Ready",
                            "emulation": "FBA",
                            "cap_gb": 400.0,
                            "effective_used_capacity_gb": 170.0,
                            "storage_groups": [{ "id": "prod-db" }]
                        }],
                        "paging": { "total_instances": 2, "remaining_instances": 1, "resume_token": "tok2" }
                    }),
                );
            }
            if p.starts_with("/univmax/rest/v1/systems/000197900111/rdf-groups") {
                return json_resp(
                    200,
                    json!({
                        "rdf_groups": [{
                            "id": "11",
                            "label": "dr-link",
                            "modes": ["Synchronous"],
                            "offline": false,
                            "async": false,
                            "num_of_volumes": 2,
                            "cap_gb": 500.0,
                            "remote_rdf_group": { "id": "11", "system": { "id": "000197900222" } },
                            "ports": [{ "director": { "id": "OR-1C" }, "port_number": 2 }]
                        }]
                    }),
                );
            }
            if p.starts_with("/univmax/rest/v1/systems/000197900111/directors") {
                return json_resp(
                    200,
                    json!({
                        "directors": [
                            { "id": "FA-1D", "type": "OSHostFibreChannel", "status": "Online", "engine_number": 1, "slot_number": 4 },
                            { "id": "OR-1C", "type": "OR", "status": "Offline", "engine_number": 1, "slot_number": 3 }
                        ]
                    }),
                );
            }
            if p.starts_with("/univmax/rest/v1/systems/000197900111/ports") {
                return json_resp(
                    200,
                    json!({
                        "ports": [
                            {
                                "director": { "id": "FA-1D" },
                                "port_number": 4,
                                "protocol": "FC",
                                "port_status": "ON",
                                "negotiated_speed": 32,
                                "num_of_port_groups": 1,
                                "rx_power_level_mw": 0.45,
                                "tx_power_level_mw": 0.55
                            },
                            {
                                "director": { "id": "OR-1C" },
                                "port_number": 2,
                                "protocol": "RDF",
                                "port_status": "OFF",
                                "num_of_port_groups": 0,
                                "num_of_masking_views": 0
                            }
                        ]
                    }),
                );
            }
            if p.starts_with("/univmax/restapi/103/system/symmetrix/000197900111/alert?") {
                if p.contains("severity=CRITICAL") {
                    return json_resp(200, json!({ "alertId": ["al-99"] }));
                }
                return json_resp(200, json!({ "alertId": [] }));
            }
            if p == "/univmax/restapi/103/system/symmetrix/000197900111/alert/al-99" {
                alert_fetches_c.fetch_add(1, Ordering::SeqCst);
                return json_resp(
                    200,
                    json!({
                        "alertId": "al-99",
                        "severity": "CRITICAL",
                        "acknowledged": false,
                        "state": "NEW",
                        "description": "Director OR-1C offline",
                        "created_date_milliseconds": 1700000000000_i64
                    }),
                );
            }
            if p == "/univmax/rest/v1/systems/000197900111/performance-categories" {
                return json_resp(
                    200,
                    json!({ "performance_categories": [{ "id": "Array" }, { "id": "StorageGroup" }, { "id": "FEPort" }] }),
                );
            }
            if p == "/univmax/rest/v1/systems/000197900111/performance-categories/Array" {
                return json_resp(
                    200,
                    json!({
                        "metric_instances": [{
                            "id": "000197900111",
                            "metrics": [{
                                "timestamp": 1700000300000_i64,
                                "HostIOs": 12000.0,
                                "HostMBs": 850.0,
                                "PercentReads": 60.0,
                                "ReadResponseTime": 0.4,
                                "WriteResponseTime": 0.7,
                                "PercentHit": 92.5,
                                "PercentCacheWP": 12.0,
                                "FEUtilization": 25.0,
                                "BEUtilization": 18.0
                            }]
                        }]
                    }),
                );
            }
            if p == "/univmax/rest/v1/systems/000197900111/performance-categories/StorageGroup" {
                return json_resp(
                    200,
                    json!({
                        "metric_instances": [{
                            "id": "prod-db",
                            "metrics": [{
                                "timestamp": 1700000300000_i64,
                                "ResponseTime": 0.5,
                                "HostIOs": 9000.0,
                                "HostMBs": 600.0
                            }]
                        }]
                    }),
                );
            }
            if p == "/univmax/rest/v1/systems/000197900111/performance-categories/FEPort" {
                return json_resp(
                    200,
                    json!({
                        "metric_instances": [{
                            "id": "FA-1D:04",
                            "metrics": [{ "timestamp": 1700000300000_i64, "PercentBusy": 30.0, "IOs": 4000.0, "MBRead": 200.0, "MBWritten": 150.0 }]
                        }]
                    }),
                );
            }
            if p == "/univmax/restapi/performance/realtime/help/000197900111/StorageGroups/metrics"
            {
                return json_resp(
                    200,
                    json!({ "metricName": ["HostIOs", "HostMBs", "ReadResponseTime", "WriteResponseTime", "HostReads", "HostWrites"] }),
                );
            }
            if p == "/univmax/restapi/performance/realtime/metrics" {
                return json_resp(
                    200,
                    json!({
                        "resultList": { "result": [{
                            "timestamp": 1700000305000_i64,
                            "HostIOs": 9100.0,
                            "HostMBs": 610.0,
                            "ReadResponseTime": 0.3,
                            "WriteResponseTime": 0.8,
                            "HostReads": 5000.0,
                            "HostWrites": 4100.0
                        }]}
                    }),
                );
            }
            if p == "/univmax/restapi/performance/Volume/metrics" {
                return json_resp(
                    200,
                    json!({
                        "resultList": { "result": [{
                            "volumeId": "00001",
                            "volumeResult": [{
                                "timestamp": 1700000300000_i64,
                                "IoRate": 5000.0,
                                "HostMBs": 300.0,
                                "ResponseTime": 0.45
                            }]
                        }]}
                    }),
                );
            }
            json_resp(404, json!({ "message": format!("unmocked path {p}") }))
        });

        let deps = mock_deps(
            Arc::clone(&requests),
            handler,
            STORAGE_ARRAY_COLLECTION_MAX_PAYLOAD_BYTES,
        );
        let state = StorageArrayPollerState::new();
        let job = StorageArrayCollectionJob {
            storage_array_connection_id: "conn-pm-1".to_string(),
            connection_name: "Primary Unisphere".to_string(),
            storage_system: STORAGE_SYSTEM_DELL_POWERMAX.to_string(),
            address: "https://unisphere.lab.local:8443/univmax/".to_string(),
            username: "monitor".to_string(),
            password: "unisphere-secret-pw".to_string(),
            trusted_certificate_fingerprint: None,
            collection_interval_in_minutes: 5,
            settings_version: 3,
        };

        let report1 = collect_storage_array(&job, &state, &deps).await;
        assert_eq!(report1.status, "Succeeded");
        assert_eq!(report1.settings_version, 3);
        let summary = report1.summary.as_ref().ok_or("missing summary")?;
        assert_eq!(
            summary.server_product_name.as_deref(),
            Some("Unisphere for PowerMax")
        );
        assert_eq!(summary.api_version.as_deref(), Some("103"));
        assert_eq!(summary.arrays.len(), 2);
        assert!(summary.arrays[0].is_local && summary.arrays[0].is_collected);
        assert_eq!(summary.arrays[0].counts.get("Volume"), Some(&2));
        assert_eq!(summary.arrays[0].counts.get("StorageGroup"), Some(&1));
        assert!(!summary.arrays[1].is_local && !summary.arrays[1].is_collected);
        assert_eq!(alert_detail_fetches.load(Ordering::SeqCst), 1);

        let resources = report1
            .resource_metrics
            .as_ref()
            .ok_or("missing resourceMetrics")?;
        assert_eq!(resources.len(), 1);
        let names = metric_names_from_resource(&resources[0]);
        for expected in [
            "powermax_array_info",
            "powermax_array_capacity_usable_bytes",
            "powermax_array_iops",
            "powermax_storage_group_info",
            "powermax_storage_group_realtime_response_time_usec",
            "powermax_volume_info",
            "powermax_volume_iops",
            "powermax_director_offline",
            "powermax_port_offline",
            "powermax_srdf_group_info",
            "powermax_alert_open",
        ] {
            assert!(
                names.iter().any(|n| n == expected),
                "missing {expected} in {names:?}"
            );
        }
        // Password must never appear in report JSON
        assert!(!report_to_json(&report1)
            .to_string()
            .contains("unisphere-secret-pw"));

        // Second poll reuses cached alert detail without fetching /alert/al-99 again!
        let report2 = collect_storage_array(&job, &state, &deps).await;
        assert_eq!(report2.status, "Succeeded");
        assert_eq!(alert_detail_fetches.load(Ordering::SeqCst), 1);
        assert_eq!(state.powermax_alerts.len(), 1);

        // Connection test works cleanly too
        let test_job = StorageArrayConnectionTestJob {
            storage_array_connection_test_id: "test-pm-1".to_string(),
            storage_system: STORAGE_SYSTEM_DELL_POWERMAX.to_string(),
            address: "unisphere.lab.local".to_string(),
            username: "monitor".to_string(),
            password: "unisphere-secret-pw".to_string(),
            trusted_certificate_fingerprint: None,
        };
        let test_report = test_storage_array(&test_job, &deps).await;
        assert_eq!(test_report.status, "Succeeded");
        let ts = test_report.summary.as_ref().ok_or("missing test summary")?;
        assert_eq!(ts.arrays[0].counts.get("Volume"), Some(&2));
        Ok(())
    }

    #[tokio::test]
    async fn hpe_nimble_collects_all_endpoints_and_always_logs_out_token() -> TestResult {
        let requests: Arc<Mutex<Vec<StorageArrayHttpRequest>>> = Arc::default();
        let handler: MockHandlerFn = Arc::new(|req| {
            let p = req.path.as_str();
            if req.method == "POST" && p == "/v1/tokens" {
                return json_resp(
                    200,
                    json!({ "data": { "id": "tok-id-7", "session_token": "nimble-sess-xyz" } }),
                );
            }
            if req.method == "DELETE" && p == "/v1/tokens/tok-id-7" {
                return json_resp(200, json!({}));
            }
            if req.headers.get("X-Auth-Token").map(String::as_str) != Some("nimble-sess-xyz") {
                return json_resp(401, json!({ "messages": [{ "text": "unauthenticated" }] }));
            }
            if p.starts_with("/v1/groups/detail") {
                return json_resp(
                    200,
                    json!({
                        "data": [{
                            "id": "grp-1",
                            "name": "alletra-prod",
                            "version_current": "6.1.2.100-1048292-opt",
                            "usable_capacity_bytes": 10_000_000_000_000_i64,
                            "compressed_vol_usage_bytes": 3_000_000_000_000_i64,
                            "compressed_snap_usage_bytes": 500_000_000_000_i64,
                            "data_reduction_ratio": 4.2
                        }],
                        "totalRows": 1
                    }),
                );
            }
            if p.starts_with("/v1/arrays/detail") {
                return json_resp(
                    200,
                    json!({
                        "data": [{
                            "name": "af-01",
                            "role": "leader",
                            "serial": "AF-100200",
                            "extended_model": "Alletra 6030"
                        }],
                        "totalRows": 1
                    }),
                );
            }
            if p.starts_with("/v1/pools/detail") {
                return json_resp(
                    200,
                    json!({
                        "data": [{ "name": "default", "capacity": 10_000_000_000_000_i64, "usage": 3_500_000_000_000_i64, "all_flash": true, "dedupe_enabled": true, "vol_count": 1 }],
                        "totalRows": 1
                    }),
                );
            }
            if p.starts_with("/v1/volumes/detail") {
                return json_resp(
                    200,
                    json!({
                        "data": [{
                            "name": "vm-datastore-1",
                            "serial_number": "VOL-1",
                            "pool_name": "default",
                            "vol_state": "online",
                            "thinly_provisioned": true,
                            "dedupe_enabled": true,
                            "size": 102400,
                            "vol_usage_compressed_bytes": 20_000_000_000_i64,
                            "avg_stats_last_5mins": {
                                "read_latency": 250.0,
                                "write_latency": 420.0,
                                "read_iops": 1200.0,
                                "write_iops": 800.0,
                                "read_throughput": 90_000_000.0,
                                "write_throughput": 60_000_000.0
                            },
                            "access_control_records": [{ "initiator_group_name": "esxi-cluster" }]
                        }],
                        "totalRows": 1
                    }),
                );
            }
            if p.starts_with("/v1/initiator_groups/detail") {
                return json_resp(
                    200,
                    json!({ "data": [{ "name": "esxi-cluster", "access_protocol": "iscsi", "iscsi_initiators": [{"iqn": "iqn.1"}] }], "totalRows": 1 }),
                );
            }
            if p.starts_with("/v1/controllers/detail") {
                return json_resp(
                    200,
                    json!({ "data": [{ "name": "A", "state": "active", "power_status": "power_ok", "temperature_sensors": [{"current_value": 42.0}] }], "totalRows": 1 }),
                );
            }
            if p.starts_with("/v1/disks/detail") {
                return json_resp(
                    200,
                    json!({ "data": [{ "slot": 1, "shelf_location": "Shelf A", "state": "in use", "raid_state": "okay", "type": "ssd", "size": 3_840_000_000_000_i64 }], "totalRows": 1 }),
                );
            }
            if p.starts_with("/v1/shelves/detail") {
                return json_resp(
                    200,
                    json!({ "data": [{ "shelf_serial": "SH-1", "status": "ok", "chassis_type": "head" }], "totalRows": 1 }),
                );
            }
            if p.starts_with("/v1/network_interfaces/detail") {
                return json_resp(
                    200,
                    json!({ "data": [{ "name": "eth1a", "controller_name": "A", "nic_type": "data", "ip_list": [{"ip": "10.0.5.21"}], "link_status": "link_status_up", "link_speed": "10Gbps" }], "totalRows": 1 }),
                );
            }
            if p.starts_with("/v1/fibre_channel_ports/detail") {
                // iSCSI-only Nimble arrays return 404 here — must be silently ignored!
                return json_resp(404, json!({ "messages": [{ "text": "not found" }] }));
            }
            if p.starts_with("/v1/replication_partners/detail") {
                return json_resp(
                    200,
                    json!({ "data": [{ "name": "dr-site", "is_alive": true, "paused": false, "hostname": "dr.lab.local" }], "totalRows": 1 }),
                );
            }
            if p.starts_with("/v1/alarms/detail") {
                return json_resp(
                    200,
                    json!({
                        "data": [
                            { "id": "al-1", "status": "open", "severity": "warning", "activity": "High latency" },
                            { "id": "al-2", "status": "open", "ack_time": 1700000000, "severity": "critical", "activity": "Acked" }
                        ],
                        "totalRows": 2
                    }),
                );
            }
            json_resp(404, json!({}))
        });

        let deps = mock_deps(
            Arc::clone(&requests),
            handler,
            STORAGE_ARRAY_COLLECTION_MAX_PAYLOAD_BYTES,
        );
        let state = StorageArrayPollerState::new();
        let job = StorageArrayCollectionJob {
            storage_array_connection_id: "conn-nimble-1".to_string(),
            connection_name: "Alletra 6030".to_string(),
            storage_system: STORAGE_SYSTEM_HPE_NIMBLE.to_string(),
            address: "alletra6030.lab.local".to_string(),
            username: "guest".to_string(),
            password: "nimble-secret-password".to_string(),
            trusted_certificate_fingerprint: None,
            collection_interval_in_minutes: 5,
            settings_version: 2,
        };

        let report = collect_storage_array(&job, &state, &deps).await;
        assert_eq!(report.status, "Succeeded");
        let summary = report.summary.as_ref().ok_or("missing summary")?;
        assert_eq!(summary.arrays[0].id, "AF-100200");
        assert_eq!(summary.arrays[0].os_version.as_deref(), Some("6.1.2.100"));
        assert!(
            summary.arrays[0].warnings.is_empty(),
            "FC 404 should be ignored: {:?}",
            summary.arrays[0].warnings
        );
        let resources = report.resource_metrics.as_ref().ok_or("missing metrics")?;
        let names = metric_names_from_resource(&resources[0]);
        assert!(names.iter().any(|n| n == "hpenimble_array_latency_usec"));
        assert!(names.iter().any(|n| n == "hpenimble_volume_read_iops"));
        assert!(names.iter().any(|n| n == "hpenimble_alarm_open"));

        // Verify token logout DELETE /v1/tokens/tok-id-7 was called!
        let reqs = requests.lock();
        assert!(
            reqs.iter()
                .any(|r| r.method == "DELETE" && r.path == "/v1/tokens/tok-id-7"),
            "Nimble poller must delete its session token on exit"
        );
        assert!(!report_to_json(&report)
            .to_string()
            .contains("nimble-secret-password"));
        Ok(())
    }

    #[tokio::test]
    async fn hpe_wsapi_collects_with_fallback_skips_hidden_volumes_and_logs_out() -> TestResult {
        let requests: Arc<Mutex<Vec<StorageArrayHttpRequest>>> = Arc::default();
        let handler: MockHandlerFn = Arc::new(|req| {
            let p = req.path.as_str();
            if req.method == "GET" && p == "/api/v1" {
                return json_resp(200, json!({ "major": 1, "minor": 6, "revision": 0 }));
            }
            if req.method == "POST" && p == "/api/v1/credentials" {
                return json_resp(201, json!({ "key": "wsapi-key-42" }));
            }
            if req.method == "DELETE" && p == "/api/v1/credentials/wsapi-key-42" {
                return json_resp(200, json!({}));
            }
            if req
                .headers
                .get("X-HP3PAR-WSAPI-SessionKey")
                .map(String::as_str)
                != Some("wsapi-key-42")
            {
                return json_resp(401, json!({ "desc": "invalid session" }));
            }
            match p {
                "/api/v1/system" => json_resp(
                    200,
                    json!({
                        "serialNumber": "CZ20010099",
                        "name": "alletra9000-01",
                        "model": "HPE Alletra 9060",
                        "systemVersion": "9.4.0",
                        "masterNode": 0,
                        "onlineNodes": [0, 1],
                        "totalNodes": 2,
                        "totalCapacityMiB": 20_000_000.0,
                        "allocatedCapacityMiB": 8_000_000.0
                    }),
                ),
                "/api/v1/capacity" => json_resp(
                    200,
                    json!({
                        "allCapacity": {
                            "totalMiB": 20_000_000.0,
                            "allocated": { "totalAllocatedMiB": 8_000_000.0 },
                            "capacityEfficiency": { "dataReduction": 3.8, "compaction": 4.1 }
                        }
                    }),
                ),
                "/api/v1/systemreporter/attime/vlunstatistics/hires;groupby:VV_NAME" => {
                    // Trigger ungrouped fallback!
                    json_resp(400, json!({ "desc": "unsupported groupby" }))
                }
                "/api/v1/systemreporter/attime/vlunstatistics/hires" => json_resp(
                    200,
                    json!({
                        "members": [{
                            "vvName": "oracle-data",
                            "IO": { "read": 500.0, "write": 300.0 },
                            "KBytes": { "read": 16000.0, "write": 8000.0 },
                            "serviceTimeMS": { "read": 0.4, "write": 0.6 }
                        }]
                    }),
                ),
                "/api/v1/systemreporter/attime/portstatistics/hires" => json_resp(
                    200,
                    json!({
                        "members": [{ "portPos": { "node": 0, "slot": 1, "cardPort": 1 }, "IO": { "total": 800.0 }, "KBytes": { "read": 16000.0, "write": 8000.0 }, "busyPct": 22.0 }]
                    }),
                ),
                "/api/v1/systemreporter/attime/cpustatistics/hires" => json_resp(
                    200,
                    json!({
                        "members": [{ "node": 0, "idlePct": 70.0 }, { "node": 1, "totalPct": 35.0 }]
                    }),
                ),
                "/api/v1/cpgs" => json_resp(
                    200,
                    json!({ "members": [{ "name": "SSD_r6", "state": 1, "UsrUsage": { "totalMiB": 10_000_000.0, "usedMiB": 4_000_000.0 }, "numTPVVs": 1 }] }),
                ),
                "/api/v1/volumes" => json_resp(
                    200,
                    json!({
                        "members": [
                            { "name": ".srdata", "state": 1, "sizeMiB": 10240.0 },
                            { "name": "oracle-data", "state": 1, "provisioningType": 2, "userCPG": "SSD_r6", "sizeMiB": 1048576.0, "userSpace": { "usedMiB": 400000.0 } }
                        ]
                    }),
                ),
                "/api/v1/vluns" => {
                    json_resp(200, json!({ "members": [{ "hostname": "db-host-1" }] }))
                }
                "/api/v1/hosts" => json_resp(
                    200,
                    json!({ "members": [{ "name": "db-host-1", "persona": 11, "FCPaths": [{ "portPos": { "node": 0, "slot": 1, "cardPort": 1 } }] }] }),
                ),
                "/api/v1/nodes" => json_resp(404, json!({ "desc": "not exposed on older 3PAR" })),
                "/api/v1/physicaldisks" => json_resp(
                    200,
                    json!({ "members": [{ "id": 0, "state": 1, "type": 3, "totalSizeMiB": 3662830.0, "temperature": 31.0 }] }),
                ),
                "/api/v1/ports" => json_resp(
                    200,
                    json!({ "members": [{ "portPos": { "node": 0, "slot": 1, "cardPort": 1 }, "linkState": 4, "type": 1, "protocol": 1, "speed": 32 }] }),
                ),
                "/api/v1/remotecopygroups" => json_resp(
                    200,
                    json!({ "members": [{ "name": "rcg-prod", "targets": [{ "targetName": "dr-array", "role": 1, "mode": 1, "state": 3, "syncStatus": 3 }], "volumes": ["oracle-data"] }] }),
                ),
                "/api/v1/alerts" => json_resp(
                    200,
                    json!({ "members": [{ "id": "101", "state": 1, "severity": 1, "message": "Fan degraded" }] }),
                ),
                _ => json_resp(404, json!({})),
            }
        });

        let deps = mock_deps(
            Arc::clone(&requests),
            handler,
            STORAGE_ARRAY_COLLECTION_MAX_PAYLOAD_BYTES,
        );
        let state = StorageArrayPollerState::new();
        let job = StorageArrayCollectionJob {
            storage_array_connection_id: "conn-wsapi-1".to_string(),
            connection_name: "Alletra 9060".to_string(),
            storage_system: STORAGE_SYSTEM_HPE_3PAR.to_string(),
            address: "https://alletra9060.lab.local/api/v1".to_string(),
            username: "browse".to_string(),
            password: "wsapi-secret-password".to_string(),
            trusted_certificate_fingerprint: None,
            collection_interval_in_minutes: 5,
            settings_version: 1,
        };

        let report = collect_storage_array(&job, &state, &deps).await;
        assert_eq!(report.status, "Succeeded");
        let summary = report.summary.as_ref().ok_or("missing summary")?;
        assert_eq!(summary.arrays[0].id, "CZ20010099");
        // Hidden .srdata volume must be filtered out; synthesized 2 nodes from /api/v1/system!
        assert_eq!(summary.arrays[0].counts.get("Volume"), Some(&1));
        assert_eq!(summary.arrays[0].counts.get("Controller"), Some(&2));
        let resources = report.resource_metrics.as_ref().ok_or("missing metrics")?;
        let names = metric_names_from_resource(&resources[0]);
        assert!(names.iter().any(|n| n == "hpewsapi_array_cpu_busy_percent"));
        assert!(names.iter().any(|n| n == "hpewsapi_volume_read_iops"));
        assert!(names.iter().any(|n| n == "hpewsapi_node_cpu_busy_percent"));
        assert!(names.iter().any(|n| n == "hpewsapi_alert_open"));

        let reqs = requests.lock();
        assert!(
            reqs.iter()
                .any(|r| r.method == "DELETE" && r.path == "/api/v1/credentials/wsapi-key-42"),
            "WSAPI poller must delete its session key on exit"
        );
        assert!(!report_to_json(&report)
            .to_string()
            .contains("wsapi-secret-password"));
        Ok(())
    }

    #[tokio::test]
    async fn unknown_platform_returns_platform_not_supported() {
        let requests: Arc<Mutex<Vec<StorageArrayHttpRequest>>> = Arc::default();
        let deps = mock_deps(
            requests,
            Arc::new(|_| json_resp(500, json!({}))),
            STORAGE_ARRAY_COLLECTION_MAX_PAYLOAD_BYTES,
        );
        let state = StorageArrayPollerState::new();
        let job = StorageArrayCollectionJob {
            storage_array_connection_id: "conn-unknown".to_string(),
            connection_name: "Unknown".to_string(),
            storage_system: "netapp.ontap".to_string(),
            address: "https://ontap.lab.local".to_string(),
            username: "ro".to_string(),
            password: "pw".to_string(),
            trusted_certificate_fingerprint: None,
            collection_interval_in_minutes: 5,
            settings_version: 1,
        };
        let report = collect_storage_array(&job, &state, &deps).await;
        assert_eq!(report.status, "Failed");
        assert_eq!(
            report.error_code,
            Some(StorageArrayCollectionErrorCode::PlatformNotSupported)
        );
        assert!(report
            .error_message
            .as_deref()
            .is_some_and(|m| m.contains("netapp.ontap")));
    }

    #[tokio::test]
    async fn live_tls_refuses_untrusted_cert_before_sending_credentials_and_accepts_pin(
    ) -> TestResult {
        let (cert_der, key_der) = self_signed_localhost_leaf()?;
        let fp = {
            let digest = Sha256::digest(&cert_der);
            digest
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(":")
        };

        let server_cfg = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(cert_der)], key_der)?;
        let acceptor = TlsAcceptor::from(Arc::new(server_cfg));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let http_hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&http_hits);

        let srv = tokio::spawn(async move {
            for _ in 0..4 {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let acc = acceptor.clone();
                let hits = Arc::clone(&hits_c);
                tokio::spawn(async move {
                    if let Ok(mut tls) = acc.accept(stream).await {
                        let mut buf = [0u8; 4096];
                        if let Ok(n) = tls.read(&mut buf).await {
                            if n > 0 {
                                hits.fetch_add(1, Ordering::SeqCst);
                                let body = r#"{"major":1,"minor":6,"revision":0}"#;
                                let resp = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                    body.len(),
                                    body
                                );
                                let _ = tls.write_all(resp.as_bytes()).await;
                            }
                        }
                    }
                });
            }
        });

        let deps = StorageArrayPollerDeps {
            resolve: Arc::new(|_, _| Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]) })),
            create_transport: Arc::new(|address, pinned, fingerprint| {
                Arc::new(LiveStorageArrayTransport::new(
                    address,
                    pinned,
                    fingerprint,
                    TrustedCas::default(),
                ))
            }),
            now: Arc::new(Utc::now),
            scope_version: "test".to_string(),
            max_payload_bytes: STORAGE_ARRAY_COLLECTION_MAX_PAYLOAD_BYTES,
            collection_timeout: None,
            test_timeout: None,
        };

        // 1. Without pin: must refuse with UntrustedCertificate + presentedCertificate and 0 HTTP hits!
        let test_untrusted = StorageArrayConnectionTestJob {
            storage_array_connection_test_id: "tls-test-1".to_string(),
            storage_system: STORAGE_SYSTEM_HPE_3PAR.to_string(),
            address: format!("https://unisphere.lab.local:{port}"),
            username: "browse".to_string(),
            password: "never-send-unverified".to_string(),
            trusted_certificate_fingerprint: None,
        };
        let r1 = test_storage_array(&test_untrusted, &deps).await;
        assert_eq!(r1.status, "Failed");
        assert_eq!(
            r1.error_code,
            Some(StorageArrayCollectionErrorCode::UntrustedCertificate)
        );
        let presented = r1
            .presented_certificate
            .as_ref()
            .ok_or("missing presentedCertificate")?;
        assert_eq!(presented.fingerprint256, fp);
        assert_eq!(
            http_hits.load(Ordering::SeqCst),
            0,
            "zero HTTP requests may be written before TLS verification succeeds"
        );

        // 2. With pinned fingerprint: TLS succeeds and GET /api/v1 reaches the server!
        let test_pinned = StorageArrayConnectionTestJob {
            trusted_certificate_fingerprint: Some(fp),
            ..test_untrusted
        };
        let _r2 = test_storage_array(&test_pinned, &deps).await;
        assert!(
            http_hits.load(Ordering::SeqCst) >= 1,
            "pinned TLS must allow HTTP request to reach the management server"
        );

        srv.abort();
        Ok(())
    }
}
