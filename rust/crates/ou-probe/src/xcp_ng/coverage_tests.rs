use super::*;
use crate::pinned_tls::sha256_fingerprint_der;
use crate::xcp_ng::address::{XcpNgAddress, XcpNgConnectionType};
use crate::xcp_ng::errors::{
    classify_xcp_ng_error, describe_certificate_refusal, XcpNgCollectionErrorCode,
    XcpNgCollectorError, XcpNgErrorContext,
};
use crate::xcp_ng::http::{
    judge_peer_certificate, read_header, read_json_body, resolve_xcp_ng_addresses,
    XcpNgHttpRequest, XcpNgHttpResponse, XcpNgHttpTransport, XcpNgPresentedCertificate,
    XcpNgTransport, XcpNgTransportError,
};
use crate::xcp_ng::openmetrics::{
    parse_openmetrics_number, parse_openmetrics_sample_line, parse_openmetrics_text,
    unescape_openmetrics, OpenMetricsType,
};
use crate::xcp_ng::xapi_collector::{
    format_xapi_date_time, XapiClient, XapiCollector, XapiCollectorState,
};
use crate::xcp_ng::xapi_metrics::{
    build_xapi_formatted_metrics, get_xo_pool_name, index_sr_uuid_truncations, parse_rrd_legend,
    parse_rrd_number, parse_rrd_text, parse_xapi_datetime_str, serialize_tags,
    to_openmetrics_samples, to_unix_seconds, HostRrdText, XapiHostMetricsRecord, XapiHostRecord,
    XapiNetworkRecord, XapiPbdRecord, XapiPifRecord, XapiPoolRecord, XapiPoolSnapshot,
    XapiSrRecord, XapiVbdRecord, XapiVdiRecord, XapiVifRecord, XapiVmMetricsRecord, XapiVmRecord,
};
use crate::xcp_ng::xo_collector::{
    read_scrape, XenOrchestraClient, XenOrchestraCollector, XenOrchestraCollectorState,
    XenOrchestraPluginState,
};
use crate::xcp_ng::xo_rest::{
    build_xcp_ng_alarm_body, build_xo_backup_job_infos, build_xo_backup_log_filter,
    build_xo_id_filter, build_xo_path, build_xo_per_pool_time_filter, build_xo_pool_filter,
    clean_xo_text, get_xo_backups_blocker, get_xo_events_blocker, lookup_message_defaults,
    read_xo_alarms, read_xo_backup_log_summaries, read_xo_backup_run, read_xo_hosts, read_xo_ids,
    read_xo_messages, read_xo_missing_patches, read_xo_pools, read_xo_uuid, select_new_messages,
    XcpNgApiTokenSummary, XcpNgBackupWatermark, XcpNgEventsJobState, XcpNgMessageWatermark,
    XcpNgPoolEventsJobState, XcpNgPoolMessage, XcpNgTrackedBackupRun, XenOrchestraEventsReader,
    XoEventsReadRequest,
};
use async_trait::async_trait;
use chrono::{TimeZone, Utc};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

impl XcpNgCollector {
    /// Collects one XCP-ng connection using production DNS & verified TLS.
    async fn collect(
        job: &XcpNgCollectionJob,
        state: &XcpNgCollectorState,
        trusted_cas: TrustedCas,
        probe_version: &str,
    ) -> XcpNgCollectionReport {
        let deps = XcpNgCollectorDeps::production(trusted_cas, probe_version.to_string());
        Self::collect_with_deps(job, state, &deps).await
    }

    /// Tests one XCP-ng connection using production DNS & verified TLS.
    async fn test(
        job: &XcpNgConnectionTestJob,
        trusted_cas: TrustedCas,
        probe_version: &str,
    ) -> XcpNgConnectionTestReport {
        let deps = XcpNgCollectorDeps::production(trusted_cas, probe_version.to_string());
        Self::test_with_deps(job, &deps).await
    }
}

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

fn ts(secs: i64) -> chrono::DateTime<Utc> {
    Utc.timestamp_opt(secs, 0).single().unwrap_or_else(Utc::now)
}

fn json_resp(status: u16, body: Value) -> XcpNgHttpResponse {
    let mut headers = BTreeMap::new();
    headers.insert(
        "content-type".to_string(),
        vec!["application/json".to_string()],
    );
    XcpNgHttpResponse {
        status,
        headers,
        body: body.to_string(),
    }
}

fn plain_resp(status: u16, body: &str) -> XcpNgHttpResponse {
    let mut headers = BTreeMap::new();
    headers.insert("content-type".to_string(), vec!["text/plain".to_string()]);
    XcpNgHttpResponse {
        status,
        headers,
        body: body.to_string(),
    }
}

#[derive(Debug)]
struct ScriptedXcpTransport {
    responses: Mutex<Vec<Result<XcpNgHttpResponse, XcpNgTransportError>>>,
}

impl ScriptedXcpTransport {
    fn new(responses: Vec<Result<XcpNgHttpResponse, XcpNgTransportError>>) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(responses),
        })
    }
}

#[async_trait]
impl XcpNgTransport for ScriptedXcpTransport {
    async fn send(&self, _req: XcpNgHttpRequest) -> Result<XcpNgHttpResponse, XcpNgTransportError> {
        let mut q = self.responses.lock();
        if q.is_empty() {
            return Err(XcpNgTransportError::ConnectionRefused("empty".to_string()));
        }
        q.remove(0)
    }
}

// ---------------------------------------------------------------------------
// 1. xapi_metrics.rs: every host metric, every VM metric, SR/VDI/power/helpers
// ---------------------------------------------------------------------------

#[test]
fn xapi_metrics_covers_all_rrd_metrics_helpers_fallbacks_and_power_split() {
    // Legend parsing
    assert!(parse_rrd_legend("AVERAGE:host:h1:loadavg").is_some());
    assert!(parse_rrd_legend("MIN:sr:s1:x").is_some());
    assert!(parse_rrd_legend("lower:host:h1:x").is_none());
    assert!(parse_rrd_legend("AVERAGE:other:h1:x").is_none());
    assert!(parse_rrd_legend("AVERAGE:host::x").is_none());
    assert!(parse_rrd_legend("AVERAGE:host:h1:").is_none());
    assert!(parse_rrd_legend("bad").is_none());

    // Number parsing
    assert_eq!(parse_rrd_number(&json!(42.5)), Some(42.5));
    assert_eq!(parse_rrd_number(&json!(" 12.5 ")), Some(12.5));
    assert_eq!(parse_rrd_number(&json!("")), None);
    assert_eq!(parse_rrd_number(&json!("NaN")), None);
    assert_eq!(parse_rrd_number(&json!(null)), None);

    // Pre-23.31 RRD JSON with bare NaN, Infinity, -Infinity & escaped string
    let rrd_raw = r#"{"meta":{"legend":["escaped \"NaN\" text","AVERAGE:host:h1:loadavg"]},"data":[{"t":"1700000000","values":[NaN, Infinity, -Infinity, 1.5]}]}"#;
    let parsed_rrd = parse_rrd_text(rrd_raw);
    assert!(parsed_rrd.is_some());
    assert!(parse_rrd_text("not json").is_none());
    assert!(parse_rrd_text("[]").is_none());
    assert!(parse_rrd_text(r#"{"data": [NaN], "note": "\é"}"#).is_none());
    let updates =
        r#"{"meta": {"legend": ["AVERAGE:sr:\"диск\"\\"]}, "data": [{"t": 1, "values": [NaN]}]}"#;
    let legend = parse_rrd_text(updates).map(|updates| updates.legend);
    assert_eq!(legend, Some(vec![r#"AVERAGE:sr:"диск"\"#.to_string()]));

    // SR UUID truncation collisions & short UUIDs
    let mut trunc_idx = HashMap::new();
    index_sr_uuid_truncations("short", &mut trunc_idx);
    index_sr_uuid_truncations("12345678-aaaa-bbbb-cccc-000000000001", &mut trunc_idx);
    index_sr_uuid_truncations("12345678-dddd-eeee-ffff-000000000002", &mut trunc_idx);
    assert_eq!(trunc_idx.get("12345678"), Some(&None)); // prefix collided -> None
    assert_eq!(
        trunc_idx.get("00000001"),
        Some(&Some("12345678-aaaa-bbbb-cccc-000000000001".to_string()))
    );
    // A truncation that would cut a letter in two names nothing.
    let mut trunc_idx = HashMap::new();
    index_sr_uuid_truncations("1234567é90123456789é", &mut trunc_idx);
    assert!(trunc_idx.contains_key("456789é"));
    assert_eq!(trunc_idx.len(), 7);

    // DateTime parsers
    assert_eq!(to_unix_seconds(None), None);
    assert_eq!(to_unix_seconds(Some("  ")), None);
    assert_eq!(to_unix_seconds(Some("0")), None);
    assert_eq!(to_unix_seconds(Some("1700000000")), Some(1_700_000_000));
    assert!(parse_xapi_datetime_str("").is_none());
    assert!(parse_xapi_datetime_str("20261126T04:20:30Z").is_some());
    assert!(parse_xapi_datetime_str("20261126T04:20:30+0200").is_some());
    assert!(parse_xapi_datetime_str("20261126T04:20:30+02:00").is_some());
    assert!(parse_xapi_datetime_str("20261126T04:20:30").is_some());
    assert!(parse_xapi_datetime_str("20261126T04:20:30+0é0").is_none());
    assert!(parse_xapi_datetime_str("2026-11-26T04:20:30Z").is_some());
    assert!(parse_xapi_datetime_str("1970-01-01T00:00:00Z").is_none());

    // Tags & empty pool name
    assert_eq!(
        serialize_tags(&[
            "b".to_string(),
            " ".to_string(),
            "a".to_string(),
            "b".to_string()
        ]),
        "a,b"
    );
    let empty_snap = XapiPoolSnapshot::default();
    assert_eq!(
        get_xo_pool_name(&empty_snap),
        (String::new(), String::new())
    );
    assert!(build_xapi_formatted_metrics(&empty_snap).is_empty());

    // Build full pool snapshot hitting EVERY host metric, EVERY VM metric, SR/VDI/status/uptime,
    // both proportional power split (host 1) and equal power split with missing CPU (host 2)!
    let sr_uuid = "abcdef12-3456-7890-abcd-ef1234567890";
    let sr8 = &sr_uuid[..8];
    let mut snap = XapiPoolSnapshot {
        now_seconds: 1_700_001_000,
        ..Default::default()
    };
    snap.pools.insert(
        "OpaqueRef:p1".to_string(),
        XapiPoolRecord {
            uuid: "11111111-1111-1111-1111-111111111111".to_string(),
            name_label: "MainPool".to_string(),
            master: "OpaqueRef:h1".to_string(),
            ha_enabled: Some(true),
            ha_host_failures_to_tolerate: Some(1),
            ha_plan_exists_for: Some(1),
            ha_overcommitted: Some(false),
        },
    );
    snap.hosts.insert(
        "OpaqueRef:h1".to_string(),
        XapiHostRecord {
            uuid: "22222222-2222-2222-2222-222222222221".to_string(),
            name_label: "host-1".to_string(),
            address: "10.0.0.1".to_string(),
            enabled: true,
            metrics: "OpaqueRef:hm1".to_string(),
            other_config: HashMap::from([("boot_time".to_string(), "1700000000".to_string())]),
            tags: vec!["rack1".to_string()],
            software_version: HashMap::new(),
        },
    );
    snap.hosts.insert(
        "OpaqueRef:h2".to_string(),
        XapiHostRecord {
            uuid: "22222222-2222-2222-2222-222222222222".to_string(),
            name_label: "host-2".to_string(),
            address: "10.0.0.2".to_string(),
            enabled: false,
            metrics: "OpaqueRef:hm2".to_string(),
            other_config: HashMap::new(),
            tags: vec![],
            software_version: HashMap::new(),
        },
    );
    snap.hosts.insert(
        "OpaqueRef:h3".to_string(),
        XapiHostRecord {
            uuid: "22222222-2222-2222-2222-222222222223".to_string(),
            name_label: "host-3".to_string(),
            address: "10.0.0.3".to_string(),
            enabled: true,
            metrics: "OpaqueRef:missing".to_string(),
            other_config: HashMap::new(),
            tags: vec![],
            software_version: HashMap::new(),
        },
    );
    snap.host_metrics.insert(
        "OpaqueRef:hm1".to_string(),
        XapiHostMetricsRecord { live: true },
    );
    snap.host_metrics.insert(
        "OpaqueRef:hm2".to_string(),
        XapiHostMetricsRecord { live: false },
    );

    snap.networks.insert(
        "OpaqueRef:n1".to_string(),
        XapiNetworkRecord {
            name_label: "MgmtNet".to_string(),
        },
    );
    snap.pifs.insert(
        "OpaqueRef:pif1".to_string(),
        XapiPifRecord {
            host: "OpaqueRef:h1".to_string(),
            network: "OpaqueRef:n1".to_string(),
            device: "eth0".to_string(),
        },
    );
    snap.srs.insert(
        "OpaqueRef:sr1".to_string(),
        XapiSrRecord {
            uuid: sr_uuid.to_string(),
            name_label: "LocalNVMe".to_string(),
            sr_type: "ext".to_string(),
            content_type: "user".to_string(),
            physical_size: 1_000_000.0,
            physical_utilisation: 400_000.0,
            virtual_allocation: 500_000.0,
            shared: false,
            pbds: vec!["OpaqueRef:pbd1".to_string()],
            tags: vec!["fast".to_string()],
        },
    );
    snap.pbds.insert(
        "OpaqueRef:pbd1".to_string(),
        XapiPbdRecord {
            host: "OpaqueRef:h1".to_string(),
            sr: "OpaqueRef:sr1".to_string(),
        },
    );
    snap.vdis.insert(
        "OpaqueRef:vdi1".to_string(),
        XapiVdiRecord {
            uuid: "vdi-uuid-1".to_string(),
            name_label: "root-disk".to_string(),
            sr: "OpaqueRef:sr1".to_string(),
            vbds: vec!["OpaqueRef:vbd1".to_string()],
            virtual_size: 200_000.0,
            physical_utilisation: 100_000.0,
            is_a_snapshot: false,
            snapshot_of: "OpaqueRef:NULL".to_string(),
            managed: true,
        },
    );
    snap.vdis.insert(
        "OpaqueRef:vdi-snap".to_string(),
        XapiVdiRecord {
            uuid: "vdi-uuid-snap".to_string(),
            name_label: "snap".to_string(),
            sr: "OpaqueRef:sr1".to_string(),
            is_a_snapshot: true,
            managed: true,
            ..Default::default()
        },
    );
    snap.vbds.insert(
        "OpaqueRef:vbd1".to_string(),
        XapiVbdRecord {
            vm: "OpaqueRef:vm1".to_string(),
            vdi: "OpaqueRef:vdi1".to_string(),
            device: "xvda".to_string(),
        },
    );
    snap.vifs.insert(
        "OpaqueRef:vif1".to_string(),
        XapiVifRecord {
            vm: "OpaqueRef:vm1".to_string(),
            network: "OpaqueRef:n1".to_string(),
            device: "0".to_string(),
        },
    );

    // Plain VMs, control domain, template, snapshot
    snap.vms.insert(
        "OpaqueRef:vm1".to_string(),
        XapiVmRecord {
            uuid: "vm-uuid-1".to_string(),
            name_label: "web-1".to_string(),
            power_state: "Running".to_string(),
            metrics: "OpaqueRef:vmm1".to_string(),
            vcpus_max: 0.0,
            vcpus_at_startup: 4.0,
            tags: vec!["web".to_string()],
            ..Default::default()
        },
    );
    snap.vms.insert(
        "OpaqueRef:vm2".to_string(),
        XapiVmRecord {
            uuid: "vm-uuid-2".to_string(),
            name_label: "idle-vm".to_string(),
            power_state: "Running".to_string(),
            metrics: "OpaqueRef:vmm1".to_string(),
            vcpus_max: 0.0,
            vcpus_at_startup: 0.0, // fallback 1.0
            ..Default::default()
        },
    );
    snap.vms.insert(
        "OpaqueRef:dom0".to_string(),
        XapiVmRecord {
            uuid: "dom0-uuid".to_string(),
            name_label: "Control domain".to_string(),
            power_state: "Running".to_string(),
            is_control_domain: true,
            ..Default::default()
        },
    );
    snap.vms.insert(
        "OpaqueRef:tpl".to_string(),
        XapiVmRecord {
            uuid: "tpl-uuid".to_string(),
            name_label: "Debian".to_string(),
            is_a_template: true,
            ..Default::default()
        },
    );
    snap.vms.insert(
        "OpaqueRef:vmsnap".to_string(),
        XapiVmRecord {
            uuid: "snap-uuid".to_string(),
            name_label: "Snap".to_string(),
            snapshot_of: "OpaqueRef:vm1".to_string(),
            ..Default::default()
        },
    );
    snap.vm_metrics.insert(
        "OpaqueRef:vmm1".to_string(),
        XapiVmMetricsRecord {
            start_time: "1700000500".to_string(),
        },
    );

    let host_metric_names: Vec<String> = vec![
        "loadavg".into(),
        "memory_free_kib".into(),
        "memory_total_kib".into(),
        "cpu_avg".into(),
        "pif_aggr_rx".into(),
        "pif_aggr_tx".into(),
        "DCMI-power-reading".into(),
        "hostload".into(),
        "memory_reclaimed".into(),
        "memory_reclaimed_max".into(),
        "running_vcpus".into(),
        "cpu0".into(),
        "pif_eth0_rx".into(),
        "pif_eth0_tx".into(),
        format!("iops_read_{sr8}"),
        format!("iops_write_{sr8}"),
        format!("io_throughput_read_{sr8}"),
        format!("io_throughput_write_{sr8}"),
        format!("read_latency_{sr8}"),
        format!("write_latency_{sr8}"),
        format!("iowait_{sr8}"),
        format!("iops_total_{sr8}"),
        format!("io_throughput_total_{sr8}"),
        format!("latency_{sr8}"),
        "unknown_host_metric".into(),
    ];
    let vm_metric_names: Vec<&str> = vec![
        "memory",
        "memory_internal_free",
        "memory_target",
        "cpu_usage",
        "runstate_fullrun",
        "runstate_full_contention",
        "runstate_partial_run",
        "runstate_partial_contention",
        "runstate_concurrency_hazard",
        "runstate_blocked",
        "cpu0",
        "vif_0_rx",
        "vif_0_tx",
        "vif_0_rx_errors",
        "vif_0_tx_errors",
        "vbd_xvda_read",
        "vbd_xvda_write",
        "vbd_xvda_iops_read",
        "vbd_xvda_iops_write",
        "vbd_xvda_iops_total",
        "vbd_xvda_read_latency",
        "vbd_xvda_write_latency",
        "vbd_xvda_io_throughput_read",
        "vbd_xvda_io_throughput_write",
        "vbd_xvda_io_throughput_total",
        "vbd_xvda_latency",
        "vbd_xvda_iowait",
        "vbd_xvda_inflight",
        "vbd_xvda_avgqu_sz",
        "vbd_xvda_unknown",
        "unknown_vm_metric",
    ];

    let mut legend1 = Vec::new();
    let mut vals1 = Vec::new();
    for m in &host_metric_names {
        legend1.push(format!(
            "AVERAGE:host:22222222-2222-2222-2222-222222222221:{m}"
        ));
        vals1.push(json!(10.0));
    }
    for m in &vm_metric_names {
        legend1.push(format!("AVERAGE:vm:vm-uuid-1:{m}"));
        vals1.push(json!(0.5));
    }
    // Control domain ignored by VM power attribution
    legend1.push("AVERAGE:vm:dom0-uuid:cpu_usage".to_string());
    vals1.push(json!(0.2));
    // SR object type ignored in transform_rrd_metric
    legend1.push(format!("AVERAGE:sr:{sr_uuid}:ignored"));
    vals1.push(json!(1.0));

    snap.rrds.push(HostRrdText {
        host_uuid: "22222222-2222-2222-2222-222222222221".to_string(),
        text: json!({
            "meta": { "legend": legend1 },
            "data": [{ "t": 1_700_000_980, "values": vals1 }]
        })
        .to_string(),
    });
    // Host 2: equal split power (guest vm-uuid-2 has memory metric, no cpu_usage -> data_complete=false)
    snap.rrds.push(HostRrdText {
        host_uuid: "22222222-2222-2222-2222-222222222222".to_string(),
        text: json!({
            "meta": {
                "legend": [
                    "AVERAGE:host:22222222-2222-2222-2222-222222222222:DCMI-power-reading",
                    "AVERAGE:vm:vm-uuid-2:memory"
                ]
            },
            "data": [{ "t": 1_700_000_980, "values": [80.0, 1024.0] }]
        })
        .to_string(),
    });
    // Empty/bad RRDs skipped cleanly
    snap.rrds.push(HostRrdText {
        host_uuid: "h-bad".to_string(),
        text: "not-json".to_string(),
    });
    snap.rrds.push(HostRrdText {
        host_uuid: "h-empty".to_string(),
        text: json!({"meta": {"legend": []}, "data": []}).to_string(),
    });

    let metrics = build_xapi_formatted_metrics(&snap);
    let samples = to_openmetrics_samples(metrics);
    let names: std::collections::HashSet<&str> = samples.iter().map(|s| s.name.as_str()).collect();
    for expected in [
        "xcp_pool_connected",
        "xcp_host_load_average",
        "xcp_host_power_consumption_watts",
        "xcp_host_disk_latency_seconds",
        "xcp_host_network_receive_bytes_total",
        "xcp_vm_memory_bytes",
        "xcp_vm_runstate_blocked",
        "xcp_vm_network_transmit_errors_total",
        "xcp_vm_disk_queue_size",
        "xcp_vm_power_consumption_watts",
        "xcp_sr_physical_size_bytes",
        "xcp_vdi_virtual_size_bytes",
        "xcp_host_status",
        "xcp_host_uptime_seconds",
        "xcp_vm_status",
        "xcp_vm_uptime_seconds",
    ] {
        assert!(names.contains(expected), "missing {expected}");
    }
    // Check equal-split VM power has data_complete=false
    let vm2_pwr = samples.iter().find(|s| {
        s.name == "xcp_vm_power_consumption_watts"
            && s.labels
                .iter()
                .any(|(k, v)| k == "uuid" && v == "vm-uuid-2")
    });
    assert!(vm2_pwr.is_some_and(|s| (s.value - 80.0).abs() < 1e-6
        && s.labels
            .iter()
            .any(|(k, v)| k == "data_complete" && v == "false")));
}

// ---------------------------------------------------------------------------
// 2. xapi_collector.rs: XapiClient errors, HOST_IS_SLAVE failover, RBAC, RRD,
//    messages, cleared messages, staleness markers, timeouts & test mode
// ---------------------------------------------------------------------------

#[tokio::test]
async fn xapi_client_parses_all_error_shapes_and_non_xapi_responses() {
    assert_eq!(
        format_xapi_date_time(ts(1_700_000_000)),
        "20231114T22:13:20Z"
    );

    let t = ScriptedXcpTransport::new(vec![
        Ok(plain_resp(500, "err")),
        Ok(plain_resp(200, "not json")),
        Ok(XcpNgHttpResponse {
            status: 200,
            headers: BTreeMap::from([(
                "content-type".to_string(),
                vec!["application/json".to_string()],
            )]),
            body: "{bad json".to_string(),
        }),
        Ok(json_resp(200, json!([1, 2, 3]))),
        Ok(json_resp(
            200,
            json!({"jsonrpc": "2.0", "error": ["HOST_IS_SLAVE", "10.0.0.2"], "id": 1}),
        )),
        Ok(json_resp(
            200,
            json!({"jsonrpc": "2.0", "error": {"message": "RBAC_PERMISSION_DENIED", "data": ["pool.get"]}, "id": 2}),
        )),
        Ok(json_resp(200, json!({"jsonrpc": "2.0", "id": 3}))),
        Ok(json_resp(
            200,
            json!({"jsonrpc": "2.0", "result": 12345, "id": 4}),
        )),
        Ok(plain_resp(403, "forbidden")),
    ]);
    let client = XapiClient::new(t, "18.8.0");
    assert!(matches!(
        client.call::<String>("m", json!([])).await,
        Err(XcpNgCollectorError::NotXapi { status: 500, .. })
    ));
    assert!(matches!(
        client.call::<String>("m", json!([])).await,
        Err(XcpNgCollectorError::NotXapi { .. })
    ));
    assert!(matches!(
        client.call::<String>("m", json!([])).await,
        Err(XcpNgCollectorError::NotXapi { .. })
    ));
    assert!(matches!(
        client.call::<String>("m", json!([])).await,
        Err(XcpNgCollectorError::NotXapi { .. })
    ));
    assert!(matches!(
        client.call::<String>("m", json!([])).await,
        Err(XcpNgCollectorError::XapiFault { ref code, .. }) if code == "HOST_IS_SLAVE"
    ));
    assert!(matches!(
        client.call::<String>("m", json!([])).await,
        Err(XcpNgCollectorError::XapiFault { ref code, .. }) if code == "RBAC_PERMISSION_DENIED"
    ));
    assert!(matches!(
        client.call::<String>("m", json!([])).await,
        Err(XcpNgCollectorError::NotXapi { .. })
    ));
    assert!(matches!(
        client.call::<String>("m", json!([])).await,
        Err(XcpNgCollectorError::NotXapi { .. })
    ));
    assert!(matches!(
        client.get_rrd_updates("sess", 100).await,
        Err(XcpNgCollectorError::NotXapi { status: 403, .. })
    ));
}

#[derive(Debug)]
struct MockXapiHost {
    host: String,
    is_slave_of: Option<String>,
    fail_login: bool,
    account_mode: u8, // 0=root, 1=read-only, 2=elevated, 3=error
    empty_pools: bool,
    fail_certs: bool,
    fail_rrd: bool,
    fail_messages: bool,
}

#[async_trait]
impl XcpNgTransport for MockXapiHost {
    async fn send(&self, req: XcpNgHttpRequest) -> Result<XcpNgHttpResponse, XcpNgTransportError> {
        if req.path.starts_with("/rrd_updates") {
            if self.fail_rrd {
                return Err(XcpNgTransportError::RequestTimedOut(
                    "rrd timeout".to_string(),
                ));
            }
            let host_uuid = if self.host == "10.0.0.2" {
                "22222222-2222-2222-2222-222222222222"
            } else {
                "22222222-2222-2222-2222-222222222221"
            };
            return Ok(json_resp(
                200,
                json!({
                    "meta": { "legend": [format!("AVERAGE:host:{host_uuid}:loadavg")] },
                    "data": [{ "t": 1_700_000_000, "values": [0.5] }]
                }),
            ));
        }
        let body: Value =
            serde_json::from_str(req.body.as_deref().unwrap_or("{}")).unwrap_or(Value::Null);
        let method = body.get("method").and_then(Value::as_str).unwrap_or("");
        let params = body.get("params").and_then(Value::as_array);
        let ok = |res: Value| json_resp(200, json!({"jsonrpc": "2.0", "result": res, "id": 1}));
        let err = |e: Value| json_resp(200, json!({"jsonrpc": "2.0", "error": e, "id": 1}));

        match method {
            "session.login_with_password" => {
                if let Some(ref master) = self.is_slave_of {
                    return Ok(err(json!(["HOST_IS_SLAVE", master])));
                }
                if self.fail_login {
                    return Ok(err(json!(["SESSION_AUTHENTICATION_FAILED"])));
                }
                Ok(ok(json!("OpaqueRef:sess-1")))
            }
            "session.logout" => Ok(ok(json!(""))),
            "session.get_is_local_superuser" => match self.account_mode {
                0 => Ok(ok(json!(true))),
                1 | 2 => Ok(ok(json!(false))),
                _ => Ok(err(json!(["INTERNAL_ERROR"]))),
            },
            "session.get_subject" => Ok(ok(json!("OpaqueRef:subj-1"))),
            "session.get_auth_user_name" => Ok(ok(json!("EXAMPLE\\auditor"))),
            "subject.get_roles" => Ok(ok(json!(["OpaqueRef:role-1"]))),
            "role.get_name_label" => {
                let role = if self.account_mode == 1 {
                    "read-only"
                } else {
                    "pool-admin"
                };
                Ok(ok(json!(role)))
            }
            "pool.get_all_records" => {
                if self.empty_pools {
                    return Ok(ok(json!({})));
                }
                Ok(ok(json!({
                    "OpaqueRef:p1": {
                        "uuid": "11111111-1111-1111-1111-111111111111",
                        "name_label": "PoolA",
                        "master": "OpaqueRef:h1",
                        "ha_enabled": true,
                        "ha_host_failures_to_tolerate": "1",
                        "ha_plan_exists_for": 1,
                        "ha_overcommitted": false
                    }
                })))
            }
            "host.get_all_records" => Ok(ok(json!({
                "OpaqueRef:h1": {
                    "uuid": "22222222-2222-2222-2222-222222222221",
                    "name_label": "master-01",
                    "address": "10.0.0.1",
                    "enabled": true,
                    "metrics": "OpaqueRef:hm1",
                    "software_version": {
                        "product_brand": "XCP-ng",
                        "product_version": "8.2.1",
                        "xapi": "1.249.0"
                    }
                },
                "OpaqueRef:h2": {
                    "uuid": "22222222-2222-2222-2222-222222222222",
                    "name_label": "member-02",
                    "address": "10.0.0.2",
                    "enabled": true,
                    "metrics": "OpaqueRef:hm2"
                },
                "OpaqueRef:h3": {
                    "uuid": "22222222-2222-2222-2222-222222222223",
                    "name_label": "member-no-addr",
                    "address": "",
                    "enabled": true,
                    "metrics": "OpaqueRef:hm3"
                },
                "OpaqueRef:h4": {
                    "uuid": "22222222-2222-2222-2222-222222222224",
                    "name_label": "member-no-cert",
                    "address": "10.0.0.4",
                    "enabled": true,
                    "metrics": "OpaqueRef:hm4"
                }
            }))),
            "host_metrics.get_all_records" => Ok(ok(json!({
                "OpaqueRef:hm1": { "live": true },
                "OpaqueRef:hm2": { "live": true },
                "OpaqueRef:hm3": { "live": true },
                "OpaqueRef:hm4": { "live": true }
            }))),
            "Certificate.get_all_records" => {
                if self.fail_certs {
                    return Ok(err(json!(["MESSAGE_METHOD_UNKNOWN"])));
                }
                Ok(ok(json!({
                    "OpaqueRef:c1": {
                        "host": "OpaqueRef:h1",
                        "type": "host",
                        "fingerprint_sha256": "11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00"
                    },
                    "OpaqueRef:c2": {
                        "host": "OpaqueRef:h2",
                        "type": "host",
                        "fingerprint_sha256": "AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99"
                    }
                })))
            }
            "host.get_servertime" => Ok(ok(json!("20231114T22:13:20Z"))),
            "message.get_since" => {
                if self.fail_messages {
                    return Ok(err(json!(["INTERNAL_ERROR"])));
                }
                let long_body = "x".repeat(2100);
                Ok(ok(json!({
                    "OpaqueRef:m1": {
                        "uuid": "msg-1",
                        "name": "VM_CRASHED",
                        "priority": "2",
                        "cls": "VM",
                        "obj_uuid": "vm-1",
                        "timestamp": "20231114T22:13:25Z",
                        "body": long_body
                    }
                })))
            }
            "message.get_by_uuid" => {
                let id = params
                    .and_then(|p| p.get(1))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if id == "open-cleared" {
                    Ok(err(json!(["UUID_INVALID", "message", id])))
                } else if id == "open-still" {
                    Ok(ok(json!("OpaqueRef:m-open")))
                } else {
                    Ok(err(json!(["INTERNAL_ERROR"])))
                }
            }
            _ => Ok(ok(json!({}))),
        }
    }
}

#[tokio::test]
async fn xapi_collector_covers_failover_roles_rrds_messages_staleness_and_test_mode() {
    let master_fp = "11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00";
    let slave_mode = Arc::new(AtomicBool::new(true));
    let fail_login = Arc::new(AtomicBool::new(false));
    let account_mode = Arc::new(AtomicUsize::new(1)); // ReadOnly
    let empty_pools = Arc::new(AtomicBool::new(false));
    let fail_certs = Arc::new(AtomicBool::new(false));
    let fail_messages = Arc::new(AtomicBool::new(false));

    let make_deps = |max_payload_bytes: usize| {
        let slave_mode = Arc::clone(&slave_mode);
        let fail_login = Arc::clone(&fail_login);
        let account_mode = Arc::clone(&account_mode);
        let empty_pools = Arc::clone(&empty_pools);
        let fail_certs = Arc::clone(&fail_certs);
        let fail_messages = Arc::clone(&fail_messages);
        XcpNgCollectorDeps {
            resolve: Arc::new(|_, _, _| {
                Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]) })
            }),
            create_transport: Arc::new(move |addr, _, _, _| {
                let is_slave_of = if addr.host == "10.0.0.2" && slave_mode.load(Ordering::SeqCst) {
                    Some("10.0.0.1".to_string())
                } else {
                    None
                };
                Arc::new(MockXapiHost {
                    host: addr.host.clone(),
                    is_slave_of,
                    fail_login: fail_login.load(Ordering::SeqCst),
                    account_mode: account_mode.load(Ordering::SeqCst) as u8,
                    empty_pools: empty_pools.load(Ordering::SeqCst),
                    fail_certs: fail_certs.load(Ordering::SeqCst),
                    fail_rrd: false,
                    fail_messages: fail_messages.load(Ordering::SeqCst),
                })
            }),
            now: Arc::new(|| ts(1_700_000_000)),
            scope_version: "18.8.0".to_string(),
            max_payload_bytes,
            collection_timeout: Some(Duration::from_secs(10)),
            test_timeout: Some(Duration::from_secs(10)),
            token_check_interval: None,
        }
    };

    let state = XapiCollectorState::new();
    let deps = make_deps(10 * 1024 * 1024);

    // 1. Invalid address & missing credentials
    let bad_addr_job = XcpNgCollectionJob {
        xcp_ng_connection_id: "c1".to_string(),
        connection_name: "p".to_string(),
        connection_type: XcpNgConnectionType::Xapi,
        address: "http://not-https".to_string(),
        trusted_certificate_fingerprint: None,
        collection_interval_in_minutes: 1,
        settings_version: 1,
        open_metrics_secret: None,
        api_token: None,
        username: Some("root".to_string()),
        password: Some("pw".to_string()),
        xapi_pool_id: None,
        xapi_master_address: None,
        xapi_pool_hosts: None,
        message_watermark: None,
        events: None,
    };
    assert_eq!(
        XapiCollector::collect_with_deps(&bad_addr_job, &state, &deps)
            .await
            .error_code,
        Some(XcpNgCollectionErrorCode::InvalidAddress)
    );
    let no_cred_job = XcpNgCollectionJob {
        address: "https://10.0.0.1".to_string(),
        username: None,
        ..bad_addr_job.clone()
    };
    assert_eq!(
        XapiCollector::collect_with_deps(&no_cred_job, &state, &deps)
            .await
            .error_code,
        Some(XcpNgCollectionErrorCode::InvalidLogin)
    );

    // 2. HOST_IS_SLAVE failover from 10.0.0.2 -> vouched 10.0.0.1! Plus incremental messages & cleared messages!
    let full_job = XcpNgCollectionJob {
        address: "https://10.0.0.2".to_string(),
        xapi_pool_hosts: Some(vec![XcpNgXapiPoolHost {
            uuid: "22222222-2222-2222-2222-222222222221".to_string(),
            name: "master-01".to_string(),
            address: "10.0.0.1".to_string(),
            certificate_fingerprint: master_fp.to_string(),
            is_master: true,
        }]),
        message_watermark: Some(XcpNgMessageWatermark {
            read_until: "2023-11-14T22:13:20.000Z".to_string(),
            uuids_at_read_until: vec![],
        }),
        events: Some(XcpNgEventsJobState {
            pools: vec![XcpNgPoolEventsJobState {
                pool_id: "11111111-1111-1111-1111-111111111111".to_string(),
                message_watermark: None,
                open_message_ids: vec![
                    "open-still".to_string(),
                    "open-cleared".to_string(),
                    "open-cleared".to_string(),
                    "open-err".to_string(),
                ],
            }],
            backup_watermark: None,
            check_patches: false,
        }),
        ..bad_addr_job.clone()
    };
    let rep = XapiCollector::collect_with_deps(&full_job, &state, &deps).await;
    assert_eq!(rep.status, "Succeeded");
    assert_eq!(rep.xapi_master_address.as_deref(), Some("https://10.0.0.1"));
    assert_eq!(
        rep.xapi_cleared_message_ids.as_deref(),
        Some(&["open-cleared".to_string()][..])
    );
    assert_eq!(rep.messages.as_ref().map(Vec::len), Some(1));
    assert!(rep
        .summary
        .as_ref()
        .and_then(|s| s.account.as_ref())
        .is_some_and(|a| a.kind == XcpNgXapiAccountKind::ReadOnly));
    // Member hosts with missing addr & missing cert produced warnings
    assert!(rep.summary.as_ref().is_some_and(|s| s
        .warnings
        .iter()
        .any(|w| w.contains("member-no-addr"))
        && s.warnings.iter().any(|w| w.contains("member-no-cert"))));

    // 3. Subsequent failed read emits stale markers from XapiCollectorState!
    fail_login.store(true, Ordering::SeqCst);
    let failed_rep = XapiCollector::collect_with_deps(&full_job, &state, &deps).await;
    assert_eq!(failed_rep.status, "Failed");
    assert_eq!(
        failed_rep.error_code,
        Some(XcpNgCollectionErrorCode::InvalidLogin)
    );
    assert!(failed_rep
        .resource_metrics
        .as_ref()
        .is_some_and(|m| !m.is_empty()));
    fail_login.store(false, Ordering::SeqCst);

    // 4. HOST_IS_SLAVE without vouched master -> NotPoolMaster
    let unvouched_slave = XcpNgCollectionJob {
        xapi_pool_hosts: None,
        ..full_job.clone()
    };
    assert_eq!(
        XapiCollector::collect_with_deps(&unvouched_slave, &state, &deps)
            .await
            .error_code,
        Some(XcpNgCollectionErrorCode::NotPoolMaster)
    );

    // 5. Pool UUID mismatch -> NotPoolMaster; Empty pools -> NoPools; PayloadTooLarge
    let wrong_pool = XcpNgCollectionJob {
        address: "https://10.0.0.1".to_string(),
        xapi_pool_id: Some("99999999-9999-9999-9999-999999999999".to_string()),
        ..bad_addr_job.clone()
    };
    assert_eq!(
        XapiCollector::collect_with_deps(&wrong_pool, &state, &deps)
            .await
            .error_code,
        Some(XcpNgCollectionErrorCode::NotPoolMaster)
    );

    // Account modes Elevated (2) and error fallback (3) + first watermark read + cert/msg error warnings
    account_mode.store(2, Ordering::SeqCst);
    fail_certs.store(true, Ordering::SeqCst);
    fail_messages.store(true, Ordering::SeqCst);
    let direct_job = XcpNgCollectionJob {
        address: "https://10.0.0.1".to_string(),
        message_watermark: None,
        ..bad_addr_job.clone()
    };
    let rep_elev = XapiCollector::collect_with_deps(&direct_job, &state, &deps).await;
    assert_eq!(rep_elev.status, "Succeeded");
    assert_eq!(
        rep_elev
            .summary
            .as_ref()
            .and_then(|s| s.account.as_ref())
            .map(|a| a.kind),
        Some(XcpNgXapiAccountKind::Elevated)
    );

    account_mode.store(3, Ordering::SeqCst);
    let rep_err_acc = XapiCollector::collect_with_deps(&direct_job, &state, &deps).await;
    assert_eq!(rep_err_acc.status, "Succeeded");
    assert_eq!(
        rep_err_acc
            .summary
            .as_ref()
            .and_then(|s| s.account.as_ref())
            .map(|a| a.kind),
        Some(XcpNgXapiAccountKind::Root)
    );

    // PayloadTooLarge
    let tiny_deps = make_deps(10);
    assert_eq!(
        XapiCollector::collect_with_deps(&direct_job, &state, &tiny_deps)
            .await
            .error_code,
        Some(XcpNgCollectionErrorCode::PayloadTooLarge)
    );

    // NoPools
    empty_pools.store(true, Ordering::SeqCst);
    assert_eq!(
        XapiCollector::collect_with_deps(&direct_job, &state, &deps)
            .await
            .error_code,
        Some(XcpNgCollectionErrorCode::NoPools)
    );
    empty_pools.store(false, Ordering::SeqCst);
    fail_certs.store(false, Ordering::SeqCst);
    account_mode.store(0, Ordering::SeqCst);

    // 6. XapiCollector::test_with_deps: invalid addr, missing creds, success with unvouched warning
    let test_job = XcpNgConnectionTestJob {
        xcp_ng_connection_test_id: "t1".to_string(),
        connection_type: XcpNgConnectionType::Xapi,
        address: "https://10.0.0.1".to_string(),
        trusted_certificate_fingerprint: None,
        open_metrics_secret: None,
        api_token: None,
        username: Some("root".to_string()),
        password: Some("pw".to_string()),
    };
    let t_ok = XapiCollector::test_with_deps(&test_job, &deps).await;
    assert_eq!(t_ok.status, "Succeeded");
    assert!(t_ok
        .summary
        .as_ref()
        .is_some_and(|s| s.warnings.iter().any(|w| w.contains("member-no-cert"))));
    let t_bad_addr = XcpNgConnectionTestJob {
        address: "http://bad".to_string(),
        ..test_job.clone()
    };
    assert_eq!(
        XapiCollector::test_with_deps(&t_bad_addr, &deps)
            .await
            .error_code,
        Some(XcpNgCollectionErrorCode::InvalidAddress)
    );
    let t_no_cred = XcpNgConnectionTestJob {
        password: None,
        ..test_job
    };
    assert_eq!(
        XapiCollector::test_with_deps(&t_no_cred, &deps)
            .await
            .error_code,
        Some(XcpNgCollectionErrorCode::InvalidLogin)
    );
}

// ---------------------------------------------------------------------------
// 3. xo_rest.rs & events_reader.rs: catalog, filters, parsers & live reader
// ---------------------------------------------------------------------------

#[test]
fn xo_rest_catalog_filters_and_parsers_cover_all_branches() -> TestResult {
    // Message catalog groups & dynamic prefixes
    for (name, expected) in [
        ("HA_STATEFILE_LOST", (2, "host")),
        ("VM_CRASHED", (2, "vm")),
        ("CLUSTER_QUORUM_APPROACHING_LOST", (2, "pool")),
        ("HOST_CLOCK_WENT_BACKWARDS", (1, "host")),
        ("POOL_CA_CERTIFICATE_EXPIRED", (1, "pool")),
        ("HA_HOST_FAILED", (3, "host")),
        ("HA_POOL_OVERCOMMITTED", (3, "pool")),
        ("VIF_QOS_FAILED", (3, "vm")),
        ("SM_GC_NO_SPACE", (3, "sr")),
        ("VDI_CBT_SNAPSHOT_FAILED", (3, "vdi")),
        ("ALARM", (3, "unknown")),
        ("PVS_PROXY_SETUP_FAILED", (3, "other")),
        ("HA_HOST_WAS_FENCED", (4, "host")),
        ("METADATA_LUN_HEALTHY", (4, "pool")),
        ("HOST_CPU_FEATURES_UP", (5, "host")),
        ("POOL_CPU_FEATURES_UP", (5, "pool")),
        ("VM_STARTED", (5, "vm")),
        ("VMSS_SNAPSHOT_SUCCEEDED", (5, "other")),
        ("HOST_SERVER_CERTIFICATE_EXPIRING_30", (3, "host")),
        ("HOST_INTERNAL_CERTIFICATE_EXPIRING_14", (2, "host")),
        ("POOL_CA_CERTIFICATE_EXPIRING_07", (1, "pool")),
        ("POOL_PINNED_CERTIFICATE_EXPIRING_99", (4, "unknown")),
        ("HOST_KERNEL_ENCOUNTERED_ERROR_X", (2, "host")),
        ("HOST_KERNEL_ENCOUNTERED_WARNING_Y", (3, "host")),
    ] {
        assert_eq!(lookup_message_defaults(name), expected, "name={name}");
    }

    // UUID, text cleaning, filters, path builder, alarm body
    let p1 = "11111111-1111-1111-1111-111111111111";
    let p2 = "22222222-2222-2222-2222-222222222222";
    assert_eq!(
        read_xo_uuid(Some(&json!("11111111-1111-1111-1111-11111111111A"))).as_deref(),
        Some("11111111-1111-1111-1111-11111111111a")
    );
    assert_eq!(read_xo_uuid(Some(&json!("not-a-uuid"))), None);
    assert_eq!(clean_xo_text(Some(&json!("a\x00\x07b\x7fc")), 10), "abc");
    assert_eq!(clean_xo_text(Some(&json!("abcdef")), 4), "abc…");
    assert_eq!(clean_xo_text(None, 4), "");

    assert_eq!(build_xo_per_pool_time_filter(&[]), None);
    assert_eq!(
        build_xo_per_pool_time_filter(&[(p1.to_string(), 100)]).as_deref(),
        Some("$pool:11111111-1111-1111-1111-111111111111 time:>=100")
    );
    assert!(
        build_xo_per_pool_time_filter(&[(p1.to_string(), 10), (p2.to_string(), 20)])
            .is_some_and(|f| f.starts_with("|("))
    );
    assert_eq!(build_xo_id_filter(&[]), None);
    assert_eq!(
        build_xo_id_filter(&["a".to_string(), "a".to_string(), "bad space".to_string()]).as_deref(),
        Some("id:a")
    );
    assert_eq!(
        build_xo_id_filter(&["a".to_string(), "b".to_string()]).as_deref(),
        Some("id:|(a b)")
    );
    assert!(build_xo_pool_filter(p1).is_some());
    assert!(build_xo_pool_filter("bad").is_none());
    assert_eq!(build_xo_backup_log_filter(-5), "start:>=0");
    assert_eq!(build_xo_path("/x", &[("a", None)]), "/x");
    assert!(build_xo_path("/x", &[("a", Some("1 2"))]).contains("a=1%202"));

    assert!(build_xcp_ng_alarm_body("cpu\"usage", None).contains("value: NaN"));
    assert!(build_xcp_ng_alarm_body("cpu", Some("raw-text")).contains("value: raw-text"));

    // Messages, alarms, IDs, pools, hosts, missing patches
    let msgs = read_xo_messages(&json!([
        {"id": "m1", "name": "vm_crashed", "$pool": p1, "time": 1700000000, "$object": p2, "body": "oops"},
        {"id": "skip-no-pool", "name": "x", "time": 1}
    ]));
    assert_eq!(msgs.len(), 1);
    let alarms = read_xo_alarms(&json!({
        "a1": {"id": "a1", "name": "ALARM", "$pool": p1, "time": 1_700_000_000_000_i64, "object": {"type": "host", "uuid": p2}, "body": {"name": "cpu_usage", "value": 80}},
        "a2": {"id": "a2", "name": "OTHER", "$pool": p1, "time": "1700000000000", "object": {"type": "unknown"}, "body": "plain body"}
    }));
    assert_eq!(alarms.len(), 2);
    let ids = read_xo_ids(&json!(["/rest/v0/messages/id-1", {"id": "id-2"}]));
    assert!(ids.contains("id-1") && ids.contains("id-2"));
    assert_eq!(
        read_xo_pools(&json!([{"id": p1, "HA_enabled": true, "master": p2}])).len(),
        1
    );
    let hosts = read_xo_hosts(&json!([
        {"id": p2, "$pool": p1, "power_state": "Running"},
        {"id": "bad", "$pool": p1}
    ]));
    assert_eq!(hosts.len(), 1);
    let (patch_total, patches) = read_xo_missing_patches(&json!([
        {"name": "xen-hypervisor", "version": "4.17", "release": "1", "description": "sec", "size": 1024},
        {"name": "xen-hypervisor", "version": "4.17", "release": "1"},
        {"id": "kernel", "size": "2048"}
    ]));
    assert_eq!(patch_total, 2);
    assert_eq!(patches[0].name, "kernel");

    // Backup summaries, complex backup run (SR/remote/pool/non-VM failure/VM tasks/infos) & jobs
    let summaries = read_xo_backup_log_summaries(&json!([
        {"id": 10, "jobId": "j1", "start": 200, "status": "success"},
        {"id": "11", "jobId": "j1", "jobName": "Daily", "start": 100, "status": "pending"},
        {"id": "bad-status", "jobId": "j1", "start": 100, "status": "unknown"}
    ]));
    assert_eq!(summaries.len(), 2);
    assert_eq!(summaries[0].id, "11");

    assert!(
        read_xo_backup_run(&json!({"id": "p", "jobId": "j", "status": "pending", "start": 1}))
            .is_none()
    );
    let run = read_xo_backup_run(&json!({
        "id": "r1",
        "jobId": "j1",
        "scheduleId": "s1",
        "status": "failure",
        "start": 1_700_000_000_000_i64,
        "end": 1_700_000_010_000_i64,
        "result": "top error",
        "infos": [{"message": "vms", "data": {"vms": [p1, p2]}}],
        "tasks": [
            {"message": "get SR record", "data": {"id": "sr-1"}, "result": {"code": "SR_MISSING"}},
            {"message": "get remote adapter", "result": "unreachable"},
            {"data": {"type": "pool", "id": p1}, "status": "failure", "tasks": [{"status": "failure", "message": "snap", "result": {"message": "nested boom"}}]},
            {"status": "skipped", "data": {"type": "VM", "id": p1, "name_label": "vm-skip"}, "result": "skipped reason"},
            {"status": "pending", "data": {"type": "VM", "id": p2, "name_label": "vm-int"}, "start": 1_700_000_001_000_i64, "end": 1_700_000_002_000_i64}
        ]
    }))
    .ok_or("run")?;
    assert_eq!(run.included_pool_ids, vec![p1.to_string()]);
    assert_eq!(run.vms.len(), 2);
    assert_eq!(run.vms[0].status, "interrupted");
    assert_eq!(run.vms[1].status, "skipped");
    assert!(run
        .error
        .as_deref()
        .is_some_and(|e| e.contains("SR_MISSING")));

    let (jobs, jcount, scount) = build_xo_backup_job_infos(
        &json!([{"id": "j1", "name": "Daily", "mode": "delta", "type": "backup", "pools": {"id": [p1]}}]),
        &json!([{"id": "s1", "jobId": "j1", "cron": "0 2 * * *", "timezone": "UTC", "enabled": true}]),
    );
    assert_eq!((jcount, scount), (1, 1));
    assert_eq!(jobs[0].schedules.len(), 1);
    assert_eq!(jobs[0].pool_ids.as_deref(), Some(&[p1.to_string()][..]));

    // Blockers
    assert!(get_xo_events_blocker(Some(&XcpNgApiTokenSummary {
        error_code: Some(XcpNgCollectionErrorCode::TokenRejected),
        ..Default::default()
    }))
    .is_some());
    assert!(get_xo_events_blocker(Some(&XcpNgApiTokenSummary {
        error_code: Some(XcpNgCollectionErrorCode::TokenNotReadOnly),
        ..Default::default()
    }))
    .is_some());
    assert!(get_xo_events_blocker(Some(&XcpNgApiTokenSummary {
        can_read_alarms: Some(false),
        ..Default::default()
    }))
    .is_some());
    assert!(get_xo_events_blocker(Some(&XcpNgApiTokenSummary {
        can_read_messages: Some(false),
        ..Default::default()
    }))
    .is_some());
    assert!(get_xo_backups_blocker(Some(&XcpNgApiTokenSummary {
        can_read_backup_logs: Some(false),
        ..Default::default()
    }))
    .is_some());
    assert!(get_xo_backups_blocker(None).is_none());

    // select_new_messages when nothing new
    let wm = XcpNgMessageWatermark {
        read_until: "2026-01-01T00:00:10.000Z".to_string(),
        uuids_at_read_until: vec!["m1".to_string()],
    };
    let (sel, next) = select_new_messages(
        &wm,
        vec![XcpNgPoolMessage {
            uuid: "m1".to_string(),
            pool_id: p1.to_string(),
            name: "VM_STARTED".to_string(),
            priority: 5,
            object_class: "vm".to_string(),
            object_uuid: p2.to_string(),
            timestamp: "2026-01-01T00:00:10.000Z".to_string(),
            body: String::new(),
        }],
        10,
    );
    assert!(sel.is_empty());
    assert_eq!(next, wm);
    Ok(())
}

#[derive(Debug)]
struct MockXoEventsTransport {
    reject_401: AtomicBool,
    patch_status: AtomicUsize,
    empty_schedules: AtomicBool,
}

#[async_trait]
impl XcpNgTransport for MockXoEventsTransport {
    async fn send(&self, req: XcpNgHttpRequest) -> Result<XcpNgHttpResponse, XcpNgTransportError> {
        let p1 = "11111111-1111-1111-1111-111111111111";
        let p2 = "22222222-2222-2222-2222-222222222222";
        let h1 = "33333333-3333-3333-3333-333333333333";

        if self.reject_401.load(Ordering::SeqCst) && req.path.contains("/backup-logs") {
            return Ok(plain_resp(401, "expired"));
        }
        if req.path.starts_with("/rest/v0/pools") {
            return Ok(json_resp(
                200,
                json!([
                    {"id": p1, "HA_enabled": true, "master": h1},
                    {"id": p2, "HA_enabled": false, "master": h1}
                ]),
            ));
        }
        if req.path.starts_with("/rest/v0/messages") {
            if req.path.contains("fields=id&") {
                return Ok(json_resp(200, json!([{"id": "still-open"}])));
            }
            return Ok(json_resp(
                200,
                json!([
                    {"id": "m-new", "name": "VM_CRASHED", "$pool": p1, "time": 1_700_000_050, "$object": h1, "body": "crash"},
                    {"id": "m-p2", "name": "VM_STARTED", "$pool": p2, "time": 1_700_000_040, "$object": h1, "body": "boot"}
                ]),
            ));
        }
        if req.path.starts_with("/rest/v0/alarms") {
            if req.path.contains("fields=id&") {
                return Ok(json_resp(200, json!([])));
            }
            return Ok(json_resp(
                200,
                json!([{"id": "a-new", "name": "ALARM", "$pool": p1, "time": 1_700_000_060_000_i64, "object": {"type": "host", "uuid": h1}, "body": {"name": "cpu_usage", "value": "90"}}]),
            ));
        }
        if req.path.starts_with("/rest/v0/backup-logs/run1") {
            return Ok(json_resp(
                200,
                json!({
                    "id": "run1",
                    "jobId": "job-1",
                    "status": "success",
                    "start": 1_700_000_000_000_i64,
                    "end": 1_700_000_010_000_i64
                }),
            ));
        }
        if req.path.starts_with("/rest/v0/backup-logs") {
            if req.path.contains("id%3A") {
                return Ok(json_resp(
                    200,
                    json!([{"id": "run-tracked", "jobId": "job-1", "jobName": "Nightly", "start": 1_699_999_000_000_i64, "status": "pending"}]),
                ));
            }
            return Ok(json_resp(
                200,
                json!([
                    {"id": "run1", "jobId": "job-1", "jobName": "Nightly", "start": 1_700_000_000_000_i64, "status": "success"},
                    {"id": "run-old-pending", "jobId": "job-1", "start": 1_000_000_000_i64, "status": "pending"}
                ]),
            ));
        }
        if req.path.starts_with("/rest/v0/backup-jobs") {
            return Ok(json_resp(
                200,
                json!([{"id": "job-1", "name": "Nightly", "mode": "delta", "type": "backup"}]),
            ));
        }
        if req.path.starts_with("/rest/v0/schedules") {
            if self.empty_schedules.load(Ordering::SeqCst) {
                return Ok(json_resp(200, json!([])));
            }
            return Ok(json_resp(
                200,
                json!([{"id": "s1", "jobId": "job-1", "cron": "0 0 * * *", "enabled": true}]),
            ));
        }
        if req.path.contains("/missing_patches") {
            let st = self.patch_status.load(Ordering::SeqCst) as u16;
            if st != 200 {
                return Ok(plain_resp(st, "denied"));
            }
            return Ok(json_resp(
                200,
                json!([{"name": "xcp-patch", "version": "1.0"}]),
            ));
        }
        if req.path.starts_with("/rest/v0/hosts") {
            return Ok(json_resp(
                200,
                json!([{"id": h1, "$pool": p1, "power_state": "Running"}]),
            ));
        }
        Ok(plain_resp(404, "not found"))
    }
}

#[tokio::test]
async fn xo_events_reader_covers_messages_backups_patches_blockers_and_401() {
    let p1 = "11111111-1111-1111-1111-111111111111".to_string();
    let p2 = "22222222-2222-2222-2222-222222222222".to_string();
    let transport = Arc::new(MockXoEventsTransport {
        reject_401: AtomicBool::new(false),
        patch_status: AtomicUsize::new(200),
        empty_schedules: AtomicBool::new(false),
    });
    let good_token = XcpNgApiTokenSummary {
        can_read_alarms: Some(true),
        can_read_messages: Some(true),
        can_read_backup_logs: Some(true),
        is_read_only: Some(true),
        ..Default::default()
    };
    let state = XcpNgEventsJobState {
        pools: vec![XcpNgPoolEventsJobState {
            pool_id: p1.clone(),
            message_watermark: Some(XcpNgMessageWatermark {
                read_until: "2023-11-14T22:13:20.000Z".to_string(),
                uuids_at_read_until: vec![],
            }),
            open_message_ids: vec!["still-open".to_string(), "cleared-id".to_string()],
        }],
        backup_watermark: Some(XcpNgBackupWatermark {
            read_since: 1_699_999_000_000,
            delivered_run_ids: vec![],
            tracked_runs: vec![XcpNgTrackedBackupRun {
                run_id: "run-tracked".to_string(),
                start: 1_699_999_000_000,
            }],
        }),
        check_patches: true,
    };

    // 1. Happy path reading pools, first-watermark for p2, incremental+cleared for p1, backups, jobs, patches
    let rep = XenOrchestraEventsReader::read(XoEventsReadRequest {
        transport: transport.clone(),
        where_str: "xo.lab:443".to_string(),
        token: "valid_token_123".to_string(),
        state: &state,
        pool_ids: &[p1.clone(), p2.clone()],
        token_summary: Some(&good_token),
        now: Arc::new(|| ts(1_700_000_100)),
        budget: Duration::from_secs(60),
        probe_version: "18.8.0",
    })
    .await;
    assert_eq!(rep.pools.len(), 2);
    let p1_rep = rep.pools.iter().find(|p| p.pool_id == p1);
    assert!(p1_rep.is_some_and(
        |p| p.messages.len() == 2 && p.cleared_message_ids == vec!["cleared-id".to_string()]
    ));
    assert_eq!(rep.backup_runs.as_ref().map(Vec::len), Some(1));
    assert_eq!(rep.backup_jobs.as_ref().map(Vec::len), Some(1));
    assert_eq!(rep.host_patches.as_ref().map(Vec::len), Some(1));

    // 2. Empty schedules -> warning, and 403 on missing_patches -> explained patches problem
    transport.empty_schedules.store(true, Ordering::SeqCst);
    transport.patch_status.store(403, Ordering::SeqCst);
    let rep2 = XenOrchestraEventsReader::read(XoEventsReadRequest {
        transport: transport.clone(),
        where_str: "xo.lab:443".to_string(),
        token: "valid_token_123".to_string(),
        state: &state,
        pool_ids: std::slice::from_ref(&p1),
        token_summary: Some(&good_token),
        now: Arc::new(|| ts(1_700_000_100)),
        budget: Duration::from_secs(60),
        probe_version: "18.8.0",
    })
    .await;
    assert!(rep2.warnings.iter().any(|w| w.contains("no schedules")));
    assert!(rep2
        .problems
        .patches
        .as_deref()
        .is_some_and(|p| p.contains("HTTP 403")));

    // 3. 401 on backup-logs -> token_rejected clears partial results & reports token problem
    transport.reject_401.store(true, Ordering::SeqCst);
    let rep401 = XenOrchestraEventsReader::read(XoEventsReadRequest {
        transport: transport.clone(),
        where_str: "xo.lab:443".to_string(),
        token: "valid_token_123".to_string(),
        state: &state,
        pool_ids: std::slice::from_ref(&p1),
        token_summary: Some(&good_token),
        now: Arc::new(|| ts(1_700_000_100)),
        budget: Duration::from_secs(60),
        probe_version: "18.8.0",
    })
    .await;
    assert!(rep401.pools.is_empty());
    assert!(rep401.backup_runs.is_none());
    assert!(rep401
        .problems
        .messages
        .as_deref()
        .is_some_and(|m| m.contains("refused the API token")));

    // 4. Unsafe cookie token & blocked token
    let rep_unsafe = XenOrchestraEventsReader::read(XoEventsReadRequest {
        transport: transport.clone(),
        where_str: "xo.lab:443".to_string(),
        token: "bad; token\r\n".to_string(),
        state: &state,
        pool_ids: std::slice::from_ref(&p1),
        token_summary: Some(&good_token),
        now: Arc::new(|| ts(1_700_000_100)),
        budget: Duration::from_secs(60),
        probe_version: "18.8.0",
    })
    .await;
    assert!(rep_unsafe
        .problems
        .messages
        .as_deref()
        .is_some_and(|m| m.contains("never do")));

    let blocked_tok = XcpNgApiTokenSummary {
        error_code: Some(XcpNgCollectionErrorCode::TokenRejected),
        ..Default::default()
    };
    let rep_blocked = XenOrchestraEventsReader::read(XoEventsReadRequest {
        transport,
        where_str: "xo.lab:443".to_string(),
        token: "tok".to_string(),
        state: &state,
        pool_ids: std::slice::from_ref(&p1),
        token_summary: Some(&blocked_tok),
        now: Arc::new(|| ts(1_700_000_100)),
        budget: Duration::from_secs(60),
        probe_version: "18.8.0",
    })
    .await;
    assert!(rep_blocked.problems.backups.is_some());
}

// ---------------------------------------------------------------------------
// 4. xo_collector.rs, errors.rs, http.rs, openmetrics.rs & mod.rs
// ---------------------------------------------------------------------------

#[tokio::test]
async fn xo_client_and_collector_cover_plugin_token_scrape_and_error_paths() -> TestResult {
    // XenOrchestraClient::check_plugin_answers
    let t = ScriptedXcpTransport::new(vec![
        Ok(json_resp(200, json!({"status": "ok"}))),
        Ok(json_resp(200, json!({"status": "other"}))),
        Ok(plain_resp(
            502,
            "There was a problem proxying this request.",
        )),
        Ok(plain_resp(401, "unauth")),
        Ok(plain_resp(404, "not found")),
    ]);
    let client = XenOrchestraClient::new(t, "xo.lab", 443, "18.8.0");
    client
        .check_plugin_answers()
        .await
        .map_err(|e| e.to_string())?;
    assert!(matches!(
        client.check_plugin_answers().await,
        Err(XcpNgCollectorError::Decision {
            code: XcpNgCollectionErrorCode::NotXenOrchestra,
            ..
        })
    ));
    assert!(matches!(
        client.check_plugin_answers().await,
        Err(XcpNgCollectorError::Decision {
            code: XcpNgCollectionErrorCode::PluginNotLoaded,
            ..
        })
    ));
    client
        .check_plugin_answers()
        .await
        .map_err(|e| e.to_string())?;
    assert!(matches!(
        client.check_plugin_answers().await,
        Err(XcpNgCollectorError::Decision {
            code: XcpNgCollectionErrorCode::NotXenOrchestra,
            ..
        })
    ));

    // XenOrchestraClient::read_metrics & read_plugin_state
    let t2 = ScriptedXcpTransport::new(vec![
        Ok(plain_resp(200, "<!DOCTYPE html><html></html>")),
        Ok(json_resp(
            401,
            json!({"error": "Query is not authenticated"}),
        )),
        Ok(json_resp(401, json!({"error": "wrong"}))),
        Ok(plain_resp(
            500,
            "There was a problem proxying this request.",
        )),
        Ok(plain_resp(404, "not found")),
        Ok(json_resp(503, json!({"error": "busy"}))),
        // read_plugin_state
        Ok(plain_resp(404, "missing")),
        Ok(plain_resp(500, "err")),
        Ok(json_resp(200, json!({"loaded": true}))),
        Ok(json_resp(200, json!({"loaded": false}))),
        Ok(json_resp(200, json!([]))),
    ]);
    let c2 = XenOrchestraClient::new(t2, "xo.lab", 443, "18.8.0");
    assert!(matches!(
        c2.read_metrics("s").await,
        Err(XcpNgCollectorError::Decision {
            code: XcpNgCollectionErrorCode::NotXenOrchestra,
            ..
        })
    ));
    assert!(matches!(
        c2.read_metrics("s").await,
        Err(XcpNgCollectorError::Decision {
            code: XcpNgCollectionErrorCode::WrongSecret,
            ..
        })
    ));
    assert!(matches!(
        c2.read_metrics("s").await,
        Err(XcpNgCollectorError::Decision {
            code: XcpNgCollectionErrorCode::WrongSecret,
            ..
        })
    ));
    assert!(matches!(
        c2.read_metrics("s").await,
        Err(XcpNgCollectorError::Decision {
            code: XcpNgCollectionErrorCode::PluginNotLoaded,
            ..
        })
    ));
    assert!(matches!(
        c2.read_metrics("s").await,
        Err(XcpNgCollectorError::Decision {
            code: XcpNgCollectionErrorCode::NotXenOrchestra,
            ..
        })
    ));
    assert!(matches!(
        c2.read_metrics("s").await,
        Err(XcpNgCollectorError::Decision {
            code: XcpNgCollectionErrorCode::ApiError,
            ..
        })
    ));
    assert_eq!(
        c2.read_plugin_state("tok")
            .await
            .map_err(|e| e.to_string())?,
        Some(XenOrchestraPluginState::Missing)
    );
    assert_eq!(
        c2.read_plugin_state("tok")
            .await
            .map_err(|e| e.to_string())?,
        None
    );
    assert_eq!(
        c2.read_plugin_state("tok")
            .await
            .map_err(|e| e.to_string())?,
        Some(XenOrchestraPluginState::Loaded)
    );
    assert_eq!(
        c2.read_plugin_state("tok")
            .await
            .map_err(|e| e.to_string())?,
        Some(XenOrchestraPluginState::NotLoaded)
    );
    assert_eq!(
        c2.read_plugin_state("tok")
            .await
            .map_err(|e| e.to_string())?,
        None
    );

    // XenOrchestraClient::read_api_token: invalid redirect, 401, 500, non-JSON, missing id,
    // valid redirect + non-read-only ACL, missing alarms ACL, and full read-only with expiration
    let mut bad_redir_headers = BTreeMap::new();
    bad_redir_headers.insert("location".to_string(), vec!["https://evil/x".to_string()]);
    let mut good_redir_headers = BTreeMap::new();
    good_redir_headers.insert(
        "location".to_string(),
        vec!["/rest/v0/users/u-1".to_string()],
    );
    let t3 = ScriptedXcpTransport::new(vec![
        Ok(XcpNgHttpResponse {
            status: 302,
            headers: bad_redir_headers,
            body: String::new(),
        }),
        Ok(plain_resp(401, "nope")),
        Ok(plain_resp(500, "err")),
        Ok(plain_resp(200, "not-json")),
        Ok(json_resp(200, json!({"name": "ro"}))), // missing id
        // Redirect + write ACL -> TokenNotReadOnly
        Ok(XcpNgHttpResponse {
            status: 302,
            headers: good_redir_headers.clone(),
            body: String::new(),
        }),
        Ok(json_resp(200, json!({"id": "u-1", "email": "ro@lab"}))),
        Ok(json_resp(
            200,
            json!([{"id": "tok-1", "expiration": 1_800_000_000_000_i64}]),
        )),
        Ok(json_resp(
            200,
            json!([
                {"action": "read", "resource": "alarm", "effect": "allow"},
                {"action": "write", "resource": "vm", "effect": "allow"},
                {"action": "delete", "resource": "vm", "effect": "deny"}
            ]),
        )),
        // Missing alarms/messages/backup-logs -> TokenCannotReadAlarms
        Ok(json_resp(200, json!({"id": "u-2", "username": "limited"}))),
        Ok(json_resp(200, json!([]))),
        Ok(json_resp(
            200,
            json!([{"action": "read", "resource": "pool", "effect": "allow"}]),
        )),
        // priv endpoint non-200 -> ApiError
        Ok(json_resp(200, json!({"id": "u-3", "name": "no-priv"}))),
        Ok(json_resp(200, json!([]))),
        Ok(plain_resp(404, "no priv")),
    ]);
    let c3 = XenOrchestraClient::new(t3, "xo.lab", 443, "18.8.0");
    assert_eq!(
        c3.read_api_token("tok-1")
            .await
            .map_err(|e| e.to_string())?
            .error_code,
        Some(XcpNgCollectionErrorCode::ApiError)
    );
    assert_eq!(
        c3.read_api_token("tok-1")
            .await
            .map_err(|e| e.to_string())?
            .error_code,
        Some(XcpNgCollectionErrorCode::TokenRejected)
    );
    assert_eq!(
        c3.read_api_token("tok-1")
            .await
            .map_err(|e| e.to_string())?
            .error_code,
        Some(XcpNgCollectionErrorCode::ApiError)
    );
    assert_eq!(
        c3.read_api_token("tok-1")
            .await
            .map_err(|e| e.to_string())?
            .error_code,
        Some(XcpNgCollectionErrorCode::ApiError)
    );
    assert_eq!(
        c3.read_api_token("tok-1")
            .await
            .map_err(|e| e.to_string())?
            .error_code,
        Some(XcpNgCollectionErrorCode::ApiError)
    );
    let write_acl = c3
        .read_api_token("tok-1")
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(
        write_acl.error_code,
        Some(XcpNgCollectionErrorCode::TokenNotReadOnly)
    );
    assert!(write_acl.expires_at.is_some());
    let missing_acl = c3
        .read_api_token("tok-2")
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(
        missing_acl.error_code,
        Some(XcpNgCollectionErrorCode::TokenCannotReadAlarms)
    );
    let no_priv = c3
        .read_api_token("tok-3")
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(no_priv.error_code, Some(XcpNgCollectionErrorCode::ApiError));

    // read_scrape errors
    assert!(matches!(
        read_scrape("# No connected hosts\n", "xo:443"),
        Err(XcpNgCollectorError::Decision {
            code: XcpNgCollectionErrorCode::NoPools,
            ..
        })
    ));
    assert!(matches!(
        read_scrape("<html>not openmetrics</html>\n", "xo:443"),
        Err(XcpNgCollectorError::Decision {
            code: XcpNgCollectionErrorCode::NotXenOrchestra,
            ..
        })
    ));
    assert!(matches!(
        read_scrape("other_metric 1\n", "xo:443"),
        Err(XcpNgCollectorError::Decision {
            code: XcpNgCollectionErrorCode::NoPools,
            ..
        })
    ));

    // XenOrchestraCollector: invalid addr, missing secret, test without API token (warning),
    // test with PluginNotLoaded -> PluginNotLoaded (NotLoaded) & PayloadTooLarge
    let xo_state = XenOrchestraCollectorState::new();
    let sample_body = "bad line\nxcp_pool_connected{pool_id=\"11111111-1111-1111-1111-111111111111\",pool_name=\"P1\"} 1\n# EOF\n";
    let deps_tiny = XcpNgCollectorDeps {
        resolve: Arc::new(|_, _, _| {
            Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]) })
        }),
        create_transport: Arc::new(move |_, _, _, _| {
            ScriptedXcpTransport::new(vec![Ok(plain_resp(200, sample_body))])
        }),
        now: Arc::new(|| ts(1_700_000_000)),
        scope_version: "18.8.0".to_string(),
        max_payload_bytes: 10,
        collection_timeout: Some(Duration::from_secs(5)),
        test_timeout: Some(Duration::from_secs(5)),
        token_check_interval: None,
    };
    let xo_job = XcpNgCollectionJob {
        xcp_ng_connection_id: "xo-1".to_string(),
        connection_name: "XO".to_string(),
        connection_type: XcpNgConnectionType::XenOrchestra,
        address: "https://xo.lab".to_string(),
        trusted_certificate_fingerprint: None,
        collection_interval_in_minutes: 1,
        settings_version: 1,
        open_metrics_secret: Some("sec".to_string()),
        api_token: None,
        username: None,
        password: None,
        xapi_pool_id: None,
        xapi_master_address: None,
        xapi_pool_hosts: None,
        message_watermark: None,
        events: None,
    };
    assert_eq!(
        XenOrchestraCollector::collect_with_deps(&xo_job, &xo_state, &deps_tiny)
            .await
            .error_code,
        Some(XcpNgCollectionErrorCode::PayloadTooLarge)
    );
    let no_sec_job = XcpNgCollectionJob {
        open_metrics_secret: None,
        ..xo_job.clone()
    };
    assert_eq!(
        XenOrchestraCollector::collect_with_deps(&no_sec_job, &xo_state, &deps_tiny)
            .await
            .error_code,
        Some(XcpNgCollectionErrorCode::WrongSecret)
    );
    let bad_xo_addr = XcpNgCollectionJob {
        address: "http://bad".to_string(),
        ..xo_job
    };
    assert_eq!(
        XenOrchestraCollector::collect_with_deps(&bad_xo_addr, &xo_state, &deps_tiny)
            .await
            .error_code,
        Some(XcpNgCollectionErrorCode::InvalidAddress)
    );

    // Test mode: no API token warning + plugin NotLoaded refined message
    let deps_test = XcpNgCollectorDeps {
        resolve: Arc::new(|_, _, _| {
            Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]) })
        }),
        create_transport: Arc::new(move |_, _, _, _| {
            ScriptedXcpTransport::new(vec![
                Ok(json_resp(200, json!({"status": "ok"}))),
                Ok(plain_resp(200, sample_body)),
            ])
        }),
        now: Arc::new(|| ts(1_700_000_000)),
        scope_version: "18.8.0".to_string(),
        max_payload_bytes: 10 * 1024 * 1024,
        collection_timeout: Some(Duration::from_secs(5)),
        test_timeout: Some(Duration::from_secs(5)),
        token_check_interval: None,
    };
    let xo_test = XcpNgConnectionTestJob {
        xcp_ng_connection_test_id: "xt-1".to_string(),
        connection_type: XcpNgConnectionType::XenOrchestra,
        address: "https://xo.lab".to_string(),
        trusted_certificate_fingerprint: None,
        open_metrics_secret: Some("sec".to_string()),
        api_token: None,
        username: None,
        password: None,
    };
    let t_no_tok = XenOrchestraCollector::test_with_deps(&xo_test, &deps_test).await;
    assert_eq!(t_no_tok.status, "Succeeded");
    assert!(t_no_tok
        .summary
        .as_ref()
        .is_some_and(|s| s.warnings.iter().any(|w| w.contains("No API token"))));

    let deps_not_loaded = XcpNgCollectorDeps {
        create_transport: Arc::new(move |_, _, _, _| {
            ScriptedXcpTransport::new(vec![
                Ok(plain_resp(
                    500,
                    "There was a problem proxying this request.",
                )),
                Ok(json_resp(200, json!({"loaded": false}))),
            ])
        }),
        ..deps_test
    };
    let xo_test_tok = XcpNgConnectionTestJob {
        api_token: Some("tok".to_string()),
        ..xo_test
    };
    let t_nl = XenOrchestraCollector::test_with_deps(&xo_test_tok, &deps_not_loaded).await;
    assert_eq!(
        t_nl.error_code,
        Some(XcpNgCollectionErrorCode::PluginNotLoaded)
    );
    assert!(t_nl
        .error_message
        .as_deref()
        .is_some_and(|m| m.contains("Auto-load")));
    Ok(())
}

#[tokio::test]
async fn xcp_ng_errors_http_openmetrics_and_mod_helpers_cover_all_variants() -> TestResult {
    // classify_xcp_ng_error every variant + Display
    let ctx = XcpNgErrorContext {
        host: "xo.lab",
        port: 443,
        what: "Xen Orchestra",
    };
    let cert = Box::new(XcpNgPresentedCertificate {
        fingerprint256: "AA:BB".to_string(),
        subject: "".to_string(),
        issuer: "".to_string(),
        valid_from: None,
        valid_to: None,
        subject_alt_name: None,
        is_self_signed: true,
        verification_error: None,
    });
    assert!(
        describe_certificate_refusal(false, &cert, "xo:443", "XO", None)
            .contains("an unnamed subject")
    );
    assert!(describe_certificate_refusal(
        true,
        &cert,
        "xo:443",
        "XO",
        Some("11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00")
    )
    .contains("trusted "));

    for (err, expected) in [
        (
            XcpNgCollectorError::decision(XcpNgCollectionErrorCode::WrongSecret, "bad"),
            XcpNgCollectionErrorCode::WrongSecret,
        ),
        (
            XcpNgCollectorError::XapiFault {
                code: "OTHER".to_string(),
                params: vec!["x".to_string()],
                method: "m".to_string(),
            },
            XcpNgCollectionErrorCode::ApiError,
        ),
        (
            XcpNgCollectorError::NotXapi {
                message: "404".to_string(),
                status: 404,
            },
            XcpNgCollectionErrorCode::NotXapi,
        ),
        (
            XcpNgCollectorError::Transport(XcpNgTransportError::CertificateUntrusted {
                message: "u".to_string(),
                cert: cert.clone(),
            }),
            XcpNgCollectionErrorCode::UntrustedCertificate,
        ),
        (
            XcpNgCollectorError::Transport(XcpNgTransportError::CertificateChanged {
                message: "c".to_string(),
                cert,
            }),
            XcpNgCollectionErrorCode::CertificateChanged,
        ),
        (
            XcpNgCollectorError::Transport(XcpNgTransportError::AddressNotFound("nf".to_string())),
            XcpNgCollectionErrorCode::AddressNotFound,
        ),
        (
            XcpNgCollectorError::Transport(XcpNgTransportError::AddressNotAllowed(
                "na".to_string(),
            )),
            XcpNgCollectionErrorCode::AddressNotAllowed,
        ),
        (
            XcpNgCollectorError::Transport(XcpNgTransportError::ConnectionRefused(
                "cr".to_string(),
            )),
            XcpNgCollectionErrorCode::ConnectionRefused,
        ),
        (
            XcpNgCollectorError::Transport(XcpNgTransportError::ConnectionTimedOut(
                "ct".to_string(),
            )),
            XcpNgCollectionErrorCode::ConnectionTimedOut,
        ),
        (
            XcpNgCollectorError::Transport(XcpNgTransportError::ConnectionFailed {
                code: "ECONNRESET",
                message: "reset".to_string(),
            }),
            XcpNgCollectionErrorCode::ConnectionFailed,
        ),
        (
            XcpNgCollectorError::Transport(XcpNgTransportError::TlsFailed(
                "The secure connection failed".to_string(),
            )),
            XcpNgCollectionErrorCode::TlsFailed,
        ),
        (
            XcpNgCollectorError::Transport(XcpNgTransportError::TlsFailed("alert".to_string())),
            XcpNgCollectionErrorCode::TlsFailed,
        ),
        (
            XcpNgCollectorError::Transport(XcpNgTransportError::RequestTimedOut("rt".to_string())),
            XcpNgCollectionErrorCode::TimedOut,
        ),
    ] {
        assert!(!format!("{err}").is_empty());
        assert_eq!(classify_xcp_ng_error(&err, ctx, None).code, expected);
    }

    // http.rs helpers & transport refused
    let resp = json_resp(200, json!({"ok": true}));
    assert_eq!(read_header(&resp, "Content-Type"), "application/json");
    assert!(read_json_body(&resp).is_some());
    assert!(judge_peer_certificate("xo", b"", false, None, None).is_err());
    let sample = b"cert-bytes";
    let fp = sha256_fingerprint_der(sample);
    assert!(judge_peer_certificate("xo", sample, false, Some("err"), None).is_err());
    assert!(judge_peer_certificate("xo", sample, false, None, Some(&fp)).is_ok());
    assert!(matches!(
        resolve_xcp_ng_addresses("no-such-host.invalid", 443, "XO").await,
        Err(XcpNgTransportError::AddressNotFound(_))
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    drop(listener);
    let http_tx = XcpNgHttpTransport::new(
        "127.0.0.1".to_string(),
        port,
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        None,
        crate::trusted_ca::TrustedCas::default(),
        Some(Duration::from_secs(2)),
    );
    assert!(format!("{http_tx:?}").contains("XcpNgHttpTransport"));
    assert!(matches!(
        http_tx
            .send(XcpNgHttpRequest {
                method: "GET".to_string(),
                path: "/openmetrics/health".to_string(),
                headers: BTreeMap::new(),
                body: None,
            })
            .await,
        Err(XcpNgTransportError::ConnectionRefused(_))
    ));

    // openmetrics.rs edge cases
    for (tok, expected) in [
        ("gauge", OpenMetricsType::Gauge),
        ("counter", OpenMetricsType::Counter),
        ("histogram", OpenMetricsType::Histogram),
        ("summary", OpenMetricsType::Summary),
        ("stateset", OpenMetricsType::Stateset),
        ("info", OpenMetricsType::Info),
        ("gaugehistogram", OpenMetricsType::GaugeHistogram),
        ("mystery", OpenMetricsType::Unknown),
    ] {
        let parsed = OpenMetricsType::from_token(tok);
        assert_eq!(parsed, expected);
        assert!(!parsed.as_str().is_empty());
    }
    assert_eq!(unescape_openmetrics("a\\qb\\"), "a\\qb\\");
    assert_eq!(parse_openmetrics_number("1.5e+2"), Some(150.0));
    assert_eq!(parse_openmetrics_number(".5"), Some(0.5));
    assert_eq!(parse_openmetrics_number("."), None);
    assert_eq!(parse_openmetrics_number("1e"), None);
    assert_eq!(parse_openmetrics_number(""), None);
    assert!(parse_openmetrics_sample_line("1bad 1").is_none());
    assert!(parse_openmetrics_sample_line("m{1bad=\"a\"} 1").is_none());
    assert!(parse_openmetrics_sample_line("m{a=1} 1").is_none());
    assert!(parse_openmetrics_sample_line("m{a=\"unclosed} 1").is_none());
    assert!(parse_openmetrics_sample_line("m{a=\"1\"").is_none());
    assert!(parse_openmetrics_sample_line("m").is_none());
    assert!(parse_openmetrics_sample_line("m 1 2 3").is_none());
    assert!(parse_openmetrics_sample_line("m 1 NaN").is_none());
    let long_invalid = "!".repeat(150);
    let om = parse_openmetrics_text(&format!(
        "# UNIT m bytes\n# BAD comment\n# TYPE req counter\nreq_total 5\n{long_invalid}\n"
    ));
    assert_eq!(om.samples.len(), 1);
    assert_eq!(om.samples[0].family, "req");
    assert!(om
        .first_invalid_line
        .as_deref()
        .is_some_and(|l| l.ends_with('…')));

    // mod.rs helpers & Debug redaction
    assert_eq!(format_size(50 * 1024 * 1024), "50 MiB");
    assert_eq!(format_size(2 * 1024 * 1024), "2.0 MiB");
    assert_eq!(format_size(500), "1 KiB");
    assert_eq!(get_collection_budget(0), Duration::from_secs(60));
    assert_eq!(get_collection_budget(10), Duration::from_secs(300));
    let parsed_job = parse_collection_job(&json!({
        "id": "j1",
        "name": "Lab",
        "connectionType": "Xapi",
        "endpointUrl": "https://10.0.0.1",
        "collectionIntervalInMinutes": 2,
        "collectionSettingsVersion": 7,
        "username": "root",
        "password": "secret-password"
    }))
    .ok_or("job")?;
    assert!(!format!("{parsed_job:?}").contains("secret-password"));
    let parsed_test = parse_connection_test_job(&json!({
        "id": "t1",
        "connectionType": "XenOrchestra",
        "address": "https://xo.lab",
        "openMetricsSecret": "top-secret"
    }))
    .ok_or("test")?;
    assert!(!format!("{parsed_test:?}").contains("top-secret"));
    let prod_deps = XcpNgCollectorDeps::production(
        crate::trusted_ca::TrustedCas::default(),
        "18.8.0".to_string(),
    );
    assert!(format!("{prod_deps:?}").contains("XcpNgCollectorDeps"));
    let _ = XcpNgCollectorState::new();
    let _ = XcpNgAddress {
        url: "https://xo.lab".to_string(),
        host: "xo.lab".to_string(),
        port: 443,
        is_ip_address: false,
    };
    Ok(())
}

#[tokio::test]
async fn xcp_ng_d5_covers_xo_events_reader_errors_blockers_budget_and_patches() -> TestResult {
    #[derive(Debug)]
    struct StaticRespTransport {
        status: u16,
        body: String,
    }
    #[async_trait]
    impl XcpNgTransport for StaticRespTransport {
        async fn send(
            &self,
            _req: XcpNgHttpRequest,
        ) -> Result<XcpNgHttpResponse, XcpNgTransportError> {
            Ok(XcpNgHttpResponse {
                status: self.status,
                headers: BTreeMap::new(),
                body: self.body.clone(),
            })
        }
    }

    let pools = vec!["p-1".to_string()];
    let mut job_state = XcpNgEventsJobState {
        pools: vec![XcpNgPoolEventsJobState {
            pool_id: "p-1".to_string(),
            message_watermark: Some(XcpNgMessageWatermark {
                read_until: "2023-11-14T22:13:20.000Z".to_string(),
                uuids_at_read_until: vec!["m0".to_string()],
            }),
            open_message_ids: Vec::new(),
        }],
        backup_watermark: None,
        check_patches: true,
    };

    // 1. Token blocker from token_summary
    let blocked_summary = XcpNgApiTokenSummary {
        expires_at: None,
        user_name: Some("ro@lab".into()),
        is_read_only: Some(false),
        can_read_alarms: Some(false),
        can_read_messages: Some(false),
        can_read_backup_logs: Some(false),
        error_code: None,
        error_message: None,
    };
    let tr_200: Arc<dyn XcpNgTransport> = Arc::new(StaticRespTransport {
        status: 200,
        body: "[]".into(),
    });
    let r_blk = XenOrchestraEventsReader::read(XoEventsReadRequest {
        transport: Arc::clone(&tr_200),
        where_str: "xo.lab".into(),
        token: "valid-tok".into(),
        state: &job_state,
        pool_ids: &pools,
        token_summary: Some(&blocked_summary),
        now: Arc::new(|| ts(1_700_000_100)),
        budget: Duration::from_secs(30),
        probe_version: "18.8.0",
    })
    .await;
    assert!(r_blk.problems.messages.is_some() && r_blk.problems.backups.is_some());

    // 2. Cookie-unsafe token -> refuses without sending
    let r_bad_tok = XenOrchestraEventsReader::read(XoEventsReadRequest {
        transport: Arc::clone(&tr_200),
        where_str: "xo.lab".into(),
        token: "bad;token\r\n".into(),
        state: &job_state,
        pool_ids: &pools,
        token_summary: None,
        now: Arc::new(|| ts(1_700_000_100)),
        budget: Duration::from_secs(30),
        probe_version: "18.8.0",
    })
    .await;
    assert!(r_bad_tok
        .problems
        .messages
        .as_deref()
        .is_some_and(|m| m.contains("characters")));

    // 3. HTTP 401 -> token_rejected short-circuits subsequent reads
    let tr_401: Arc<dyn XcpNgTransport> = Arc::new(StaticRespTransport {
        status: 401,
        body: "{}".into(),
    });
    let r_401 = XenOrchestraEventsReader::read(XoEventsReadRequest {
        transport: tr_401,
        where_str: "xo.lab".into(),
        token: "tok".into(),
        state: &job_state,
        pool_ids: &pools,
        token_summary: None,
        now: Arc::new(|| ts(1_700_000_100)),
        budget: Duration::from_secs(30),
        probe_version: "18.8.0",
    })
    .await;
    assert!(r_401
        .problems
        .messages
        .as_deref()
        .is_some_and(|m| m.contains("refused")));

    // 4. HTTP 403, HTTP 404, HTTP 500, and non-JSON 200 -> describe_err all arms + patches error!
    for (status, body, expected) in [
        (403u16, "{}", "403"),
        (404u16, "{}", "404"),
        (500u16, "{}", "HTTP 500"),
        (200u16, "<html>not json</html>", "not JSON"),
    ] {
        let tr: Arc<dyn XcpNgTransport> = Arc::new(StaticRespTransport {
            status,
            body: body.into(),
        });
        let r = XenOrchestraEventsReader::read(XoEventsReadRequest {
            transport: tr,
            where_str: "xo.lab".into(),
            token: "tok".into(),
            state: &job_state,
            pool_ids: &pools,
            token_summary: None,
            now: Arc::new(|| ts(1_700_000_100)),
            budget: Duration::from_secs(30),
            probe_version: "18.8.0",
        })
        .await;
        assert!(
            r.problems
                .messages
                .as_deref()
                .is_some_and(|m| m.contains(expected)),
            "status={status} problems={:?}",
            r.problems
        );
        assert!(r.problems.patches.is_some());
    }

    // 5. Over-budget clock skips backups with warning!
    let tick = Arc::new(AtomicUsize::new(0));
    let tick_c = Arc::clone(&tick);
    job_state.check_patches = false;
    let r_budget = XenOrchestraEventsReader::read(XoEventsReadRequest {
        transport: tr_200,
        where_str: "xo.lab".into(),
        token: "tok".into(),
        state: &job_state,
        pool_ids: &pools,
        token_summary: None,
        now: Arc::new(move || {
            let step = tick_c.fetch_add(1, Ordering::SeqCst) as i64;
            ts(1_700_000_100 + step * 120)
        }),
        budget: Duration::from_secs(10),
        probe_version: "18.8.0",
    })
    .await;
    assert!(r_budget
        .warnings
        .iter()
        .any(|w| w.contains("took too long")));

    // 6. Top-level XcpNgCollector::collect & ::test production dispatch (invalid address -> fast fail)
    let state = XcpNgCollectorState::new();
    let bad_cjob = XcpNgCollectionJob {
        xcp_ng_connection_id: "x-bad".into(),
        connection_name: "Bad".into(),
        connection_type: XcpNgConnectionType::XenOrchestra,
        address: "http://127.0.0.1".into(),
        trusted_certificate_fingerprint: None,
        collection_interval_in_minutes: 5,
        settings_version: 1,
        open_metrics_secret: None,
        api_token: None,
        username: None,
        password: None,
        xapi_pool_id: None,
        xapi_master_address: None,
        xapi_pool_hosts: None,
        message_watermark: None,
        events: None,
    };
    let bad_crep = XcpNgCollector::collect(
        &bad_cjob,
        &state,
        crate::trusted_ca::TrustedCas::default(),
        "18.8.0",
    )
    .await;
    assert_eq!(bad_crep.status, "Failed");
    let bad_tjob = XcpNgConnectionTestJob {
        xcp_ng_connection_test_id: "xt-bad".into(),
        connection_type: XcpNgConnectionType::Xapi,
        address: "http://127.0.0.1".into(),
        trusted_certificate_fingerprint: None,
        open_metrics_secret: None,
        api_token: None,
        username: None,
        password: None,
    };
    let bad_trep = XcpNgCollector::test(
        &bad_tjob,
        crate::trusted_ca::TrustedCas::default(),
        "18.8.0",
    )
    .await;
    assert_eq!(bad_trep.status, "Failed");

    // 7. XapiCollector::test_with_deps timeout & InvalidLogin failure!
    #[derive(Debug)]
    struct SlowXapiTransport;
    #[async_trait]
    impl XcpNgTransport for SlowXapiTransport {
        async fn send(
            &self,
            _req: XcpNgHttpRequest,
        ) -> Result<XcpNgHttpResponse, XcpNgTransportError> {
            tokio::time::sleep(Duration::from_millis(200)).await;
            Ok(XcpNgHttpResponse {
                status: 200,
                headers: BTreeMap::new(),
                body: String::new(),
            })
        }
    }
    let slow_xapi_deps = XcpNgCollectorDeps {
        resolve: Arc::new(|_, _, _| {
            Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]) })
        }),
        create_transport: Arc::new(|_, _, _, _| Arc::new(SlowXapiTransport)),
        now: Arc::new(Utc::now),
        scope_version: "18.8.0".into(),
        max_payload_bytes: 1_000_000,
        collection_timeout: Some(Duration::from_millis(20)),
        test_timeout: Some(Duration::from_millis(20)),
        token_check_interval: None,
    };
    let xapi_tjob = XcpNgConnectionTestJob {
        xcp_ng_connection_test_id: "xt-to".into(),
        connection_type: XcpNgConnectionType::Xapi,
        address: "https://10.0.0.1".into(),
        trusted_certificate_fingerprint: None,
        open_metrics_secret: None,
        api_token: None,
        username: Some("root".into()),
        password: Some("pw".into()),
    };
    let xapi_to_rep = XapiCollector::test_with_deps(&xapi_tjob, &slow_xapi_deps).await;
    assert_eq!(
        xapi_to_rep.error_code,
        Some(XcpNgCollectionErrorCode::TimedOut)
    );
    let xapi_cjob = XcpNgCollectionJob {
        xcp_ng_connection_id: "xc-to".into(),
        connection_name: "p".into(),
        connection_type: XcpNgConnectionType::Xapi,
        address: "https://10.0.0.1".into(),
        trusted_certificate_fingerprint: None,
        collection_interval_in_minutes: 1,
        settings_version: 1,
        open_metrics_secret: None,
        api_token: None,
        username: Some("root".into()),
        password: Some("pw".into()),
        xapi_pool_id: None,
        xapi_master_address: None,
        xapi_pool_hosts: None,
        message_watermark: None,
        events: None,
    };
    let xapi_col_to = XapiCollector::collect_with_deps(
        &xapi_cjob,
        &XapiCollectorState::default(),
        &slow_xapi_deps,
    )
    .await;
    assert_eq!(
        xapi_col_to.error_code,
        Some(XcpNgCollectionErrorCode::TimedOut)
    );

    #[derive(Debug)]
    struct AuthFailXapiTransport;
    #[async_trait]
    impl XcpNgTransport for AuthFailXapiTransport {
        async fn send(
            &self,
            _req: XcpNgHttpRequest,
        ) -> Result<XcpNgHttpResponse, XcpNgTransportError> {
            Ok(json_resp(
                200,
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "error": ["SESSION_AUTHENTICATION_FAILED"]
                }),
            ))
        }
    }
    let auth_fail_deps = XcpNgCollectorDeps {
        create_transport: Arc::new(|_, _, _, _| Arc::new(AuthFailXapiTransport)),
        test_timeout: Some(Duration::from_secs(2)),
        ..slow_xapi_deps
    };
    let xapi_auth_rep = XapiCollector::test_with_deps(&xapi_tjob, &auth_fail_deps).await;
    assert_eq!(
        xapi_auth_rep.error_code,
        Some(XcpNgCollectionErrorCode::InvalidLogin)
    );

    Ok(())
}
