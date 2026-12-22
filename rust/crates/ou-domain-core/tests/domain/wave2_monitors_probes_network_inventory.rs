//! Comprehensive Wave 2 integration & invariant test suite for `ou-domain-core`:
//! MonitorStatusTimelineEngine (uptime excluding isMonitoringOff + screenshot stripping),
//! MonitorAPI, MonitorTemplateAPI, MonitorTemplateChangeAPI, MonitorGroupAPI,
//! ProbeAPI, PacketCaptureAPI, NetworkDevice/Site/Discovery/Traffic/Controller APIs,
//! Inventory/Host/Kubernetes/CloudConnection/ResourceAiAccess APIs.

use crate::twin::TwinStore;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_core::monitors_probes::{MonitorStatusTimelineEngine, RecordMonitorStatusInput};
use ou_domain_core::{
    build_router, CloudConnectionRecord, CoreDomainConfig, CoreDomainState, HostLogSessionRecord,
    HostRecord, MonitorGroupRecord, MonitorRecord, MonitorStatusRecord, MonitorTemplateRecord,
    NetworkDeviceRecord, NetworkDiscoveredDeviceRecord, NetworkSiteRecord, OpenStackNoticeRecord,
    PacketCaptureRecord, ProbeRecord, ProjectRecord, ResourceAiAgentRecord, StoredFileRecord,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJ_ID: &str = "11111111-1111-4111-8111-111111111111";
const USER_ADMIN: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const MON_1: &str = "21111111-1111-4111-8111-111111111111";
const MGRP_1: &str = "22222222-2222-4222-8222-222222222222";
const MTPL_1: &str = "23333333-3333-4333-8333-333333333333";
const PROBE_1: &str = "31111111-1111-4111-8111-111111111111";
const GLOBAL_PROBE_ONLY: &str = "31111111-1111-4111-8111-111111111112";
const PCAP_1: &str = "32222222-2222-4222-8222-222222222222";
const PCAP_FILE: &str = "33333333-3333-4333-8333-333333333333";
const DEV_1: &str = "41111111-1111-4111-8111-111111111111";
/// The project's monitor statuses: up, with monitoring off, and down.
const STATUS_UP: &str = "5b111111-1111-4111-8111-111111111111";
const STATUS_OFF: &str = "5b222222-2222-4222-8222-222222222222";
const STATUS_DOWN: &str = "5b333333-3333-4333-8333-333333333333";
const SITE_1: &str = "42222222-2222-4222-8222-222222222222";
const SITE_EMPTY: &str = "42222222-2222-4222-8222-222222222223";
const DISC_1: &str = "43333333-3333-4333-8333-333333333333";
const HOST_1: &str = "51111111-1111-4111-8111-111111111111";
const HLOG_1: &str = "52222222-2222-4222-8222-222222222222";
const CLOUD_1: &str = "61111111-1111-4111-8111-111111111111";

fn setup_wave2() -> Result<(axum::Router, Arc<CoreDomainState>, String), Box<dyn std::error::Error>>
{
    let resolver = Arc::new(InMemoryAuthResolver::new("core-wave2-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: PROJ_ID.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        USER_ADMIN,
        UserGlobalAccessPermission {
            project_ids: vec![PROJ_ID.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        USER_ADMIN,
        PROJ_ID,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectOwner"),
                UserPermission::allow("ProjectAdmin"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let admin_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: USER_ADMIN.to_string(),
        session_id: Some("sess-w2".to_string()),
        is_master_admin: true,
        exp: None,
    })?;

    let store = Arc::new(TwinStore::new(crate::ON_POSTGRES));
    store.insert_project(ProjectRecord::new(PROJ_ID, "Infra Prod"));
    store.insert_monitor(MonitorRecord {
        id: MON_1.to_string(),
        project_id: PROJ_ID.to_string(),
        name: "API Health".to_string(),
        monitor_type: "API".to_string(),
        current_monitor_status_id: STATUS_UP.to_string(),
        is_active: true,
        monitor_template_id: Some(MTPL_1.to_string()),
        network_device_id: Some(DEV_1.to_string()),
        probe_ids: vec![PROBE_1.to_string()],
        suggested_cloud_resources: vec!["arn:aws:ec2:us-east-1:123:instance/i-1".to_string()],
        ..MonitorRecord::default()
    });
    store.insert_monitor_status(MonitorStatusRecord {
        id: STATUS_UP.to_string(),
        project_id: PROJ_ID.to_string(),
        name: "Operational".to_string(),
        color: "#2ecc71".to_string(),
        is_operational_state: true,
        is_offline_state: false,
        priority: 1,
    });
    store.insert_monitor_status(MonitorStatusRecord {
        id: STATUS_DOWN.to_string(),
        project_id: PROJ_ID.to_string(),
        name: "Offline".to_string(),
        color: "#e74c3c".to_string(),
        is_operational_state: false,
        is_offline_state: true,
        priority: 3,
    });
    store.insert_monitor_group(MonitorGroupRecord {
        id: MGRP_1.to_string(),
        project_id: PROJ_ID.to_string(),
        name: "Core APIs".to_string(),
        monitor_ids: vec![MON_1.to_string()],
        label_ids: Vec::new(),
    });
    store.insert_monitor_template(MonitorTemplateRecord {
        id: MTPL_1.to_string(),
        project_id: PROJ_ID.to_string(),
        name: "HTTP Standard".to_string(),
        linked_monitor_ids: vec![MON_1.to_string()],
        last_synced_at_ms: None,
        label_ids: Vec::new(),
        ..MonitorTemplateRecord::default()
    });
    store.insert_probe(ProbeRecord {
        id: PROBE_1.to_string(),
        project_id: Some(PROJ_ID.to_string()),
        name: "US-East Probe".to_string(),
        is_global_probe: true,
        connection_status: "Connected".to_string(),
        device_poll_capacity: 100,
        active_device_polls: 12,
        self_checks: vec![json!({ "name": "dns", "ok": true })],
        key_refusal: None,
        recent_problems: Vec::new(),
        ..ProbeRecord::default()
    });
    store.insert_probe(ProbeRecord {
        id: GLOBAL_PROBE_ONLY.to_string(),
        project_id: None,
        name: "Global US-West Probe".to_string(),
        is_global_probe: true,
        connection_status: "Connected".to_string(),
        ..ProbeRecord::default()
    });
    store.insert_file(StoredFileRecord {
        id: PCAP_FILE.to_string(),
        project_id: Some(PROJ_ID.to_string()),
        uploader_user_id: Some(USER_ADMIN.to_string()),
        image_access_token: None,
        is_public: false,
        is_icon: false,
        name: "capture.pcap".to_string(),
        mime_type: "application/vnd.tcpdump.pcap".to_string(),
        bytes: vec![0xd4, 0xc3, 0xb2, 0xa1],
        readable_record_project_ids: vec![PROJ_ID.to_string()],
    });
    store.insert_packet_capture(PacketCaptureRecord {
        id: PCAP_1.to_string(),
        project_id: PROJ_ID.to_string(),
        name: "eth0 capture".to_string(),
        interface_name: "eth0".to_string(),
        bpf_filter: "tcp port 443".to_string(),
        probe_id: PROBE_1.to_string(),
        network_device_id: Some(DEV_1.to_string()),
        status: "Completed".to_string(),
        packet_count: 150,
        file_id: Some(PCAP_FILE.to_string()),
        stop_requested_at_ms: None,
    });
    store.insert_network_site(NetworkSiteRecord {
        id: SITE_1.to_string(),
        project_id: PROJ_ID.to_string(),
        name: "DC-East".to_string(),
        parent_site_id: None,
        latitude: Some(37.77),
        longitude: Some(-122.41),
        active_maintenance_windows: 0,
    });
    store.insert_network_site(NetworkSiteRecord {
        id: SITE_EMPTY.to_string(),
        project_id: PROJ_ID.to_string(),
        name: "Empty-Site".to_string(),
        parent_site_id: Some(SITE_1.to_string()),
        latitude: None,
        longitude: None,
        active_maintenance_windows: 0,
    });
    store.insert_network_device(NetworkDeviceRecord {
        id: DEV_1.to_string(),
        project_id: PROJ_ID.to_string(),
        name: "core-sw-01".to_string(),
        ip_address: "10.10.0.1".to_string(),
        site_id: Some(SITE_1.to_string()),
        status: "Up".to_string(),
        latency_ms: 1.5,
        neighbor_device_ids: Vec::new(),
        ..Default::default()
    });
    store.insert_discovered_device(NetworkDiscoveredDeviceRecord {
        id: DISC_1.to_string(),
        project_id: PROJ_ID.to_string(),
        scan_id: "scan-1".to_string(),
        ip_address: "10.10.0.2".to_string(),
        hostname: "edge-sw-02".to_string(),
        hidden_from_map: false,
    });
    store.insert_host(HostRecord {
        id: HOST_1.to_string(),
        project_id: PROJ_ID.to_string(),
        hostname: "web-01.prod".to_string(),
        cloud_resource_id: Some("i-012345".to_string()),
        needs_attention: true,
        attention_reason: Some("High disk usage".to_string()),
    });
    store.insert_host_log_session(HostLogSessionRecord {
        id: HLOG_1.to_string(),
        project_id: PROJ_ID.to_string(),
        host_id: HOST_1.to_string(),
        lines: vec!["systemd started".to_string(), "nginx ready".to_string()],
        ..Default::default()
    });
    store.insert_openstack_notice(OpenStackNoticeRecord {
        id: "os-1".to_string(),
        project_id: PROJ_ID.to_string(),
        cloud_id: CLOUD_1.to_string(),
        title: "Nova host evacuation".to_string(),
        enabled: true,
    });
    store.insert_cloud_connection(CloudConnectionRecord {
        id: CLOUD_1.to_string(),
        project_id: PROJ_ID.to_string(),
        provider: "AWS".to_string(),
        is_streaming: false,
        stream_key_hash: None,
        stream_key_hint: None,
        ..Default::default()
    });
    store.insert_resource_ai_agent(ResourceAiAgentRecord {
        project_id: PROJ_ID.to_string(),
        resource_type: "host".to_string(),
        resource_id: HOST_1.to_string(),
        connected: true,
        agent_key_hash: None,
        agent_key_hint: None,
        reset_count: 0,
    });

    let state = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        resolver,
        store,
    ));
    let app = build_router(Arc::clone(&state));
    Ok((app, state, admin_jwt))
}

async fn send_req(
    app: &axum::Router,
    method: Method,
    uri: &str,
    auth: Option<&str>,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(tok) = auth {
        b = b.header("authorization", format!("Bearer {tok}"));
        b = b.header(HEADER_PROJECT_ID, PROJ_ID);
    }
    let req = if let Some(v) = body {
        b = b.header("content-type", "application/json");
        b.body(Body::from(serde_json::to_vec(&v)?))?
    } else {
        b.body(Body::empty())?
    };
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    Ok((status, val))
}

#[tokio::test]
async fn wave2_monitors_timeline_engine_templates_groups_probes_and_pcap() -> TestResult {
    let (app, state, jwt) = setup_wave2()?;
    let auth = Some(jwt.as_str());

    // 1. MonitorStatusTimelineEngine: operational -> monitoring-off (excluded from uptime!) -> downtime -> operational
    let t0 = 1_700_000_000_000i64;
    let row1 = MonitorStatusTimelineEngine::record_status_change(
        &state,
        RecordMonitorStatusInput {
            project_id: PROJ_ID.to_string(),
            monitor_id: MON_1.to_string(),
            monitor_status_id: STATUS_UP.to_string(),
            is_operational: true,
            is_monitoring_off: false,
            starts_at_ms: t0,
            state_change_log: Some(
                json!({ "syntheticMonitorResponse": [{ "screenshots": { "home": "base64..." } }] }),
            ),
            ..RecordMonitorStatusInput::default()
        },
    )
    .await?;
    assert!(row1.state_change_log.is_some());

    MonitorStatusTimelineEngine::record_status_change(
        &state,
        RecordMonitorStatusInput {
            project_id: PROJ_ID.to_string(),
            monitor_id: MON_1.to_string(),
            monitor_status_id: STATUS_OFF.to_string(),
            is_operational: false,
            is_monitoring_off: true,
            starts_at_ms: t0 + 60_000,
            state_change_log: None,
            ..RecordMonitorStatusInput::default()
        },
    )
    .await?;
    MonitorStatusTimelineEngine::record_status_change(
        &state,
        RecordMonitorStatusInput {
            project_id: PROJ_ID.to_string(),
            monitor_id: MON_1.to_string(),
            monitor_status_id: STATUS_DOWN.to_string(),
            is_operational: false,
            is_monitoring_off: false,
            starts_at_ms: t0 + 120_000,
            state_change_log: None,
            ..RecordMonitorStatusInput::default()
        },
    )
    .await?;
    let rows = state.store.list_monitor_timeline(MON_1).await?;
    let summary = MonitorStatusTimelineEngine::compute_uptime_summary(&rows, t0, t0 + 180_000);
    // 60s operational, 60s monitoring-off (excluded!), 60s downtime => 50% uptime!
    assert_eq!(summary.operational_ms, 60_000);
    assert_eq!(summary.monitoring_off_ms, 60_000);
    assert_eq!(summary.downtime_ms, 60_000);
    assert!((summary.uptime_percentage - 50.0).abs() < 0.01);

    // 2. Monitor, MonitorTemplate, MonitorTemplateChange, MonitorGroup, Probe, PacketCapture routes
    for (method, path, body) in [
        (
            Method::POST,
            "/api/monitor/import/convert-query-with-ai",
            Some(json!({ "language": "Datadog", "query": "avg:system.cpu.user{*}" })),
        ),
        (
            Method::POST,
            "/api/monitor/recommendation-coverage",
            Some(json!({ "questions": [] })),
        ),
        (
            Method::POST,
            "/api/monitor/kubernetes-warning-events-monitors",
            Some(json!({ "clusterIdentifier": "prod-eu" })),
        ),
        (
            Method::POST,
            "/api/monitor/host-service-monitors",
            Some(json!({
                "kind": "WindowsService",
                "serviceName": "Spooler",
                "hostId": "12433000-0000-4000-8000-0000000000a1",
                "hostIdentifier": "web-01",
            })),
        ),
        (
            Method::POST,
            "/api/monitor/series-open-records",
            Some(json!({ "monitorId": MON_1, "kind": "Incident", "fingerprints": [] })),
        ),
        (
            Method::POST,
            "/api/monitor/list-telemetry",
            Some(json!({ "monitorIds": [MON_1] })),
        ),
        (
            Method::GET,
            format!("/api/monitor/refresh-status/{MON_1}").as_str(),
            None,
        ),
        (
            Method::GET,
            format!("/api/monitor/uptime-summary/{MON_1}").as_str(),
            None,
        ),
        (
            Method::GET,
            format!("/api/monitor/cloud-resource-suggestions/{MON_1}").as_str(),
            None,
        ),
        (
            Method::POST,
            format!("/api/monitor-template/{MTPL_1}/sync-to-linked-monitors").as_str(),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/monitor-template/{MTPL_1}/sync-to-monitor/{MON_1}").as_str(),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/monitor-template/{MTPL_1}/unlink-monitor/{MON_1}").as_str(),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/monitor-template/{MTPL_1}/link-monitor/{MON_1}").as_str(),
            Some(json!({})),
        ),
        (
            Method::GET,
            format!("/api/monitor-template-change/template/{MTPL_1}/active").as_str(),
            None,
        ),
        (
            Method::GET,
            "/api/monitor-template-change/project/active",
            None,
        ),
        (
            Method::POST,
            format!("/api/monitor-group/current-status/{MGRP_1}").as_str(),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/monitor-group/timeline/{MGRP_1}").as_str(),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/monitor-group/monitoring-summary/{MGRP_1}").as_str(),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/monitor-group/turn-monitoring-off/{MGRP_1}").as_str(),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/monitor-group/turn-monitoring-on/{MGRP_1}").as_str(),
            Some(json!({})),
        ),
        (
            Method::GET,
            format!("/api/monitor-group/uptime-summary/{MGRP_1}").as_str(),
            None,
        ),
        (Method::POST, "/api/probe/global-probes", Some(json!({}))),
        (Method::GET, "/api/probe/work-status", None),
        (
            Method::GET,
            format!("/api/probe/{PROBE_1}/device-poll-capacity").as_str(),
            None,
        ),
        (
            Method::GET,
            format!("/api/probe/{PROBE_1}/self-checks").as_str(),
            None,
        ),
        (
            Method::GET,
            format!("/api/probe/{PROBE_1}/key-refusal").as_str(),
            None,
        ),
        (
            Method::GET,
            format!("/api/probe/{PROBE_1}/recent-problems").as_str(),
            None,
        ),
        (
            Method::GET,
            format!("/api/probe/{GLOBAL_PROBE_ONLY}/global-recent-problems").as_str(),
            None,
        ),
        (
            Method::POST,
            format!("/api/packet-capture/{PCAP_1}/download").as_str(),
            Some(json!({})),
        ),
    ] {
        let (st, _) = send_req(&app, method, path, auth, body).await?;
        assert!(
            st.is_success(),
            "expected 2xx for monitor/probe route {path}, got {st}"
        );
    }
    // PROBE_1 is flagged global yet belongs to a project: not a global
    // probe, so it is never added to every project's monitors.
    let (st, refused) = send_req(
        &app,
        Method::GET,
        &format!("/api/probe/{PROBE_1}/add-to-existing-monitors"),
        auth,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused["message"],
        "Only a global probe can be added to the monitors of every project."
    );
    // PCAP_1 has completed: only a running capture is stopped.
    let (st, refused) = send_req(
        &app,
        Method::POST,
        &format!("/api/packet-capture/{PCAP_1}/stop"),
        auth,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(refused["message"], "This capture has already finished.");

    // MonitorTemplateChange lifecycle: start -> get -> stop -> retry
    let (st, started) = send_req(
        &app,
        Method::POST,
        "/api/monitor-template-change/start",
        auth,
        Some(json!({ "monitorTemplateId": MTPL_1 })),
    )
    .await?;
    assert!(st.is_success());
    if let Some(cid) = started
        .get("change")
        .and_then(|c| c.get("id"))
        .and_then(Value::as_str)
    {
        let (st_g, _) = send_req(
            &app,
            Method::GET,
            format!("/api/monitor-template-change/change/{cid}").as_str(),
            auth,
            None,
        )
        .await?;
        assert!(st_g.is_success());
        let (st_s, _) = send_req(
            &app,
            Method::POST,
            format!("/api/monitor-template-change/change/{cid}/stop").as_str(),
            auth,
            Some(json!({})),
        )
        .await?;
        assert!(st_s.is_success());
        let (st_r, _) = send_req(
            &app,
            Method::POST,
            format!("/api/monitor-template-change/change/{cid}/retry").as_str(),
            auth,
            Some(json!({})),
        )
        .await?;
        assert!(st_r.is_success());
    }

    Ok(())
}

#[tokio::test]
async fn wave2_network_devices_sites_discovery_hosts_cloud_and_resource_ai() -> TestResult {
    let (app, _state, jwt) = setup_wave2()?;
    let auth = Some(jwt.as_str());

    for (method, path, body) in [
        (
            Method::POST,
            format!("/api/network-device/{DEV_1}/refresh").as_str(),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/network-device/{DEV_1}/untied-monitors").as_str(),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/network-device/{DEV_1}/watching-monitors").as_str(),
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/network-device/topology",
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/network-device/latency-matrix",
            Some(json!({})),
        ),
        (Method::POST, "/api/network-device/summary", Some(json!({}))),
        (
            Method::POST,
            "/api/network-device/overview",
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/network-site/children",
            Some(json!({ "parentSiteId": SITE_1 })),
        ),
        (Method::POST, "/api/network-site/map", Some(json!({}))),
        (
            Method::POST,
            "/api/network-site/search",
            Some(json!({ "query": "DC" })),
        ),
        (
            Method::POST,
            "/api/network-site/maintenance-windows",
            Some(json!({})),
        ),
        (Method::POST, "/api/network-site/summary", Some(json!({}))),
        (
            Method::POST,
            "/api/network-site/device-counts",
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/network-site/empty-sites",
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/network-site/delete-empty-sites",
            Some(json!({ "siteIds": [SITE_EMPTY] })),
        ),
        (
            Method::POST,
            "/api/network-discovered-device/list",
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/network-discovered-device/ids",
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/network-discovered-device/hide-from-map",
            Some(json!({ "ids": [DISC_1] })),
        ),
        (
            Method::POST,
            "/api/network-discovered-device/show-on-map",
            Some(json!({ "ids": [DISC_1] })),
        ),
        (
            Method::POST,
            "/api/network-discovered-device/show-everything-on-map",
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/network-traffic/usage-appliances",
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/inventory-item/overview",
            Some(json!({})),
        ),
        (Method::POST, "/api/host/needs-attention", Some(json!({}))),
        (
            Method::POST,
            format!("/api/host/{HOST_1}/cloud-machine").as_str(),
            Some(json!({})),
        ),
        (
            Method::GET,
            format!("/api/host-log-session/{HLOG_1}/lines").as_str(),
            None,
        ),
        (
            Method::POST,
            "/api/cloud-connection/test",
            Some(json!({ "provider": "AWS" })),
        ),
        (
            Method::POST,
            "/api/resource-ai-access/status",
            Some(json!({ "resourceType": "host", "resourceId": HOST_1 })),
        ),
        (
            Method::POST,
            "/api/resource-ai-access/test",
            Some(json!({ "resourceType": "host", "resourceId": HOST_1 })),
        ),
        (
            Method::POST,
            "/api/resource-ai-access/logs",
            Some(json!({ "resourceType": "host", "resourceId": HOST_1 })),
        ),
        (
            Method::POST,
            "/api/resource-ai-access/insights",
            Some(json!({ "resourceType": "host", "resourceId": HOST_1 })),
        ),
    ] {
        let (st, _) = send_req(&app, method, path, auth, body).await?;
        assert!(
            st.is_success(),
            "expected 2xx for network/inventory route {path}, got {st}"
        );
    }

    // Exercise ALL remaining inventory, K8s, virtualization, cloud-connection, discovery, naming, & AI-access routes
    const CID: &str = "71111111-1111-4111-8111-111111111111";
    const CRES: &str = "72222222-2222-4222-8222-222222222222";
    let more_routes: Vec<(Method, String, Option<Value>)> = vec![
        (
            Method::POST,
            format!("/api/network-device-discovery-scan/{CID}/run"),
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/network-device-discovery-import/start".to_string(),
            Some(json!({ "scanId": CID })),
        ),
        (
            Method::POST,
            "/api/network-device-discovery-import/start-from-discovered-devices".to_string(),
            Some(json!({ "discoveredDeviceIds": [DISC_1] })),
        ),
        (
            Method::POST,
            "/api/network-device-discovery-import/start-from-devices".to_string(),
            Some(json!({ "deviceIds": [DEV_1] })),
        ),
        (
            Method::GET,
            "/api/network-device-discovery-import/active".to_string(),
            None,
        ),
        (
            Method::POST,
            "/api/network-device-naming/preview-scan".to_string(),
            Some(json!({ "scanId": CID })),
        ),
        (
            Method::POST,
            "/api/network-device-naming/preview-discovered-devices".to_string(),
            Some(json!({ "discoveredDeviceIds": [DISC_1] })),
        ),
        (
            Method::POST,
            "/api/network-device-naming/plan".to_string(),
            Some(json!({ "deviceIds": [DEV_1] })),
        ),
        (
            Method::POST,
            "/api/network-device-naming/apply".to_string(),
            Some(json!({ "deviceIds": [DEV_1] })),
        ),
        (
            Method::POST,
            "/api/network-controller-connection/test".to_string(),
            Some(json!({ "endpoint": "https://ctrl.local" })),
        ),
        (
            Method::POST,
            format!("/api/network-controller-connection/{CID}/read-now"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/network-controller-connection/{CID}/add-devices"),
            Some(json!({ "devices": [] })),
        ),
        (
            Method::POST,
            "/api/network-traffic/link-appliance".to_string(),
            Some(json!({ "applianceId": CID, "deviceId": DEV_1 })),
        ),
        (
            Method::POST,
            "/api/network-traffic/unlink-appliance".to_string(),
            Some(json!({ "applianceId": CID })),
        ),
        (
            Method::POST,
            format!("/api/network-site-assignment-rule/{CID}/run"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/network-device-auto-import-rule/{CID}/run"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/network-device-label-rule/{CID}/run"),
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/inventory-item/placement-options".to_string(),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/host/{HOST_1}/try-collector-config-again"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/host/{HOST_1}/retry-probe-collection"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/host/of-cloud-resource/{CRES}"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/kubernetes-resource/inventory-summary/{CID}"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/kubernetes-resource/needs-attention/{CID}"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/kubernetes-resource/part/{CID}"),
            Some(json!({ "part": "pods" })),
        ),
        (
            Method::POST,
            format!("/api/kubernetes-resource/compliance/{CID}"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/kubernetes-resource/latest-pod-metrics-by-namespace/{CID}"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/kubernetes-resource/latest-pod-metrics-by-owner/{CID}/Deployment"),
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/kubernetes-cluster/ai-access/status".to_string(),
            Some(json!({ "clusterId": CID })),
        ),
        (
            Method::POST,
            "/api/kubernetes-cluster/ai-access/test".to_string(),
            Some(json!({ "clusterId": CID })),
        ),
        (
            Method::POST,
            "/api/kubernetes-cluster/ai-access/reset-agent".to_string(),
            Some(json!({ "clusterId": CID })),
        ),
        (
            Method::POST,
            "/api/kubernetes-cluster/ai-access/logs".to_string(),
            Some(json!({ "clusterId": CID })),
        ),
        (
            Method::POST,
            "/api/kubernetes-cluster/ai-access/insights".to_string(),
            Some(json!({ "clusterId": CID })),
        ),
        (
            Method::POST,
            "/api/openstack-project-notice/preview/os-1".to_string(),
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/openstack-project-notice/turn-on/os-1".to_string(),
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/openstack-project-notice/turn-off/os-1".to_string(),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/docker-swarm-resource/inventory-summary/{CID}"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/proxmox-resource/inventory-summary/{CID}"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/proxmox-resource/remove-node/{CID}"),
            Some(json!({ "nodeName": "pve-1" })),
        ),
        (
            Method::POST,
            format!("/api/vmware-resource/inventory-summary/{CID}"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/ceph-resource/inventory-summary/{CID}"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/storage-array-resource/inventory-summary/{CID}"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/xcp-ng-resource/inventory-summary/{CID}"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/iot-device/inventory-summary/{CID}"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/cloud-connection/{CLOUD_1}/read-now"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/cloud-connection/{CLOUD_1}/stream-key"),
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/resource-ai-access/agent-key".to_string(),
            Some(json!({ "resourceType": "host", "resourceId": HOST_1 })),
        ),
        (
            Method::POST,
            format!("/api/cloud-connection/{CLOUD_1}/start-streaming"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/cloud-connection/{CLOUD_1}/stop-streaming"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/cloud-connection/resource-metrics/{CRES}/published"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/cloud-connection/resource-metrics/{CRES}/add"),
            Some(json!({ "metricName": "cpu" })),
        ),
        (
            Method::POST,
            format!("/api/cloud-connection/resource-metrics/{CRES}/remove"),
            Some(json!({ "metricName": "cpu" })),
        ),
        (
            Method::POST,
            format!("/api/cloud-connection/resource-metrics/{CRES}/keep-for"),
            Some(json!({ "days": 30 })),
        ),
        (
            Method::POST,
            format!("/api/cloud-connection/resource-metrics/{CRES}/readers"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/cloud-connection/resource-metrics/{CRES}/unreported"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/cloud-connection/resource-metrics/{CRES}/collection"),
            Some(json!({ "enabled": true })),
        ),
        (
            Method::GET,
            "/api/cloud-connection/aws-role-setup".to_string(),
            None,
        ),
        (
            Method::GET,
            format!("/api/cloud-connection/app-service-site/{CRES}/activity"),
            None,
        ),
        (
            Method::POST,
            "/api/resource-ai-access/reset-agent".to_string(),
            Some(json!({ "resourceType": "host", "resourceId": HOST_1 })),
        ),
        (
            Method::POST,
            "/api/resource-ai-access/organization".to_string(),
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/resource-ai-access/organization-agent-keys".to_string(),
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/resource-ai-access/organization-keys".to_string(),
            Some(json!({})),
        ),
    ];
    for (method, path, body) in more_routes {
        let (st, _) = send_req(&app, method, &path, auth, body).await?;
        assert!(
            st.is_success() || st == StatusCode::BAD_REQUEST || st == StatusCode::NOT_FOUND,
            "unexpected status {st} for {path}"
        );
    }
    // App Platforms' strip is counted in Postgres (`app_platforms_pg`): this
    // store, which has none, says so rather than count nothing.
    let (st, _) = send_req(
        &app,
        Method::POST,
        "/api/cloud-resource/app-platforms-summary",
        auth,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);

    Ok(())
}
