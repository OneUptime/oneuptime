//! Network devices, sites, discovery, naming, controllers, traffic and rules;
//! the inventory overview; hosts, Kubernetes, OpenStack and the other
//! inventory summaries; cloud resources and connections; and AI access.

use crate::support::*;
use axum::http::StatusCode;
use ou_db_pg::UserPermission;
use ou_domain_core::network_inventory::{
    OPENSTACK_CLOUD_ACTIONS, OPENSTACK_NOTICE_CLOUD_ACTIONS, OPENSTACK_RESOURCE_ACTIONS,
};
use ou_domain_core::not_served::{
    AI_ACCESS_TEST_NOT_SERVED_MESSAGE, CLOUD_READ_NOT_SERVED_MESSAGE,
    CLOUD_TEST_NOT_SERVED_MESSAGE, CONTROLLER_READ_NOT_SERVED_MESSAGE,
    CONTROLLER_TEST_NOT_SERVED_MESSAGE,
};
use ou_domain_core::{
    CloudConnectionRecord, HostLogSessionRecord, HostRecord, MonitorRecord, NetworkDeviceRecord,
    NetworkDiscoveredDeviceRecord, NetworkDiscoveryImportRecord, NetworkSiteRecord,
    OpenStackNoticeRecord, ResourceAiAgentRecord,
};
use serde_json::{json, Value};
use uuid::Uuid;

const READ_ONLY: &str = "This credential is read-only and cannot perform write operations.";
/// Node's refusal of a write through a read-only MCP grant.
const READ_ONLY_MCP: &str = "This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access.";
const NO_ACCESS: &str = "You are not authorized to access this project's data.";
const AGENT_KEY_NOT_SERVED: &str =
    "Issuing an AI agent key is not served by this OneUptime server yet.";

const DEVICE_CORE: &str = "0d000000-0000-4000-8000-000000000001";
const DEVICE_EDGE: &str = "0d000000-0000-4000-8000-000000000002";
const DEVICE_LOBBY: &str = "0d000000-0000-4000-8000-000000000003";
const DEVICE_ELSEWHERE: &str = "0d000000-0000-4000-8000-000000000009";
const SITE_HQ: &str = "0c000000-0000-4000-8000-000000000001";
const SITE_BRANCH: &str = "0c000000-0000-4000-8000-000000000002";
const SITE_CLOSET: &str = "0c000000-0000-4000-8000-000000000003";
const SITE_ELSEWHERE: &str = "0c000000-0000-4000-8000-000000000009";
const OTHER_CLOSET: &str = "0c000000-0000-4000-8000-00000000000a";
const MONITOR_CORE: &str = "0f000000-0000-4000-8000-000000000001";
const MONITOR_UNTIED: &str = "0f000000-0000-4000-8000-000000000002";
const MONITOR_EDGE: &str = "0f000000-0000-4000-8000-000000000003";
const MONITOR_ELSEWHERE: &str = "0f000000-0000-4000-8000-000000000009";
const SPOTTED_PRINTER: &str = "5d000000-0000-4000-8000-000000000001";
const SPOTTED_CAMERA: &str = "5d000000-0000-4000-8000-000000000002";
const SPOTTED_ELSEWHERE: &str = "5d000000-0000-4000-8000-000000000009";
const SCAN: &str = "5c000000-0000-4000-8000-000000000001";
const IMPORT_DONE: &str = "5e000000-0000-4000-8000-000000000001";
const IMPORT_RUNNING: &str = "5e000000-0000-4000-8000-000000000002";
const IMPORT_QUEUED: &str = "5e000000-0000-4000-8000-000000000003";
const IMPORT_ELSEWHERE: &str = "5e000000-0000-4000-8000-000000000009";
const CONNECTION: &str = "47000000-0000-4000-8000-000000000001";
const RULE: &str = "46000000-0000-4000-8000-000000000001";
const HOST_WEB: &str = "40000000-0000-4000-8000-000000000001";
const HOST_DB: &str = "40000000-0000-4000-8000-000000000002";
const HOST_ELSEWHERE: &str = "40000000-0000-4000-8000-000000000009";
const HOST_LOG: &str = "41000000-0000-4000-8000-000000000001";
const HOST_LOG_ELSEWHERE: &str = "41000000-0000-4000-8000-000000000009";
const VM: &str = "42000000-0000-4000-8000-000000000001";
const VM_ELSEWHERE: &str = "42000000-0000-4000-8000-000000000009";
const NOTICE: &str = "43000000-0000-4000-8000-000000000001";
const NOTICE_ELSEWHERE: &str = "43000000-0000-4000-8000-000000000009";
const CLOUD: &str = "44000000-0000-4000-8000-000000000001";
const CLOUD_ELSEWHERE: &str = "44000000-0000-4000-8000-000000000009";
const CLUSTER: &str = "45000000-0000-4000-8000-000000000001";
const OPENSTACK: &str = "48000000-0000-4000-8000-000000000001";
const PLACED: &str = "49000000-0000-4000-8000-000000000001";
const SCOPE: &str = "4a000000-0000-4000-8000-000000000001";
const AWS_ACCOUNT: &str = "4b000000-0000-4000-8000-000000000001";
const AWS_ACCOUNT_WITH_AGENT: &str = "4b000000-0000-4000-8000-000000000002";

fn device(id: &str, project: &str, name: &str, ip: &str) -> NetworkDeviceRecord {
    NetworkDeviceRecord {
        id: id.to_string(),
        project_id: project.to_string(),
        name: name.to_string(),
        ip_address: ip.to_string(),
        site_id: None,
        status: "Up".to_string(),
        latency_ms: 0.5,
        neighbor_device_ids: Vec::new(),
        ..Default::default()
    }
}

fn site(id: &str, project: &str, name: &str) -> NetworkSiteRecord {
    NetworkSiteRecord {
        id: id.to_string(),
        project_id: project.to_string(),
        name: name.to_string(),
        parent_site_id: None,
        latitude: None,
        longitude: None,
        active_maintenance_windows: 0,
    }
}

/// `PROJECT`'s network: a core switch at headquarters wired to an edge
/// router at the branch office, an access point in no site, and a closet
/// with nothing in it; and a switch at a site of `OTHER_PROJECT`.
fn seed_network(fx: &Fixture) {
    let mut core = device(DEVICE_CORE, PROJECT, "core-sw-1", "10.0.0.1");
    core.site_id = Some(SITE_HQ.to_string());
    core.latency_ms = 1.5;
    core.neighbor_device_ids = vec![DEVICE_EDGE.to_string()];
    let mut edge = device(DEVICE_EDGE, PROJECT, "edge-rtr-1", "10.0.1.1");
    edge.site_id = Some(SITE_BRANCH.to_string());
    edge.status = "Down".to_string();
    edge.latency_ms = 12.25;
    let mut lobby = device(DEVICE_LOBBY, PROJECT, "ap-lobby", "192.168.5.20");
    lobby.status = "Degraded".to_string();
    lobby.latency_ms = 3.75;
    let mut other = device(DEVICE_ELSEWHERE, OTHER_PROJECT, "other-sw", "10.0.0.9");
    other.site_id = Some(SITE_ELSEWHERE.to_string());
    for record in [core, edge, lobby, other] {
        fx.store.insert_network_device(record);
    }

    let mut hq = site(SITE_HQ, PROJECT, "Headquarters");
    hq.latitude = Some(52.52);
    hq.longitude = Some(13.405);
    // Half a position is no pin on the map.
    let mut branch = site(SITE_BRANCH, PROJECT, "Branch Office");
    branch.parent_site_id = Some(SITE_HQ.to_string());
    branch.latitude = Some(48.1374);
    branch.active_maintenance_windows = 2;
    let mut closet = site(SITE_CLOSET, PROJECT, "Empty Closet");
    closet.parent_site_id = Some(SITE_HQ.to_string());
    closet.longitude = Some(2.35);
    let mut elsewhere = site(SITE_ELSEWHERE, OTHER_PROJECT, "Other HQ");
    elsewhere.latitude = Some(1.5);
    elsewhere.longitude = Some(2.5);
    elsewhere.active_maintenance_windows = 1;
    for record in [hq, branch, closet, elsewhere] {
        fx.store.insert_network_site(record);
    }
}

/// The status every monitor here is in.
const OPERATIONAL: &str = "5a000000-0000-4000-8000-000000000001";

fn monitor(id: &str, project: &str, name: &str, device: Option<&str>) -> MonitorRecord {
    MonitorRecord {
        id: id.to_string(),
        project_id: project.to_string(),
        name: name.to_string(),
        monitor_type: "Ping".to_string(),
        current_monitor_status_id: OPERATIONAL.to_string(),
        is_active: true,
        network_device_id: device.map(ToString::to_string),
        ..MonitorRecord::default()
    }
}

/// A monitor watching the core switch (its id written in capitals), one
/// watching the edge router, one tied to no device, and one of
/// `OTHER_PROJECT` tied to none.
fn seed_monitors(fx: &Fixture) {
    let core = DEVICE_CORE.to_uppercase();
    for record in [
        monitor(MONITOR_CORE, PROJECT, "Core switch ping", Some(&core)),
        monitor(MONITOR_EDGE, PROJECT, "Edge router ping", Some(DEVICE_EDGE)),
        monitor(MONITOR_UNTIED, PROJECT, "Website", None),
        monitor(MONITOR_ELSEWHERE, OTHER_PROJECT, "Other website", None),
    ] {
        fx.store.insert_monitor(record);
    }
}

fn spotted(id: &str, project: &str, hostname: &str, ip: &str) -> NetworkDiscoveredDeviceRecord {
    NetworkDiscoveredDeviceRecord {
        id: id.to_string(),
        project_id: project.to_string(),
        scan_id: SCAN.to_string(),
        hostname: hostname.to_string(),
        ip_address: ip.to_string(),
        hidden_from_map: false,
    }
}

fn seed_discovered(fx: &Fixture) {
    for record in [
        spotted(SPOTTED_PRINTER, PROJECT, "printer-2f", "10.0.2.15"),
        spotted(SPOTTED_CAMERA, PROJECT, "camera-gate", "10.0.2.16"),
        spotted(
            SPOTTED_ELSEWHERE,
            OTHER_PROJECT,
            "other-printer",
            "10.9.2.15",
        ),
    ] {
        fx.store.insert_discovered_device(record);
    }
}

/// When the seeded imports were started: an hour before the fixture's now.
const SEEDED_AT: i64 = 1_767_222_000_000;

fn import(id: &str, project: &str, status: &str) -> NetworkDiscoveryImportRecord {
    NetworkDiscoveryImportRecord {
        id: id.to_string(),
        project_id: project.to_string(),
        scan_id: Some(SCAN.to_string()),
        is_of_devices: false,
        status: status.to_string(),
        imported_count: 3,
        retry_count: 0,
        created_at_ms: SEEDED_AT,
        ..Default::default()
    }
}

/// A finished and a running import of `SCAN`, and a running one of
/// `OTHER_PROJECT`.
async fn seed_imports(fx: &Fixture) -> TestResult {
    for record in [
        import(IMPORT_DONE, PROJECT, "Completed"),
        import(IMPORT_RUNNING, PROJECT, "Running"),
        import(IMPORT_ELSEWHERE, OTHER_PROJECT, "Running"),
    ] {
        fx.store.upsert_discovery_import(record).await?;
    }
    Ok(())
}

fn host(id: &str, project: &str, hostname: &str) -> HostRecord {
    HostRecord {
        id: id.to_string(),
        project_id: project.to_string(),
        hostname: hostname.to_string(),
        cloud_resource_id: None,
        needs_attention: false,
        attention_reason: None,
    }
}

/// A web host that is a cloud VM and needs attention, a database host that
/// is fine, a host of `OTHER_PROJECT` that is a VM of its own, and a log
/// session of each project.
fn seed_hosts(fx: &Fixture) {
    let mut web = host(HOST_WEB, PROJECT, "web-1");
    web.cloud_resource_id = Some(VM.to_string());
    web.needs_attention = true;
    web.attention_reason = Some("Disk 95% full".to_string());
    let mut other = host(HOST_ELSEWHERE, OTHER_PROJECT, "other-1");
    other.cloud_resource_id = Some(VM_ELSEWHERE.to_string());
    other.needs_attention = true;
    for record in [web, host(HOST_DB, PROJECT, "db-1"), other] {
        fx.store.insert_host(record);
    }
    for (id, project, host_id, host_name) in [
        (HOST_LOG, PROJECT, HOST_WEB, "web-1"),
        (HOST_LOG_ELSEWHERE, OTHER_PROJECT, HOST_ELSEWHERE, "other-1"),
    ] {
        fx.store.insert_host_log_session(HostLogSessionRecord {
            id: id.to_string(),
            project_id: project.to_string(),
            host_id: host_id.to_string(),
            host_identifier: Some(host_name.to_string()),
            lines: vec!["collector started".to_string(), "disk at 95%".to_string()],
            ..Default::default()
        });
    }
}

fn seed_notices(fx: &Fixture) {
    for (id, project) in [(NOTICE, PROJECT), (NOTICE_ELSEWHERE, OTHER_PROJECT)] {
        fx.store.insert_openstack_notice(OpenStackNoticeRecord {
            id: id.to_string(),
            project_id: project.to_string(),
            cloud_id: OPENSTACK.to_string(),
            title: "Nova maintenance".to_string(),
            enabled: false,
        });
    }
}

fn seed_clouds(fx: &Fixture) {
    for (id, project) in [(CLOUD, PROJECT), (CLOUD_ELSEWHERE, OTHER_PROJECT)] {
        fx.store.insert_cloud_connection(CloudConnectionRecord {
            id: id.to_string(),
            project_id: project.to_string(),
            provider: "aws".to_string(),
            is_streaming: false,
            stream_key_hash: None,
            stream_key_hint: None,
            ..Default::default()
        });
    }
}

fn agent(resource_type: &str, resource_id: &str) -> ResourceAiAgentRecord {
    ResourceAiAgentRecord {
        project_id: PROJECT.to_string(),
        resource_type: resource_type.to_string(),
        resource_id: resource_id.to_string(),
        connected: true,
        agent_key_hash: Some("stored-hash".to_string()),
        agent_key_hint: Some("9f3c".to_string()),
        reset_count: 2,
    }
}

async fn seed_everything(fx: &Fixture) -> TestResult {
    seed_network(fx);
    seed_monitors(fx);
    seed_discovered(fx);
    seed_imports(fx).await?;
    seed_hosts(fx);
    seed_notices(fx);
    seed_clouds(fx);
    fx.store
        .set_cloud_resource_metrics(PROJECT, VM, Vec::new())
        .await?;
    Ok(())
}

/// `items` sorted by their `key` field: a list read out of a map comes in
/// whatever order the map gives.
fn by(key: &str, items: &Value) -> Vec<Value> {
    let mut list = items.as_array().cloned().unwrap_or_default();
    list.sort_by(|a, b| a[key].as_str().cmp(&b[key].as_str()));
    list
}

#[track_caller]
fn assert_refused(reply: &Reply, uri: &str, status: StatusCode, message: &str) {
    assert_eq!(
        (reply.status, reply.message()),
        (status, message),
        "{uri}: {}",
        reply.json
    );
}

/// One route of the module: how it is called, a body it takes, and whether
/// it changes anything.
struct Route {
    get: bool,
    uri: String,
    body: Value,
    writes: bool,
}

fn post_route(uri: impl Into<String>, body: Value, writes: bool) -> Route {
    Route {
        get: false,
        uri: uri.into(),
        body,
        writes,
    }
}

fn get_route(uri: impl Into<String>) -> Route {
    Route {
        get: true,
        uri: uri.into(),
        body: Value::Null,
        writes: false,
    }
}

impl Route {
    fn call<'a>(&self, fx: &'a Fixture) -> Call<'a> {
        if self.get {
            fx.get(&self.uri)
        } else {
            fx.post(&self.uri).json(self.body.clone())
        }
    }
}

/// Whether a route acts as the person who asks, as Node's discovery
/// imports, naming and cloud connection routes and its request for a
/// Meraki organization's devices do: a project API key is refused like
/// somebody outside the project.
fn is_for_persons(uri: &str) -> bool {
    [
        "/api/network-device-discovery-import/",
        "/api/network-device-naming/",
        "/api/cloud-connection/",
        "/api/network-controller-connection/",
        "/api/kubernetes-cluster/ai-access/",
        "/api/resource-ai-access/",
    ]
    .iter()
    .any(|prefix| uri.starts_with(prefix))
}

/// Whether a route takes a Project Owner or Admin (the connection's edit
/// permissions), which a plain member is not: every cloud connection route
/// but those that read a cloud resource, and every controller connection
/// route.
fn is_for_admins(uri: &str) -> bool {
    uri.starts_with("/api/network-controller-connection/")
        || uri.starts_with("/api/cloud-connection/")
            && !uri.ends_with("/activity")
            && !uri.ends_with("/published")
            && !uri.ends_with("/unreported")
            && !uri.ends_with("/collection")
}

/// Every route of the module, each with a body that it answers for
/// `seed_everything`'s records.
fn every_route() -> Vec<Route> {
    let cluster = json!({ "clusterId": CLUSTER });
    let resource = json!({ "resourceType": "Host", "resourceId": HOST_WEB });
    let mut routes = vec![
        post_route(
            format!("/api/network-device/{DEVICE_CORE}/refresh"),
            json!({}),
            true,
        ),
        post_route(
            format!("/api/network-device/{DEVICE_CORE}/untied-monitors"),
            json!({}),
            false,
        ),
        post_route(
            format!("/api/network-device/{DEVICE_CORE}/watching-monitors"),
            json!({}),
            false,
        ),
        post_route("/api/network-device/topology", json!({}), false),
        post_route("/api/network-device/latency-matrix", json!({}), false),
        post_route("/api/network-device/summary", json!({}), false),
        post_route("/api/network-device/overview", json!({}), false),
        post_route(
            "/api/network-site/children",
            json!({ "parentSiteId": SITE_HQ }),
            false,
        ),
        post_route("/api/network-site/map", json!({}), false),
        post_route(
            "/api/network-site/search",
            json!({ "query": "office" }),
            false,
        ),
        post_route("/api/network-site/maintenance-windows", json!({}), false),
        post_route("/api/network-site/summary", json!({}), false),
        post_route("/api/network-site/device-counts", json!({}), false),
        post_route("/api/network-site/empty-sites", json!({}), false),
        post_route(
            "/api/network-site/delete-empty-sites",
            json!({ "siteIds": [SITE_CLOSET] }),
            true,
        ),
        post_route(
            format!("/api/network-device-discovery-scan/{SCAN}/run"),
            json!({}),
            true,
        ),
        post_route(
            "/api/network-device-discovery-import/start",
            json!({ "scanId": SCAN }),
            true,
        ),
        post_route(
            "/api/network-device-discovery-import/start-from-discovered-devices",
            json!({}),
            true,
        ),
        post_route(
            "/api/network-device-discovery-import/start-from-devices",
            json!({}),
            true,
        ),
        get_route(format!(
            "/api/network-device-discovery-import/import/{IMPORT_DONE}"
        )),
        get_route(format!(
            "/api/network-device-discovery-import/scan/{SCAN}/latest"
        )),
        get_route("/api/network-device-discovery-import/active"),
        post_route(
            format!("/api/network-device-discovery-import/import/{IMPORT_DONE}/stop"),
            json!({}),
            true,
        ),
        post_route(
            format!("/api/network-device-discovery-import/import/{IMPORT_DONE}/retry"),
            json!({}),
            true,
        ),
        post_route("/api/network-device-naming/preview-scan", json!({}), false),
        post_route(
            "/api/network-device-naming/preview-discovered-devices",
            json!({}),
            false,
        ),
        post_route("/api/network-device-naming/plan", json!({}), false),
        post_route("/api/network-device-naming/apply", json!({}), true),
        post_route("/api/network-discovered-device/list", json!({}), false),
        post_route("/api/network-discovered-device/ids", json!({}), false),
        post_route(
            "/api/network-discovered-device/hide-from-map",
            json!({ "ids": [SPOTTED_PRINTER] }),
            true,
        ),
        post_route(
            "/api/network-discovered-device/show-on-map",
            json!({ "ids": [SPOTTED_PRINTER] }),
            true,
        ),
        post_route(
            "/api/network-discovered-device/show-everything-on-map",
            json!({}),
            true,
        ),
        post_route("/api/network-controller-connection/test", json!({}), false),
        post_route(
            format!("/api/network-controller-connection/{CONNECTION}/read-now"),
            json!({}),
            true,
        ),
        post_route(
            format!("/api/network-controller-connection/{CONNECTION}/add-devices"),
            json!({}),
            true,
        ),
        post_route("/api/network-traffic/usage-appliances", json!({}), false),
        post_route(
            "/api/network-traffic/link-appliance",
            json!({ "applianceId": "Q2XX-0001", "networkDeviceId": DEVICE_CORE }),
            true,
        ),
        post_route(
            "/api/network-traffic/unlink-appliance",
            json!({ "networkDeviceId": DEVICE_CORE }),
            true,
        ),
        post_route(
            format!("/api/network-site-assignment-rule/{RULE}/run"),
            json!({}),
            true,
        ),
        post_route(
            format!("/api/network-device-auto-import-rule/{RULE}/run"),
            json!({}),
            true,
        ),
        post_route(
            format!("/api/network-device-label-rule/{RULE}/run"),
            json!({}),
            true,
        ),
        post_route("/api/inventory-item/overview", json!({}), false),
        post_route("/api/inventory-item/placement-options", json!({}), false),
        post_route("/api/host/needs-attention", json!({}), false),
        post_route(
            format!("/api/host/{HOST_WEB}/cloud-machine"),
            json!({}),
            false,
        ),
        post_route(
            format!("/api/host/{HOST_WEB}/try-collector-config-again"),
            json!({}),
            true,
        ),
        post_route(
            format!("/api/host/{HOST_WEB}/retry-probe-collection"),
            json!({}),
            true,
        ),
        post_route(
            format!("/api/host/of-cloud-resource/{VM}"),
            json!({}),
            false,
        ),
        get_route(format!("/api/host-log-session/{HOST_LOG}/lines")),
        post_route(
            format!("/api/kubernetes-resource/latest-pod-metrics-by-owner/{CLUSTER}/Deployment"),
            json!({}),
            false,
        ),
        post_route(
            "/api/kubernetes-cluster/ai-access/status",
            cluster.clone(),
            false,
        ),
        post_route(
            "/api/kubernetes-cluster/ai-access/test",
            cluster.clone(),
            true,
        ),
        post_route(
            "/api/kubernetes-cluster/ai-access/reset-agent",
            cluster.clone(),
            true,
        ),
        post_route(
            "/api/kubernetes-cluster/ai-access/logs",
            cluster.clone(),
            false,
        ),
        post_route("/api/kubernetes-cluster/ai-access/insights", cluster, false),
        post_route(
            format!("/api/openstack-project-notice/preview/{NOTICE}"),
            json!({}),
            false,
        ),
        post_route(
            format!("/api/openstack-project-notice/turn-on/{NOTICE}"),
            json!({}),
            true,
        ),
        post_route(
            format!("/api/openstack-project-notice/turn-off/{NOTICE}"),
            json!({}),
            true,
        ),
        post_route(
            format!("/api/proxmox-resource/remove-node/{SCOPE}"),
            json!({ "nodeName": "pve-2" }),
            true,
        ),
        post_route(
            "/api/cloud-resource/app-platforms-summary",
            json!({}),
            false,
        ),
        post_route("/api/cloud-connection/test", json!({}), false),
        get_route("/api/cloud-connection/aws-role-setup"),
        get_route(format!(
            "/api/cloud-connection/app-service-site/{VM}/activity"
        )),
        post_route("/api/resource-ai-access/status", resource.clone(), false),
        post_route("/api/resource-ai-access/test", resource.clone(), true),
        post_route(
            "/api/resource-ai-access/reset-agent",
            resource.clone(),
            true,
        ),
        post_route("/api/resource-ai-access/agent-key", resource.clone(), true),
        post_route(
            "/api/resource-ai-access/organization",
            resource.clone(),
            false,
        ),
        post_route(
            "/api/resource-ai-access/organization-agent-keys",
            resource.clone(),
            true,
        ),
        post_route(
            "/api/resource-ai-access/organization-keys",
            resource.clone(),
            true,
        ),
        post_route("/api/resource-ai-access/logs", resource.clone(), false),
        post_route("/api/resource-ai-access/insights", resource, false),
    ];
    for part in K8S_CLUSTER_PARTS {
        let body = if part == "part" {
            json!({ "kind": "Pod", "name": "web-1", "namespace": "shop" })
        } else {
            json!({})
        };
        routes.push(post_route(
            format!("/api/kubernetes-resource/{part}/{CLUSTER}"),
            body,
            false,
        ));
    }
    for action in OPENSTACK_CLOUD_ACTIONS {
        routes.push(post_route(
            format!("/api/openstack-resource/{action}/{OPENSTACK}"),
            json!({}),
            *action == "storage-pool-ceph-confirm",
        ));
    }
    for action in OPENSTACK_RESOURCE_ACTIONS {
        routes.push(post_route(
            format!("/api/openstack-resource/{action}/{PLACED}"),
            json!({}),
            false,
        ));
    }
    for action in OPENSTACK_NOTICE_CLOUD_ACTIONS {
        routes.push(post_route(
            format!("/api/openstack-project-notice/{action}/{OPENSTACK}"),
            json!({}),
            action.starts_with("make-"),
        ));
    }
    for (prefix, _) in INVENTORY_SUMMARIES {
        routes.push(post_route(
            format!("/api/{prefix}/inventory-summary/{SCOPE}"),
            json!({}),
            false,
        ));
    }
    for (action, writes) in [("read-now", true), ("stream-key", true)]
        .into_iter()
        .chain(
            ["start-streaming", "stop-streaming"]
                .into_iter()
                .map(|action| (action, true)),
        )
    {
        routes.push(post_route(
            format!("/api/cloud-connection/{CLOUD}/{action}"),
            json!({}),
            writes,
        ));
    }
    for (action, body, writes) in [
        (
            "published",
            json!({ "metricName": "CPUUtilization" }),
            false,
        ),
        ("add", json!({ "metricName": "CPUUtilization" }), true),
        ("remove", json!({ "metricName": "CPUUtilization" }), true),
        ("keep-for", json!({ "metricName": "CPUUtilization" }), true),
        (
            "readers",
            json!({ "key": "resource|aws::ec2::instance|x|aws/ec2|cpuutilization" }),
            false,
        ),
        (
            "unreported",
            json!({ "keys": ["aws/ec2|cpuutilization"] }),
            false,
        ),
        ("collection", json!({}), false),
    ] {
        routes.push(post_route(
            format!("/api/cloud-connection/resource-metrics/{VM}/{action}"),
            body,
            writes,
        ));
    }
    routes
}

/// The parts of a Kubernetes cluster read by `/kubernetes-resource/<part>/{clusterId}`.
const K8S_CLUSTER_PARTS: [&str; 5] = [
    "inventory-summary",
    "needs-attention",
    "part",
    "compliance",
    "latest-pod-metrics-by-namespace",
];

/// The inventory summaries, by route prefix, with Node's refusal of an id
/// in the address that is not one.
const INVENTORY_SUMMARIES: [(&str, &str); 7] = [
    ("docker-swarm-resource", "Invalid Cluster ID"),
    ("proxmox-resource", "Invalid Cluster ID"),
    ("vmware-resource", "Invalid vCenter ID"),
    ("ceph-resource", "Invalid Cluster ID"),
    ("storage-array-resource", "Invalid resource scope ID."),
    (
        "xcp-ng-resource",
        "The XCP-ng pool ID in the address is not a valid ID. Copy it from the pool's page.",
    ),
    ("iot-device", "Invalid Fleet ID"),
];

/// Whether a route reads its records from Postgres alone, so a store without
/// it finds no such record, or nothing to count (tested in `infra_inventory_pg`
/// and `app_platforms_pg`). As Node's, such a route answers a record the caller
/// may not read as one that is not there.
fn reads_postgres_inventory(uri: &str) -> bool {
    uri.starts_with("/api/kubernetes-resource/")
        || uri == "/api/cloud-resource/app-platforms-summary"
        || uri.starts_with("/api/proxmox-resource/remove-node/")
        || (uri.starts_with("/api/host/")
            && (uri.ends_with("/try-collector-config-again")
                || uri.ends_with("/retry-probe-collection")))
        || uri.starts_with("/api/cloud-connection/app-service-site/")
        || (uri.starts_with("/api/cloud-connection/resource-metrics/") && uri.ends_with("/readers"))
        || INVENTORY_SUMMARIES.iter().any(|(prefix, _)| {
            *prefix != "storage-array-resource"
                && uri.starts_with(&format!("/api/{prefix}/inventory-summary/"))
        })
}

// ---------------------------------------------------------------------------
// Who may call
// ---------------------------------------------------------------------------

#[tokio::test]
async fn every_route_refuses_an_anonymous_caller() -> TestResult {
    let fx = Fixture::new()?;
    seed_everything(&fx).await?;
    for route in every_route() {
        let reply = route.call(&fx).send().await?;
        assert_refused(
            &reply,
            &route.uri,
            StatusCode::UNAUTHORIZED,
            "Authentication required. Please sign in to access this resource.",
        );
    }
    Ok(())
}

#[tokio::test]
async fn every_route_refuses_somebody_outside_the_project() -> TestResult {
    let fx = Fixture::new()?;
    seed_everything(&fx).await?;
    for route in every_route() {
        let reply = route.call(&fx).by_outsider().send().await?;
        assert_refused(
            &reply,
            &route.uri,
            StatusCode::UNPROCESSABLE_ENTITY,
            NO_ACCESS,
        );
    }
    Ok(())
}

/// Every route reads one project's records: the request has to say which,
/// and auth has to know it.
#[tokio::test]
async fn every_route_needs_a_project_auth_knows() -> TestResult {
    let fx = Fixture::new()?;
    seed_everything(&fx).await?;
    for route in every_route() {
        let reply = route.call(&fx).bearer(&fx.owner).send().await?;
        assert_refused(
            &reply,
            &route.uri,
            StatusCode::BAD_REQUEST,
            "Project ID is required. Please pass the project ID in the 'tenantid' header.",
        );
        let reply = route
            .call(&fx)
            .bearer(&fx.owner)
            .project(UNKNOWN_PROJECT)
            .send()
            .await?;
        assert_refused(
            &reply,
            &route.uri,
            StatusCode::METHOD_NOT_ALLOWED,
            "Invalid tenantId",
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_route_that_changes_anything_refuses_a_read_only_credential() -> TestResult {
    let fx = Fixture::new()?;
    seed_everything(&fx).await?;
    for route in every_route().into_iter().filter(|route| route.writes) {
        // A route that acts as a person refuses a key before it asks more.
        let key_refusal = if is_for_persons(&route.uri) {
            NO_ACCESS
        } else {
            READ_ONLY
        };
        for (call, refusal) in [
            (route.call(&fx).with_read_only_api_key(), key_refusal),
            (route.call(&fx).through_read_only_mcp(), READ_ONLY_MCP),
        ] {
            let reply = call.send().await?;
            assert_refused(
                &reply,
                &route.uri,
                StatusCode::UNPROCESSABLE_ENTITY,
                refusal,
            );
        }
    }
    Ok(())
}

/// A read is open to any principal of the project its model lets read: a
/// plain member (a Project Owner where only owners and admins may), a
/// read-only key where a key may call it at all, or a read-only MCP client.
#[tokio::test]
async fn a_route_that_only_reads_answers_any_principal_of_the_project() -> TestResult {
    let fx = Fixture::new()?;
    seed_everything(&fx).await?;
    for route in every_route()
        .into_iter()
        .filter(|route| !route.writes && !reads_postgres_inventory(&route.uri))
    {
        let mut calls = vec![route.call(&fx).through_read_only_mcp()];
        calls.push(if is_for_admins(&route.uri) {
            route.call(&fx).by_owner()
        } else {
            route.call(&fx).by_member()
        });
        if !is_for_persons(&route.uri) {
            calls.push(route.call(&fx).with_read_only_api_key());
        }
        for call in calls {
            let reply = call.send().await?;
            assert_eq!(
                reply.status,
                StatusCode::OK,
                "{}: {}",
                route.uri,
                reply.json
            );
        }
    }
    Ok(())
}

/// The body is read before the caller is identified; a GET's body is
/// never read.
#[tokio::test]
async fn a_body_that_is_not_a_json_object_is_refused_first() -> TestResult {
    let fx = Fixture::new()?;
    fx.post("/api/network-device/summary")
        .raw(b"{nope")
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid JSON request body.");
    fx.post("/api/network-device/summary")
        .by_owner()
        .header("content-type", "application/json")
        .raw(b"[1, 2]")
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Request body must be a JSON object.",
        );
    fx.get("/api/network-device-discovery-import/active")
        .by_owner()
        .raw(b"{nope")
        .send()
        .await?
        .assert_ok();
    Ok(())
}

/// An id in the path is checked before the caller is identified.
#[tokio::test]
async fn a_malformed_id_in_the_path_is_refused_first() -> TestResult {
    let fx = Fixture::new()?;
    let mut cases = vec![
        ("/api/network-device/x/refresh", "Invalid networkDeviceId."),
        (
            "/api/network-device/x/untied-monitors",
            "Invalid networkDeviceId.",
        ),
        (
            "/api/network-device/x/watching-monitors",
            "Invalid networkDeviceId.",
        ),
        (
            "/api/network-device-discovery-scan/x/run",
            "Invalid scanId.",
        ),
        // As Node's `readIdParam` words it for an import.
        (
            "/api/network-device-discovery-import/import/x/stop",
            "This import was not found.",
        ),
        (
            "/api/network-device-discovery-import/import/x/retry",
            "This import was not found.",
        ),
        (
            "/api/network-controller-connection/x/read-now",
            "Invalid connectionId.",
        ),
        (
            "/api/network-controller-connection/x/add-devices",
            "Invalid connectionId.",
        ),
        // As Node's `NetworkRuleRun.readRuleId` words it for every network rule.
        (
            "/api/network-site-assignment-rule/x/run",
            "Invalid Rule ID.",
        ),
        (
            "/api/network-device-auto-import-rule/x/run",
            "Invalid Rule ID.",
        ),
        ("/api/network-device-label-rule/x/run", "Invalid Rule ID."),
        ("/api/host/x/cloud-machine", "Invalid host ID."),
        ("/api/host/x/try-collector-config-again", "Invalid host ID."),
        ("/api/host/x/retry-probe-collection", "Invalid host ID."),
        ("/api/host/of-cloud-resource/x", "Invalid cloudResourceId."),
        (
            "/api/kubernetes-resource/latest-pod-metrics-by-owner/x/Deployment",
            "Invalid Cluster ID",
        ),
        (
            "/api/openstack-project-notice/preview/x",
            "Invalid noticeId.",
        ),
        (
            "/api/openstack-project-notice/turn-on/x",
            "Invalid noticeId.",
        ),
        (
            "/api/openstack-project-notice/turn-off/x",
            "Invalid noticeId.",
        ),
        ("/api/proxmox-resource/remove-node/x", "Invalid Cluster ID"),
        ("/api/cloud-connection/x/read-now", "Invalid connectionId."),
        (
            "/api/cloud-connection/x/stream-key",
            "Invalid connectionId.",
        ),
        (
            "/api/cloud-connection/x/start-streaming",
            "Invalid connectionId.",
        ),
        (
            "/api/cloud-connection/x/stop-streaming",
            "Invalid connectionId.",
        ),
    ]
    .into_iter()
    .map(|(uri, message)| (uri.to_string(), message))
    .collect::<Vec<_>>();
    for part in K8S_CLUSTER_PARTS {
        cases.push((
            format!("/api/kubernetes-resource/{part}/x"),
            "Invalid Cluster ID",
        ));
    }
    for action in OPENSTACK_CLOUD_ACTIONS {
        cases.push((
            format!("/api/openstack-resource/{action}/x"),
            "Invalid cloudId.",
        ));
    }
    for action in OPENSTACK_RESOURCE_ACTIONS {
        cases.push((
            format!("/api/openstack-resource/{action}/x"),
            "Invalid resourceId.",
        ));
    }
    for action in OPENSTACK_NOTICE_CLOUD_ACTIONS {
        cases.push((
            format!("/api/openstack-project-notice/{action}/x"),
            "Invalid cloudId.",
        ));
    }
    for (prefix, invalid_id) in INVENTORY_SUMMARIES {
        cases.push((format!("/api/{prefix}/inventory-summary/x"), invalid_id));
    }
    for action in [
        "published",
        "add",
        "remove",
        "keep-for",
        "readers",
        "unreported",
        "collection",
    ] {
        cases.push((
            format!("/api/cloud-connection/resource-metrics/x/{action}"),
            "Invalid cloudResourceId.",
        ));
    }
    for (uri, message) in cases {
        let reply = fx.post(&uri).send().await?;
        assert_refused(&reply, &uri, StatusCode::BAD_REQUEST, message);
    }
    for (uri, message) in [
        (
            "/api/network-device-discovery-import/import/x",
            "This import was not found.",
        ),
        (
            "/api/network-device-discovery-import/scan/x/latest",
            "This discovery scan was not found.",
        ),
        (
            "/api/host-log-session/x/lines",
            "Invalid host log session ID.",
        ),
        (
            "/api/cloud-connection/app-service-site/x/activity",
            "Invalid cloudResourceId.",
        ),
    ] {
        let reply = fx.get(uri).send().await?;
        assert_refused(&reply, uri, StatusCode::BAD_REQUEST, message);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Network devices
// ---------------------------------------------------------------------------

/// A refresh answers the requested refresh metadata; an id in capitals is the same
/// device, and another project's device is not found.
#[tokio::test]
async fn a_refresh_answers_the_devices_status() -> TestResult {
    let fx = Fixture::new()?;
    seed_network(&fx);
    let uri = format!("/api/network-device/{}/refresh", DEVICE_EDGE.to_uppercase());
    let reply = fx.post(&uri).with_api_key().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json["isProbeReading"], true);
    assert_eq!(reply.json["isControllerReading"], false);
    assert_eq!(reply.json["wasAlreadyRequested"], false);
    assert!(reply.json["requestedAt"].is_string());
    assert_eq!(reply.json["networkDeviceId"], DEVICE_EDGE);
    assert_eq!(reply.json["status"], "Down");
    fx.post(&format!("/api/network-device/{DEVICE_ELSEWHERE}/refresh"))
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, "Network device not found.");
    Ok(())
}

/// The monitors watching a device are the ones naming it, in any case; the
/// untied ones are every monitor of the project that names no device.
#[tokio::test]
async fn a_devices_monitors_are_those_watching_it_and_those_tied_to_none() -> TestResult {
    let fx = Fixture::new()?;
    seed_network(&fx);
    seed_monitors(&fx);
    let watching = fx
        .post(&format!(
            "/api/network-device/{DEVICE_CORE}/watching-monitors"
        ))
        .by_member()
        .send()
        .await?;
    watching.assert_ok();
    assert_eq!(
        watching.json,
        json!({ "monitors": [{ "id": MONITOR_CORE, "name": "Core switch ping" }] })
    );
    for target in [DEVICE_CORE, DEVICE_LOBBY] {
        let untied = fx
            .post(&format!("/api/network-device/{target}/untied-monitors"))
            .by_member()
            .send()
            .await?;
        assert_eq!(
            untied.json,
            json!({ "monitors": [{ "id": MONITOR_UNTIED, "name": "Website" }] })
        );
    }
    for route in ["watching-monitors", "untied-monitors"] {
        fx.post(&format!("/api/network-device/{DEVICE_ELSEWHERE}/{route}"))
            .by_owner()
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "Network device not found.");
    }
    Ok(())
}

#[tokio::test]
async fn the_device_views_draw_and_count_the_projects_devices_only() -> TestResult {
    let fx = Fixture::new()?;
    seed_network(&fx);
    let topology = fx
        .post("/api/network-device/topology")
        .by_member()
        .send()
        .await?;
    topology.assert_ok();
    assert_eq!(
        by("id", &topology.json["nodes"]),
        [
            json!({ "id": DEVICE_CORE, "name": "core-sw-1", "status": "Up", "siteId": SITE_HQ }),
            json!({ "id": DEVICE_EDGE, "name": "edge-rtr-1", "status": "Down", "siteId": SITE_BRANCH }),
            json!({ "id": DEVICE_LOBBY, "name": "ap-lobby", "status": "Degraded", "siteId": null }),
        ]
    );
    assert_eq!(
        topology.json["edges"],
        json!([{ "source": DEVICE_CORE, "target": DEVICE_EDGE }])
    );

    let matrix = fx
        .post("/api/network-device/latency-matrix")
        .by_member()
        .send()
        .await?;
    matrix.assert_ok();
    assert_eq!(
        by("id", &matrix.json["monitors"]),
        [
            json!({ "id": DEVICE_CORE, "name": "core-sw-1", "latencyMs": 1.5 }),
            json!({ "id": DEVICE_EDGE, "name": "edge-rtr-1", "latencyMs": 12.25 }),
            json!({ "id": DEVICE_LOBBY, "name": "ap-lobby", "latencyMs": 3.75 }),
        ]
    );
    assert_eq!(matrix.json["probes"], json!([]));
    assert_eq!(matrix.json["cells"], json!([]));

    let summary = fx
        .post("/api/network-device/summary")
        .by_member()
        .send()
        .await?;
    assert_eq!(
        summary.json,
        json!({
            "devicesUp": 1,
            "devicesDown": 1,
            "devicesPending": 1,
            "interfacesDown": 0,
            "totalDevices": 3,
            "devicesWithoutSite": 1,
            "total": 3,
            "up": 1,
            "down": 1,
        })
    );
    let overview = fx
        .post("/api/network-device/overview")
        .by_member()
        .send()
        .await?;
    assert_eq!(overview.json["fleet"]["total"], 3);
    assert_eq!(overview.json["fleet"]["up"], 1);
    assert_eq!(overview.json["fleet"]["down"], 1);
    assert_eq!(overview.json["fleet"]["pending"], 1);
    assert_eq!(overview.json["siteCount"], 3);
    assert_eq!(
        overview.json["attentionDevices"].as_array().map(Vec::len),
        Some(1)
    );
    Ok(())
}

#[tokio::test]
async fn a_project_with_no_network_counts_nothing() -> TestResult {
    let fx = Fixture::new()?;
    for (uri, expected) in [
        (
            "/api/network-device/topology",
            json!({ "nodes": [], "edges": [] }),
        ),
        (
            "/api/network-device/latency-matrix",
            json!({ "monitors": [], "probes": [], "cells": [] }),
        ),
        (
            "/api/network-device/summary",
            json!({
                "devicesUp": 0,
                "devicesDown": 0,
                "devicesPending": 0,
                "interfacesDown": 0,
                "totalDevices": 0,
                "devicesWithoutSite": 0,
                "total": 0,
                "up": 0,
                "down": 0,
            }),
        ),
        (
            "/api/network-device/overview",
            json!({
                "fleet": {
                    "total": 0,
                    "up": 0,
                    "down": 0,
                    "pending": 0,
                    "interfacesDown": 0,
                    "snmpFailing": 0,
                },
                "siteCount": 0,
                "unhealthySiteCount": 0,
                "endpointCount": 0,
                "vendors": [],
                "attentionDevices": [],
                "attentionSites": [],
            }),
        ),
        (
            "/api/network-site/summary",
            json!({
                "totalSites": 0,
                "unhealthySites": 0,
                "sitesWithNoData": 0,
                "devicesWithoutSite": 0,
                "unhealthyStatusIds": [],
            }),
        ),
        ("/api/network-site/device-counts", json!({ "counts": [] })),
        ("/api/network-site/empty-sites", json!({ "sites": [] })),
        (
            "/api/network-site/map",
            json!({
                "mode": "sites",
                "sites": [],
                "links": [],
                "unplacedSites": [],
                "isTruncated": false,
            }),
        ),
    ] {
        let reply = fx.post(uri).by_owner().send().await?;
        assert_eq!(reply.json, expected, "{uri}");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Network sites
// ---------------------------------------------------------------------------

/// The children of a site are the sites naming it as their parent; with no
/// parent named, the top-level sites.
#[tokio::test]
async fn a_sites_children_are_the_sites_under_it() -> TestResult {
    let fx = Fixture::new()?;
    seed_network(&fx);
    let children = fx
        .post("/api/network-site/children")
        .by_member()
        .json(json!({ "siteId": SITE_HQ }))
        .send()
        .await?;
    children.assert_ok();
    let sorted_children = by("id", &children.json["children"]);
    let child_ids: Vec<&str> = sorted_children
        .iter()
        .filter_map(|c| c["id"].as_str())
        .collect();
    assert_eq!(child_ids, [SITE_BRANCH, SITE_CLOSET]);
    assert_eq!(children.json["ownDeviceStats"]["total"], 1);
    assert_eq!(children.json["deviceScope"], "site");
    let top = fx
        .post("/api/network-site/children")
        .by_member()
        .send()
        .await?;
    top.assert_ok();
    assert_eq!(top.json["children"].as_array().map(Vec::len), Some(1));
    assert_eq!(top.json["children"][0]["id"], SITE_HQ);
    assert_eq!(top.json["children"][0]["name"], "Headquarters");
    Ok(())
}

/// Only a site with both a latitude and a longitude is pinned on the map;
/// unplaced sites are returned in `unplacedSites`.
#[tokio::test]
async fn the_map_pins_the_sites_with_a_position() -> TestResult {
    let fx = Fixture::new()?;
    seed_network(&fx);
    let reply = fx.post("/api/network-site/map").by_member().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json["mode"], "sites");
    assert_eq!(reply.json["sites"].as_array().map(Vec::len), Some(1));
    assert_eq!(reply.json["sites"][0]["id"], SITE_HQ);
    assert_eq!(reply.json["sites"][0]["latitude"], 52.52);
    assert_eq!(reply.json["sites"][0]["longitude"], 13.405);
    assert_eq!(
        reply.json["unplacedSites"].as_array().map(Vec::len),
        Some(2)
    );
    Ok(())
}

/// A search finds the sites whose name holds the words typed, in any case.
#[tokio::test]
async fn a_site_search_finds_the_names_holding_the_text() -> TestResult {
    let fx = Fixture::new()?;
    seed_network(&fx);
    for (query, expected_id, expected_name) in [
        (" OFFICE ", Some(SITE_BRANCH), Some("Branch Office")),
        ("quarters", Some(SITE_HQ), Some("Headquarters")),
        ("other", None, None),
    ] {
        let reply = fx
            .post("/api/network-site/search")
            .by_member()
            .json(json!({ "query": query }))
            .send()
            .await?;
        reply.assert_ok();
        assert_eq!(reply.json["isTruncated"], false);
        let results = reply.json["results"].as_array().ok_or("no results array")?;
        if let (Some(id), Some(name)) = (expected_id, expected_name) {
            assert_eq!(results.len(), 1, "{query}");
            assert_eq!(results[0]["id"], id);
            assert_eq!(results[0]["name"], name);
        } else {
            assert!(results.is_empty(), "{query}");
        }
    }
    Ok(())
}

/// A search with nothing to look for finds nothing, as Node's: an empty
/// box is no results, not every site of the project.
#[tokio::test]
async fn a_site_search_for_nothing_finds_nothing() -> TestResult {
    let fx = Fixture::new()?;
    seed_network(&fx);
    for body in [
        json!({}),
        json!({ "query": "" }),
        json!({ "query": "   " }),
        json!({ "query": null }),
    ] {
        let reply = fx
            .post("/api/network-site/search")
            .by_member()
            .json(body.clone())
            .send()
            .await?;
        reply.assert_ok();
        assert_eq!(
            reply.json,
            json!({ "results": [], "isTruncated": false }),
            "{body}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_site_counts_cover_the_projects_sites_and_devices() -> TestResult {
    let fx = Fixture::new()?;
    seed_network(&fx);
    let windows = fx
        .post("/api/network-site/maintenance-windows")
        .by_member()
        .send()
        .await?;
    assert_eq!(
        windows.json,
        json!({ "maintenanceWindows": [{ "siteId": SITE_BRANCH, "activeWindows": 2 }] })
    );
    let summary = fx
        .post("/api/network-site/summary")
        .by_member()
        .send()
        .await?;
    assert_eq!(
        summary.json,
        json!({
            "totalSites": 3,
            "unhealthySites": 0,
            "sitesWithNoData": 3,
            "devicesWithoutSite": 1,
            "unhealthyStatusIds": [],
        })
    );
    let counts = fx
        .post("/api/network-site/device-counts")
        .by_member()
        .send()
        .await?;
    assert_eq!(
        by("siteId", &counts.json["counts"]),
        [
            json!({ "siteId": SITE_HQ, "deviceCount": 1 }),
            json!({ "siteId": SITE_BRANCH, "deviceCount": 1 }),
        ]
    );
    let placement = fx
        .post("/api/inventory-item/placement-options")
        .by_member()
        .send()
        .await?;
    assert_eq!(
        by("id", &placement.json["sites"]),
        [
            json!({ "id": SITE_HQ, "name": "Headquarters" }),
            json!({ "id": SITE_BRANCH, "name": "Branch Office" }),
            json!({ "id": SITE_CLOSET, "name": "Empty Closet" }),
        ]
    );
    Ok(())
}

/// A site is empty when no device of the project is in it, whatever the
/// case of the id a device names it by.
#[tokio::test]
async fn the_empty_sites_are_the_ones_no_device_is_in() -> TestResult {
    let fx = Fixture::new()?;
    seed_network(&fx);
    let mut lobby = device(DEVICE_LOBBY, PROJECT, "ap-lobby", "192.168.5.20");
    lobby.site_id = Some(SITE_HQ.to_uppercase());
    fx.store.insert_network_device(lobby);
    let reply = fx
        .post("/api/network-site/empty-sites")
        .by_member()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "sites": [{ "id": SITE_CLOSET, "name": "Empty Closet" }] })
    );
    Ok(())
}

/// Deleting empty sites deletes the ones named that are unused, counts both
/// deleted and kept sites, and refuses missing/empty/non-UUID `siteIds` as
/// Node's `NetworkEmptySitesAPI` does (`#14160`).
#[tokio::test]
async fn deleting_empty_sites_keeps_the_ones_in_use() -> TestResult {
    let fx = Fixture::new()?;
    seed_network(&fx);
    let reply = fx
        .post("/api/network-site/delete-empty-sites")
        .by_owner()
        .json(json!({ "siteIds": [format!(" {} ", SITE_CLOSET.to_uppercase()), SITE_HQ] }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "deletedCount": 1, "keptCount": 1 }));
    assert_eq!(site_ids(&fx, PROJECT).await?, [SITE_HQ, SITE_BRANCH]);

    for body in [
        json!({}),
        json!({ "siteIds": SITE_HQ }),
        json!({ "siteIds": [] }),
        json!({ "siteIds": [7] }),
        json!({ "siteIds": ["nope"] }),
    ] {
        fx.post("/api/network-site/delete-empty-sites")
            .by_owner()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, "Pick the empty sites to delete.");
    }
    Ok(())
}

async fn site_ids(fx: &Fixture, project: &str) -> Res<Vec<String>> {
    let mut ids: Vec<String> = fx
        .store
        .list_network_sites(project)
        .await?
        .into_iter()
        .map(|s| s.id)
        .collect();
    ids.sort();
    Ok(ids)
}

/// A delete reaches the caller's own project only, as Node's
/// (`EmptyNetworkSites.delete` deletes by project and id): another
/// project's site, named by its id, is kept - whether or not anything is
/// in it there.
#[tokio::test]
async fn deleting_empty_sites_never_reaches_another_projects_site() -> TestResult {
    let fx = Fixture::new()?;
    seed_network(&fx);
    fx.store
        .insert_network_site(site(OTHER_CLOSET, OTHER_PROJECT, "Other closet"));
    let reply = fx
        .post("/api/network-site/delete-empty-sites")
        .by_owner()
        .json(json!({ "siteIds": [SITE_ELSEWHERE, OTHER_CLOSET, SITE_CLOSET] }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "deletedCount": 1, "keptCount": 2 }));
    assert_eq!(
        site_ids(&fx, OTHER_PROJECT).await?,
        [SITE_ELSEWHERE, OTHER_CLOSET]
    );
    assert_eq!(site_ids(&fx, PROJECT).await?, [SITE_HQ, SITE_BRANCH]);
    Ok(())
}

// ---------------------------------------------------------------------------
// Discovery scans and imports
// ---------------------------------------------------------------------------

/// An import record as the routes answer it, with the scan `SCAN`.
fn import_json(id: &str, status: &str, retry_count: u32) -> Value {
    json!({
        "id": id,
        "projectId": PROJECT,
        "scanId": SCAN,
        "status": status,
        "importedCount": 3,
        "retryCount": retry_count,
        "resumeCount": 0,
        "createdAtMs": SEEDED_AT,
    })
}

async fn stored_import(fx: &Fixture, id: &str) -> Res<NetworkDiscoveryImportRecord> {
    Ok(fx
        .store
        .get_discovery_import(id)
        .await?
        .ok_or("no such import")?)
}

#[tokio::test]
async fn a_discovery_scan_run_is_queued() -> TestResult {
    let fx = Fixture::new()?;
    let uri = format!(
        "/api/network-device-discovery-scan/{}/run",
        SCAN.to_uppercase()
    );
    let reply = fx.post(&uri).by_owner().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "projectId": PROJECT, "scanId": SCAN, "status": "Pending" })
    );
    Ok(())
}

/// Starting an import from any source creates a real import record (`#14429`).
#[tokio::test]
async fn starting_an_import_creates_an_import_record() -> TestResult {
    let fx = Fixture::new()?;
    for (route, body) in [
        ("start", json!({ "scanId": SCAN })),
        (
            "start-from-discovered-devices",
            json!({ "endpointIds": [SPOTTED_PRINTER] }),
        ),
        ("start-from-devices", json!({ "deviceIds": [DEVICE_CORE] })),
    ] {
        let reply = fx
            .post(&format!("/api/network-device-discovery-import/{route}"))
            .by_owner()
            .json(body)
            .send()
            .await?;
        reply.assert_ok();
        assert_eq!(reply.json["import"]["status"], "Queued", "{route}");
    }
    assert_eq!(fx.store.list_discovery_imports(PROJECT).await?.len(), 3);
    Ok(())
}

#[tokio::test]
async fn an_import_is_read_in_its_own_project_only() -> TestResult {
    let fx = Fixture::new()?;
    seed_imports(&fx).await?;
    let uri = format!(
        "/api/network-device-discovery-import/import/{}",
        IMPORT_DONE.to_uppercase()
    );
    let reply = fx.get(&uri).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "import": import_json(IMPORT_DONE, "Completed", 0) })
    );
    for id in [IMPORT_ELSEWHERE, "5e000000-0000-4000-8000-0000000000ff"] {
        fx.get(&format!("/api/network-device-discovery-import/import/{id}"))
            .by_owner()
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "Discovery import not found.");
    }
    Ok(())
}

#[tokio::test]
async fn the_active_imports_are_the_projects_running_ones() -> TestResult {
    let fx = Fixture::new()?;
    seed_imports(&fx).await?;
    let reply = fx
        .get("/api/network-device-discovery-import/active")
        .by_member()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "imports": [import_json(IMPORT_RUNNING, "Running", 0)] })
    );
    Ok(())
}

/// Stopping an import marks it stopped; another project's import is not
/// found, and stays as it was.
#[tokio::test]
async fn stopping_an_import_marks_it_stopped() -> TestResult {
    let fx = Fixture::new()?;
    seed_imports(&fx).await?;
    let reply = fx
        .post(&format!(
            "/api/network-device-discovery-import/import/{IMPORT_RUNNING}/stop"
        ))
        .by_owner()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "import": import_json(IMPORT_RUNNING, "Stopped", 0) })
    );
    assert_eq!(stored_import(&fx, IMPORT_RUNNING).await?.status, "Stopped");
    fx.post(&format!(
        "/api/network-device-discovery-import/import/{IMPORT_ELSEWHERE}/stop"
    ))
    .by_owner()
    .send()
    .await?
    .assert_error(StatusCode::NOT_FOUND, "Discovery import not found.");
    assert_eq!(
        stored_import(&fx, IMPORT_ELSEWHERE).await?.status,
        "Running"
    );
    Ok(())
}

/// Retrying a finished import creates a NEW `Queued` import row pointing to
/// the earlier import via `retryOfImportId` while leaving the original row untouched.
#[tokio::test]
async fn retrying_a_finished_import_runs_it_again() -> TestResult {
    let fx = Fixture::new()?;
    seed_imports(&fx).await?;
    let reply = fx
        .post(&format!(
            "/api/network-device-discovery-import/import/{IMPORT_DONE}/retry"
        ))
        .by_owner()
        .send()
        .await?;
    reply.assert_ok();
    let created = &reply.json["import"];
    let new_id = created["id"].as_str().ok_or("no new import id")?;
    assert_ne!(new_id, IMPORT_DONE);
    assert_eq!(created["projectId"], PROJECT);
    assert_eq!(created["scanId"], SCAN);
    assert_eq!(created["status"], "Queued");
    assert_eq!(created["retryOfImportId"], IMPORT_DONE);
    assert_eq!(created["retryCount"], 1);
    assert_eq!(created["resumeCount"], 0);
    let stored_original = stored_import(&fx, IMPORT_DONE).await?;
    assert_eq!(stored_original.status, "Completed");
    let stored_retry = stored_import(&fx, new_id).await?;
    assert_eq!(
        (
            stored_retry.status.as_str(),
            stored_retry.retry_of_import_id.as_deref()
        ),
        ("Queued", Some(IMPORT_DONE))
    );
    fx.post(&format!(
        "/api/network-device-discovery-import/import/{IMPORT_ELSEWHERE}/retry"
    ))
    .by_owner()
    .send()
    .await?
    .assert_error(StatusCode::NOT_FOUND, "Discovery import not found.");
    assert_eq!(stored_import(&fx, IMPORT_ELSEWHERE).await?.retry_count, 0);
    Ok(())
}

/// The latest import of a scan is the one started last, as Node's (it
/// reads the scan's imports newest first) - not whichever the store lists
/// last. Each fixture's store lists its imports in its own order, so the
/// check is made on several.
#[tokio::test]
async fn a_scans_latest_import_is_the_one_started_last() -> TestResult {
    const OTHER_SCAN: &str = "5c000000-0000-4000-8000-000000000002";
    for _ in 0..8 {
        let fx = Fixture::new()?;
        seed_imports(&fx).await?;
        let mut started = Vec::new();
        for scan in [SCAN, SCAN, SCAN, SCAN, OTHER_SCAN] {
            fx.advance_ms(60_000);
            let id = Uuid::new_v4().to_string();
            fx.store
                .upsert_discovery_import(NetworkDiscoveryImportRecord {
                    scan_id: Some(scan.to_string()),
                    imported_count: 0,
                    created_at_ms: fx.now_ms(),
                    ..import(&id, PROJECT, "Running")
                })
                .await?;
            started.push((id, fx.now_ms()));
        }
        let (newest, at) = started.get(3).ok_or("no fourth import")?;
        let reply = fx
            .get(&format!(
                "/api/network-device-discovery-import/scan/{}/latest",
                SCAN.to_uppercase()
            ))
            .by_member()
            .send()
            .await?;
        reply.assert_ok();
        assert_eq!(
            reply.json,
            json!({ "scanId": SCAN, "import": {
                "id": newest,
                "projectId": PROJECT,
                "scanId": SCAN,
                "status": "Running",
                "importedCount": 0,
                "retryCount": 0,
                "resumeCount": 0,
                "createdAtMs": at,
            } })
        );
    }
    let fx = Fixture::new()?;
    seed_imports(&fx).await?;
    let none = fx
        .get(
            "/api/network-device-discovery-import/scan/5c000000-0000-4000-8000-000000000002/latest",
        )
        .by_member()
        .send()
        .await?;
    none.assert_ok();
    assert_eq!(
        none.json,
        json!({ "scanId": "5c000000-0000-4000-8000-000000000002", "import": null })
    );
    Ok(())
}

/// An import that has not finished - queued or running - is not retried,
/// as Node's `DiscoveryImportRunner.retry` refuses it; it stays as it was.
/// Once stopped, it can be.
#[tokio::test]
async fn an_import_that_has_not_finished_is_not_retried() -> TestResult {
    let fx = Fixture::new()?;
    seed_imports(&fx).await?;
    fx.store
        .upsert_discovery_import(import(IMPORT_QUEUED, PROJECT, "Queued"))
        .await?;
    let retry = |id: &str| format!("/api/network-device-discovery-import/import/{id}/retry");
    for (id, status) in [(IMPORT_RUNNING, "Running"), (IMPORT_QUEUED, "Queued")] {
        fx.post(&retry(id)).by_owner().send().await?.assert_error(
            StatusCode::BAD_REQUEST,
            "This import is still running. Its failed hosts can be tried again once it finishes.",
        );
        let stored = stored_import(&fx, id).await?;
        assert_eq!((stored.status.as_str(), stored.retry_count), (status, 0));
    }
    fx.post(&format!(
        "/api/network-device-discovery-import/import/{IMPORT_RUNNING}/stop"
    ))
    .by_owner()
    .send()
    .await?
    .assert_ok();
    let reply = fx.post(&retry(IMPORT_RUNNING)).by_owner().send().await?;
    reply.assert_ok();
    let created = &reply.json["import"];
    assert_ne!(created["id"].as_str(), Some(IMPORT_RUNNING));
    assert_eq!(created["status"], "Queued");
    assert_eq!(created["retryOfImportId"], IMPORT_RUNNING);
    assert_eq!(created["retryCount"], 1);
    Ok(())
}

// ---------------------------------------------------------------------------
// Naming
// ---------------------------------------------------------------------------

async fn device_names(fx: &Fixture, project: &str) -> Res<Vec<String>> {
    let mut names: Vec<String> = fx
        .store
        .list_network_devices(project)
        .await?
        .into_iter()
        .map(|d| d.name)
        .collect();
    names.sort();
    Ok(names)
}

/// The naming routes read the rules, scans, discovered devices and devices
/// from PostgreSQL, as Node's `NetworkDeviceNamingAPI` does (their answers are
/// pinned in `network_inventory_pg_ch`). A store without it holds no naming
/// rule: the previews and the plan say so in the shapes the Dashboard reads,
/// and an apply renames nothing.
#[tokio::test]
async fn a_store_without_postgres_holds_no_naming_rule() -> TestResult {
    let fx = Fixture::new()?;
    seed_network(&fx);
    for (route, body) in [
        (
            "preview-scan",
            json!({ "scanId": SCAN, "ipAddresses": ["10.0.0.1"] }),
        ),
        (
            "preview-discovered-devices",
            json!({ "endpointIds": [SPOTTED_PRINTER] }),
        ),
    ] {
        let reply = fx
            .post(&format!("/api/network-device-naming/{route}"))
            .by_member()
            .json(body)
            .send()
            .await?;
        reply.assert_ok();
        assert_eq!(
            reply.json,
            json!({ "hasRules": false, "items": [] }),
            "{route}"
        );
    }

    let plan = fx
        .post("/api/network-device-naming/plan")
        .by_member()
        .json(json!({ "deviceIds": [DEVICE_CORE] }))
        .send()
        .await?;
    plan.assert_ok();
    assert_eq!(
        plan.json,
        json!({
            "hasRules": false,
            "devicesChecked": 0,
            "items": [],
            "followingCount": 0,
            "isTruncated": false,
        })
    );

    fx.post("/api/network-device-naming/apply")
        .by_owner()
        .json(json!({ "renames": [
            { "deviceId": DEVICE_CORE, "fromName": "core-sw-1", "toName": "acme-core-sw-1" }
        ] }))
        .send()
        .await?
        .assert_ok();
    assert_eq!(
        device_names(&fx, PROJECT).await?,
        ["ap-lobby", "core-sw-1", "edge-rtr-1"]
    );
    assert_eq!(device_names(&fx, OTHER_PROJECT).await?, ["other-sw"]);
    Ok(())
}

// ---------------------------------------------------------------------------
// Discovered devices
// ---------------------------------------------------------------------------

fn spotted_json(id: &str, hostname: &str, ip: &str, hidden: bool) -> Value {
    json!({
        "id": id,
        "projectId": PROJECT,
        "scanId": SCAN,
        "hostname": hostname,
        "ipAddress": ip,
        "hiddenFromMap": hidden,
    })
}

/// Which of the project's discovered devices are hidden from the map.
async fn hidden(fx: &Fixture) -> Res<Vec<(String, bool)>> {
    let mut rows: Vec<(String, bool)> = fx
        .store
        .list_discovered_devices(PROJECT)
        .await?
        .into_iter()
        .map(|d| (d.hostname, d.hidden_from_map))
        .collect();
    rows.sort();
    Ok(rows)
}

#[tokio::test]
async fn the_discovered_devices_are_the_projects_own() -> TestResult {
    let fx = Fixture::new()?;
    seed_discovered(&fx);
    let list = fx
        .post("/api/network-discovered-device/list")
        .by_member()
        .send()
        .await?;
    list.assert_ok();
    assert_eq!(
        by("id", &list.json["devices"]),
        [
            spotted_json(SPOTTED_PRINTER, "printer-2f", "10.0.2.15", false),
            spotted_json(SPOTTED_CAMERA, "camera-gate", "10.0.2.16", false),
        ]
    );
    let ids = fx
        .post("/api/network-discovered-device/ids")
        .by_member()
        .send()
        .await?;
    let mut listed: Vec<String> = serde_json::from_value(ids.json["ids"].clone())?;
    listed.sort();
    assert_eq!(listed, [SPOTTED_PRINTER, SPOTTED_CAMERA]);
    Ok(())
}

/// Hiding and showing reach the project's devices named, in any case;
/// showing everything reaches all of them.
#[tokio::test]
async fn discovered_devices_are_hidden_and_shown_on_the_map() -> TestResult {
    let fx = Fixture::new()?;
    seed_discovered(&fx);
    let hide = fx
        .post("/api/network-discovered-device/hide-from-map")
        .by_owner()
        .json(json!({ "ids": [format!(" {} ", SPOTTED_PRINTER.to_uppercase()), SPOTTED_ELSEWHERE, 5] }))
        .send()
        .await?;
    hide.assert_ok();
    assert_eq!(
        hide.json,
        json!({ "updatedCount": 1, "hiddenFromMap": true })
    );
    assert_eq!(
        hidden(&fx).await?,
        [
            ("camera-gate".to_string(), false),
            ("printer-2f".to_string(), true)
        ]
    );
    let other = fx
        .store
        .list_discovered_devices(OTHER_PROJECT)
        .await?
        .into_iter()
        .map(|d| d.hidden_from_map)
        .collect::<Vec<_>>();
    assert_eq!(other, [false]);

    fx.post("/api/network-discovered-device/hide-from-map")
        .by_owner()
        .json(json!({ "ids": [SPOTTED_CAMERA] }))
        .send()
        .await?
        .assert_ok();
    let show = fx
        .post("/api/network-discovered-device/show-on-map")
        .by_owner()
        .json(json!({ "ids": [SPOTTED_PRINTER] }))
        .send()
        .await?;
    assert_eq!(
        show.json,
        json!({ "updatedCount": 1, "hiddenFromMap": false })
    );
    assert_eq!(
        hidden(&fx).await?,
        [
            ("camera-gate".to_string(), true),
            ("printer-2f".to_string(), false)
        ]
    );

    let none = fx
        .post("/api/network-discovered-device/hide-from-map")
        .by_owner()
        .send()
        .await?;
    assert_eq!(
        none.json,
        json!({ "updatedCount": 0, "hiddenFromMap": true })
    );
    let all = fx
        .post("/api/network-discovered-device/show-everything-on-map")
        .by_owner()
        .send()
        .await?;
    assert_eq!(
        all.json,
        json!({ "updatedCount": 2, "hiddenFromMap": false })
    );
    assert_eq!(
        hidden(&fx).await?,
        [
            ("camera-gate".to_string(), false),
            ("printer-2f".to_string(), false)
        ]
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Controller connections
// ---------------------------------------------------------------------------

/// A Project Owner's or Admin's test answers what the controller prober
/// says of the settings given.
#[tokio::test]
async fn a_controller_test_answers_what_the_prober_reads() -> TestResult {
    let fx = Fixture::new()?;
    for (body, kind) in [
        (json!({}), "meraki"),
        (json!({ "controllerType": "unifi" }), "unifi"),
    ] {
        let reply = fx
            .post("/api/network-controller-connection/test")
            .by_owner()
            .json(body)
            .send()
            .await?;
        reply.assert_ok();
        assert_eq!(
            reply.json,
            json!({ "ok": true, "controllerType": kind, "reachable": true })
        );
    }
    Ok(())
}

/// Reading a connection now answers what the prober read for the project.
#[tokio::test]
async fn reading_a_controller_connection_now_answers_the_probers_read() -> TestResult {
    let fx = Fixture::new()?;
    let uri = format!(
        "/api/network-controller-connection/{}/read-now",
        CONNECTION.to_uppercase()
    );
    let reply = fx.post(&uri).by_owner().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "projectId": PROJECT,
            "connectionId": CONNECTION,
            "devicesDiscovered": 4,
            "status": "ok",
        })
    );
    Ok(())
}

/// A server with no port of controller or cloud reads, nor of AI access
/// tests, says so - after the route's own refusals - and makes nothing up.
#[tokio::test]
async fn a_server_says_it_does_not_test_or_read_controllers_or_clouds_yet() -> TestResult {
    let fx = Fixture::on_server()?;
    seed_clouds(&fx);
    let controller_test = "/api/network-controller-connection/test";
    let controller_read = format!("/api/network-controller-connection/{CONNECTION}/read-now");
    let cloud_test = "/api/cloud-connection/test";
    let cloud_read = format!("/api/cloud-connection/{CLOUD}/read-now");
    for (uri, refusal) in [
        (controller_test, OPERATE_CONTROLLERS_REFUSED),
        (controller_read.as_str(), OPERATE_CONTROLLERS_REFUSED),
        (cloud_test, OPERATE_CLOUD_REFUSED),
        (cloud_read.as_str(), OPERATE_CLOUD_REFUSED),
    ] {
        fx.post(uri)
            .with_api_key()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NO_ACCESS);
        fx.post(uri)
            .by_member()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, refusal);
    }
    let cluster = "/api/kubernetes-cluster/ai-access/test";
    let resource = "/api/resource-ai-access/test";
    let elsewhere = format!("/api/cloud-connection/{CLOUD_ELSEWHERE}/read-now");
    for (call, status, message) in [
        (
            fx.post(&elsewhere).by_owner(),
            StatusCode::NOT_FOUND,
            "Cloud connection not found.",
        ),
        (
            fx.post(cluster).by_owner().json(json!({})),
            StatusCode::BAD_REQUEST,
            "clusterId is required.",
        ),
        (
            fx.post(cluster)
                .with_read_only_api_key()
                .json(json!({ "clusterId": CLUSTER })),
            StatusCode::UNPROCESSABLE_ENTITY,
            NO_ACCESS,
        ),
        (
            fx.post(resource)
                .by_owner()
                .json(json!({ "resourceId": HOST_WEB })),
            StatusCode::BAD_REQUEST,
            "resourceType is required and must be one of DockerHost, PodmanHost, DockerSwarmCluster, ProxmoxCluster, VMwareVCenter, CephCluster, DatabaseServer, Host, AwsAccount, AzureSubscription, GoogleCloudProject, OpenStackCloud, XcpNgPool.",
        ),
        (
            fx.post(controller_test).by_owner().json(json!({})),
            StatusCode::BAD_REQUEST,
            CONTROLLER_TEST_NOT_SERVED_MESSAGE,
        ),
        (
            fx.post(&controller_read).by_owner(),
            StatusCode::BAD_REQUEST,
            CONTROLLER_READ_NOT_SERVED_MESSAGE,
        ),
        (
            fx.post(cloud_test)
                .by_owner()
                .json(json!({ "provider": "aws" })),
            StatusCode::BAD_REQUEST,
            CLOUD_TEST_NOT_SERVED_MESSAGE,
        ),
        (
            fx.post(&cloud_read).by_owner(),
            StatusCode::BAD_REQUEST,
            CLOUD_READ_NOT_SERVED_MESSAGE,
        ),
        (
            fx.post(cluster)
                .by_owner()
                .json(json!({ "clusterId": CLUSTER })),
            StatusCode::BAD_REQUEST,
            AI_ACCESS_TEST_NOT_SERVED_MESSAGE,
        ),
        (
            fx.post(resource)
                .by_owner()
                .json(json!({ "resourceType": "Host", "resourceId": HOST_WEB })),
            StatusCode::BAD_REQUEST,
            AI_ACCESS_TEST_NOT_SERVED_MESSAGE,
        ),
    ] {
        call.send().await?.assert_error(status, message);
    }
    Ok(())
}

/// Adding a connection's devices is asked as Node asks it: only who may operate the
/// controllers and create network devices may ask, the ask is checked, and it needs the
/// database, where it is recorded and its job queued (the job adds the devices).
#[tokio::test]
async fn adding_a_connections_devices_is_asked_by_who_may_and_needs_the_database() -> TestResult {
    let fx = Fixture::new()?;
    let uri = format!("/api/network-controller-connection/{CONNECTION}/add-devices");
    let body = json!({ "productTypes": ["switch"] });
    fx.post(&uri)
        .by_owner()
        .json(json!({}))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Pick at least one kind of Meraki device to add.",
        );
    fx.post(&uri)
        .by_owner()
        .json(json!({ "productTypes": ["sensor"] }))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Pick the kinds of device from the list: switch, wireless, appliance, cellularGateway, wirelessController, campusGateway or camera.",
        );
    fx.post(&uri)
        .by_owner()
        .json(body.clone())
        .send()
        .await?
        .assert_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Adding a Meraki organization's devices needs the database.",
        );
    fx.post(&uri)
        .by_member()
        .json(body.clone())
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            OPERATE_CONTROLLERS_REFUSED,
        );
    fx.make_member_rows(vec![
        UserPermission::allow("ProjectAdmin"),
        UserPermission::block("CreateNetworkDevice"),
    ]);
    fx.post(&uri)
        .by_member()
        .json(body)
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "You may not create network devices in this project, so you cannot add Meraki's devices. Ask a Project Owner or Project Admin.",
        );
    Ok(())
}

// ---------------------------------------------------------------------------
// Traffic
// ---------------------------------------------------------------------------

/// The traffic summary, finding an address and the usage summary and list
/// are not answered here: they read NetworkFlow from ClickHouse, which
/// ou-analytics-api serves, as Node's NetworkTraffic API does.
#[tokio::test]
async fn the_traffic_read_from_clickhouse_is_not_answered_here() -> TestResult {
    let fx = Fixture::new()?;
    seed_network(&fx);
    for route in ["summary", "find-address", "usage-summary", "usage-list"] {
        let reply = fx
            .post(&format!("/api/network-traffic/{route}"))
            .by_member()
            .json(json!({ "address": "10.0." }))
            .send()
            .await?;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{route}");
    }
    Ok(())
}

/// The linked appliances are offered per project, by their ids in lower
/// case.
#[tokio::test]
async fn the_linked_appliances_are_the_projects_own() -> TestResult {
    let fx = Fixture::new()?;
    seed_network(&fx);
    for (project, appliance, linked) in [
        (PROJECT, "Q2XX-0001", DEVICE_CORE),
        (PROJECT, "Q2XX-0002", DEVICE_EDGE),
        (OTHER_PROJECT, "Q2XX-0009", DEVICE_ELSEWHERE),
    ] {
        fx.store
            .set_linked_appliance(project, appliance, Some(linked.to_string()))
            .await?;
    }
    let appliances = fx
        .post("/api/network-traffic/usage-appliances")
        .by_member()
        .send()
        .await?;
    appliances.assert_ok();
    let serials: Vec<String> = by("serial", &appliances.json["appliances"])
        .into_iter()
        .filter_map(|v| v["serial"].as_str().map(str::to_string))
        .collect();
    assert_eq!(
        serials,
        vec!["Q2XX-0001".to_string(), "Q2XX-0002".to_string()]
    );
    assert_eq!(appliances.json["total"], 2);
    assert_eq!(appliances.json["matching"], 2);
    Ok(())
}

/// Linking files an appliance under a device of the project; unlinking
/// forgets it, whatever the case of its id.
#[tokio::test]
async fn an_appliance_is_linked_to_a_device_and_unlinked() -> TestResult {
    let fx = Fixture::new()?;
    seed_network(&fx);
    let link = fx
        .post("/api/network-traffic/link-appliance")
        .by_owner()
        .json(json!({ "applianceId": "Q2XX-0001", "networkDeviceId": DEVICE_CORE.to_uppercase() }))
        .send()
        .await?;
    link.assert_ok();
    assert_eq!(
        link.json,
        json!({ "deviceSerial": "Q2XX-0001", "isRefiled": true })
    );
    assert_eq!(
        fx.store.list_linked_appliances(PROJECT).await?,
        [json!({ "applianceId": "Q2XX-0001", "networkDeviceId": DEVICE_CORE })]
    );
    let unlink = fx
        .post("/api/network-traffic/unlink-appliance")
        .by_owner()
        .json(json!({ "networkDeviceId": DEVICE_CORE }))
        .send()
        .await?;
    unlink.assert_ok();
    assert_eq!(
        unlink.json,
        json!({ "deviceSerial": "Q2XX-0001", "isRefiled": true })
    );
    assert!(fx.store.list_linked_appliances(PROJECT).await?.is_empty());

    for (route, body, message) in [
        ("link-appliance", json!({}), "networkDeviceId is required."),
        (
            "link-appliance",
            json!({ "deviceSerial": "Q2XX-0001" }),
            "networkDeviceId is required.",
        ),
        (
            "link-appliance",
            json!({ "deviceSerial": "Q2XX-0001", "networkDeviceId": "x" }),
            "Invalid networkDeviceId.",
        ),
        (
            "link-appliance",
            json!({ "deviceSerial": "  ", "networkDeviceId": DEVICE_CORE }),
            "deviceSerial is not a serial number",
        ),
        (
            "link-appliance",
            json!({ "deviceSerial": "bad serial!", "networkDeviceId": DEVICE_CORE }),
            "deviceSerial is not a serial number",
        ),
        (
            "unlink-appliance",
            json!({}),
            "networkDeviceId is required.",
        ),
        (
            "unlink-appliance",
            json!({ "networkDeviceId": "x" }),
            "Invalid networkDeviceId.",
        ),
    ] {
        fx.post(&format!("/api/network-traffic/{route}"))
            .by_owner()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
    }
    Ok(())
}

/// An appliance is linked only to a device of the caller's project: Node
/// reads the device by project and id first
/// (`NetworkControllerApplianceLink.findDevice`).
#[tokio::test]
async fn an_appliance_is_never_linked_to_another_projects_device() -> TestResult {
    let fx = Fixture::new()?;
    seed_network(&fx);
    for missing in [DEVICE_ELSEWHERE, "0d000000-0000-4000-8000-0000000000ff"] {
        fx.post("/api/network-traffic/link-appliance")
            .by_owner()
            .json(json!({ "applianceId": "Q2XX-0001", "networkDeviceId": missing }))
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "Network device not found");
    }
    assert!(fx.store.list_linked_appliances(PROJECT).await?.is_empty());
    Ok(())
}

// ---------------------------------------------------------------------------
// Network rules
// ---------------------------------------------------------------------------

/// The rule kinds, by route prefix, with the kind each run answers.
const RULE_KINDS: [(&str, &str); 3] = [
    ("network-site-assignment-rule", "site-assignment"),
    ("network-device-auto-import-rule", "auto-import"),
    ("network-device-label-rule", "label"),
];

/// A run evaluates the project's devices and returns the exact TypeScript
/// `RuleRunResult` contract for each rule kind (`#14429`).
#[tokio::test]
async fn a_rule_run_evaluates_the_projects_devices() -> TestResult {
    let fx = Fixture::new()?;
    seed_network(&fx);
    let site_reply = fx
        .post(&format!(
            "/api/network-site-assignment-rule/{}/run",
            RULE.to_uppercase()
        ))
        .by_owner()
        .json(json!({ "overwriteExisting": false }))
        .send()
        .await?;
    site_reply.assert_ok();
    assert_eq!(site_reply.json["devicesEvaluated"], 3);
    assert_eq!(site_reply.json["isTruncated"], false);

    let label_reply = fx
        .post(&format!(
            "/api/network-device-label-rule/{}/run",
            RULE.to_uppercase()
        ))
        .by_owner()
        .json(json!({}))
        .send()
        .await?;
    label_reply.assert_ok();
    assert_eq!(label_reply.json["devicesEvaluated"], 3);
    assert_eq!(label_reply.json["isTruncated"], false);

    for (body, dry_run) in [
        (json!({}), false),
        (json!({ "dryRun": null }), false),
        (json!({ "dryRun": true }), true),
        (json!({ "dryRun": false }), false),
    ] {
        let reply = fx
            .post(&format!(
                "/api/network-device-auto-import-rule/{}/run",
                RULE.to_uppercase()
            ))
            .by_owner()
            .json(body)
            .send()
            .await?;
        reply.assert_ok();
        assert_eq!(reply.json["hostsEvaluated"], 3);
        assert_eq!(reply.json["isDryRun"], dry_run);
    }
    Ok(())
}

/// An auto-import run reads its dry-run flag as Node's `readBooleanFlag`
/// does (`NetworkRuleRun.ts`): absent or null is no dry run, and anything
/// but a boolean is refused - never read as false, which would run for
/// real the import its caller asked to simulate.
#[tokio::test]
async fn an_auto_import_runs_dry_run_flag_must_be_a_boolean() -> TestResult {
    let fx = Fixture::new()?;
    seed_network(&fx);
    for flag in [json!("true"), json!(1), json!({})] {
        fx.post(&format!("/api/network-device-auto-import-rule/{RULE}/run"))
            .by_owner()
            .json(json!({ "dryRun": flag }))
            .send()
            .await?
            .assert_error(
                StatusCode::BAD_REQUEST,
                "dryRun must be a boolean (true or false).",
            );
    }
    for (prefix, _) in [RULE_KINDS[0], RULE_KINDS[2]] {
        let reply = fx
            .post(&format!("/api/{prefix}/{RULE}/run"))
            .by_owner()
            .json(json!({ "dryRun": "true" }))
            .send()
            .await?;
        reply.assert_ok();
        assert_eq!(reply.json["devicesEvaluated"], 3);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Inventory and hosts
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_inventory_overview_counts_hosts_devices_and_sites() -> TestResult {
    let fx = Fixture::new()?;
    seed_network(&fx);
    seed_hosts(&fx);
    let reply = fx
        .post("/api/inventory-item/overview")
        .by_member()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "counts": {
                "total": 8,
                "discovered": 0,
                "mirrored": 0,
                "manual": 0,
                "stale": 0,
            },
            "countsByType": {
                "Host": 2,
                "NetworkDevice": 3,
                "NetworkSite": 3,
            },
            "recentlyAdded": [],
            "projectId": PROJECT,
            "hosts": 2,
            "networkDevices": 3,
            "networkSites": 3,
        })
    );
    Ok(())
}

#[tokio::test]
async fn the_hosts_needing_attention_say_why() -> TestResult {
    let fx = Fixture::new()?;
    seed_hosts(&fx);
    let reply = fx
        .post("/api/host/needs-attention")
        .by_member()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "hosts": [{ "id": HOST_WEB, "hostname": "web-1", "reason": "Disk 95% full" }],
            "isTruncated": false,
        })
    );
    Ok(())
}

/// A host's cloud machine is the cloud resource it is, if any, under the key
/// the Dashboard reads (`CloudHostMachineJSON`; Postgres links them as Node
/// did, `cloud_host_links`); a host of another project is none of the
/// caller's, so it has none, as Node's `vmOfHost` answered.
#[tokio::test]
async fn a_hosts_cloud_machine_is_the_resource_it_is() -> TestResult {
    let fx = Fixture::new()?;
    seed_hosts(&fx);
    for (id, machine) in [
        (HOST_WEB, json!({ "cloudResourceId": VM })),
        (HOST_DB, Value::Null),
    ] {
        let reply = fx
            .post(&format!("/api/host/{}/cloud-machine", id.to_uppercase()))
            .by_member()
            .send()
            .await?;
        reply.assert_ok();
        assert_eq!(reply.json, json!({ "machine": machine }));
    }
    let reply = fx
        .post(&format!("/api/host/{HOST_ELSEWHERE}/cloud-machine"))
        .by_owner()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "machine": null }));
    Ok(())
}

/// Trying a host's collection again writes the host's row in Postgres
/// (`infra_inventory_pg`): a store without it holds no host to retry, and
/// says so rather than that it retried one.
#[tokio::test]
async fn a_hosts_collection_is_not_said_tried_again_without_its_row() -> TestResult {
    let fx = Fixture::new()?;
    seed_hosts(&fx);
    for route in ["try-collector-config-again", "retry-probe-collection"] {
        fx.post(&format!("/api/host/{HOST_DB}/{route}"))
            .by_owner()
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "Host not found.");
    }
    Ok(())
}

/// The host a cloud resource is: the project's host naming it, under the keys
/// the Dashboard reads (`CloudVmHostJSON`), or none.
#[tokio::test]
async fn the_host_of_a_cloud_resource_is_the_one_naming_it() -> TestResult {
    let fx = Fixture::new()?;
    seed_hosts(&fx);
    let reply = fx
        .post(&format!(
            "/api/host/of-cloud-resource/{}",
            VM.to_uppercase()
        ))
        .by_member()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "host": {
            "hostId": HOST_WEB,
            "name": "web-1",
            "hostIdentifier": "web-1",
        } })
    );
    let none = fx
        .post(&format!("/api/host/of-cloud-resource/{VM_ELSEWHERE}"))
        .by_member()
        .send()
        .await?;
    assert_eq!(none.json, json!({ "host": null }));
    Ok(())
}

#[tokio::test]
async fn a_host_log_sessions_lines_are_read_in_its_own_project() -> TestResult {
    let fx = Fixture::new()?;
    seed_hosts(&fx);
    let reply = fx
        .get(&format!("/api/host-log-session/{HOST_LOG}/lines"))
        .by_member()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "fileName": format!("web-1-logs-{}.log", &HOST_LOG[..8]),
            "content": "collector started\ndisk at 95%",
            "lineCount": 2,
            "isTruncated": false,
        })
    );
    fx.get(&format!("/api/host-log-session/{HOST_LOG_ELSEWHERE}/lines"))
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, "Host log session not found.");
    Ok(())
}

// ---------------------------------------------------------------------------
// Kubernetes
// ---------------------------------------------------------------------------

/// A cluster's views read its inventory in Postgres (`infra_inventory_pg`):
/// a store without it holds no cluster, and never answers a view with
/// nothing in it as if the cluster were empty.
#[tokio::test]
async fn the_kubernetes_views_find_no_cluster_without_its_row() -> TestResult {
    let fx = Fixture::new()?;
    let mut uris: Vec<(String, Value)> = K8S_CLUSTER_PARTS
        .iter()
        .map(|part| {
            let body = if *part == "part" {
                json!({ "kind": "Pod", "name": "web-1" })
            } else {
                json!({})
            };
            (
                format!("/api/kubernetes-resource/{part}/{}", CLUSTER.to_uppercase()),
                body,
            )
        })
        .collect();
    uris.push((
        format!("/api/kubernetes-resource/latest-pod-metrics-by-owner/{CLUSTER}/StatefulSet"),
        json!({}),
    ));
    for (uri, body) in uris {
        fx.post(&uri)
            .by_member()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "Kubernetes Cluster not found");
    }
    // What the request says wrong is refused before the cluster is looked for.
    fx.post(&format!(
        "/api/kubernetes-resource/latest-pod-metrics-by-owner/{CLUSTER}/Secret"
    ))
    .by_member()
    .send()
    .await?
    .assert_error(StatusCode::BAD_REQUEST, "Unsupported owner kind: Secret");
    fx.post(&format!("/api/kubernetes-resource/part/{CLUSTER}"))
        .by_member()
        .json(json!({ "kind": "Secret", "name": "token" }))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Unsupported kind");
    Ok(())
}

/// A cluster's AI access status is its agent's in the project; a cluster
/// with none is not connected and was never reset.
#[tokio::test]
async fn a_clusters_ai_access_status_is_its_agents() -> TestResult {
    let fx = Fixture::new()?;
    fx.store
        .insert_resource_ai_agent(agent("kubernetes-cluster", CLUSTER));
    let mut elsewhere = agent("kubernetes-cluster", OPENSTACK);
    elsewhere.project_id = OTHER_PROJECT.to_string();
    fx.store.insert_resource_ai_agent(elsewhere);
    for (cluster, online, access_method) in [
        (CLUSTER.to_uppercase(), true, "in_cluster"),
        (OPENSTACK.to_string(), false, "none"),
    ] {
        let reply = fx
            .post("/api/kubernetes-cluster/ai-access/status")
            .by_member()
            .json(json!({ "clusterId": cluster }))
            .send()
            .await?;
        reply.assert_ok();
        assert_eq!(reply.json["clusterId"], cluster.to_lowercase());
        assert_eq!(reply.json["accessMethod"], access_method);
        if online {
            assert_eq!(reply.json["aiAgent"]["isOnline"], true);
            assert_eq!(reply.json["aiAgent"]["connectionStatus"], "connected");
            assert_eq!(reply.json["runner"]["kind"], "ai_agent");
        } else {
            assert!(reply.json["aiAgent"].is_null());
            assert!(reply.json["runner"].is_null());
        }
        assert!(reply.json["gaps"].is_array());
        assert!(reply.json["evaluatedAt"].is_string());
    }
    let logs = fx
        .post("/api/kubernetes-cluster/ai-access/logs")
        .by_member()
        .json(json!({ "clusterId": CLUSTER }))
        .send()
        .await?;
    assert_eq!(
        logs.json,
        json!({
            "clusterId": CLUSTER,
            "investigations": [],
            "fixes": [],
            "commandCounts": { "investigation": 0, "remediation": 0 },
        })
    );
    let insights = fx
        .post("/api/kubernetes-cluster/ai-access/insights")
        .by_member()
        .json(json!({ "clusterId": CLUSTER }))
        .send()
        .await?;
    assert_eq!(insights.json["windowInDays"], 30);
    assert_eq!(insights.json["insights"], json!([]));
    assert_eq!(insights.json["problems"], json!([]));
    assert_eq!(insights.json["trend"].as_array().map(Vec::len), Some(30));
    Ok(())
}

/// A test runs commands through the resource's agent, as the cloud client
/// runs them - always for the caller's own project and always for a signed-in
/// human user (never an API key).
#[tokio::test]
async fn an_ai_access_test_is_run_in_the_callers_project() -> TestResult {
    let fx = Fixture::new()?;
    let cluster = fx
        .post("/api/kubernetes-cluster/ai-access/test")
        .by_owner()
        .json(json!({ "clusterId": CLUSTER.to_uppercase() }))
        .send()
        .await?;
    cluster.assert_ok();
    assert_eq!(cluster.json["ok"], true);
    assert_eq!(cluster.json["results"][0]["command"], "status-check");
    assert_eq!(cluster.json["results"][0]["succeeded"], true);
    assert_eq!(cluster.json["results"][0]["exitCode"], 0);
    assert_eq!(cluster.json["results"][0]["output"], "ok");
    assert_eq!(cluster.json["status"]["clusterId"], CLUSTER);

    let resource = fx
        .post("/api/resource-ai-access/test")
        .by_owner()
        .json(json!({ "resourceType": "Host", "resourceId": HOST_WEB }))
        .send()
        .await?;
    resource.assert_ok();
    assert_eq!(resource.json["ok"], true);
    assert_eq!(resource.json["results"][0]["command"], "status-check");
    assert_eq!(resource.json["results"][0]["succeeded"], true);
    assert_eq!(resource.json["status"]["resourceType"], "Host");
    assert_eq!(resource.json["status"]["resourceId"], HOST_WEB);
    Ok(())
}

#[tokio::test]
async fn the_cluster_ai_routes_need_the_clusters_id() -> TestResult {
    let fx = Fixture::new()?;
    for route in ["status", "test", "reset-agent", "logs", "insights"] {
        for body in [
            json!({}),
            json!({ "clusterId": 5 }),
            json!({ "clusterId": "x" }),
        ] {
            let uri = format!("/api/kubernetes-cluster/ai-access/{route}");
            let reply = fx.post(&uri).by_owner().json(body).send().await?;
            assert_refused(
                &reply,
                &uri,
                StatusCode::BAD_REQUEST,
                "clusterId is required.",
            );
        }
    }
    Ok(())
}

/// ALL 13 AI access routes take a signed-in human user, as Node's (`getLoggedInProps`
/// in `KubernetesClusterAiAccessAPI.ts` and `ResourceAiAccessAPI.ts`): an API key -
/// even a project owner's - is refused, and no agent changes.
#[tokio::test]
async fn ai_agents_are_reset_and_keyed_by_signed_in_users_only() -> TestResult {
    let fx = Fixture::new()?;
    fx.store
        .insert_resource_ai_agent(agent("kubernetes-cluster", CLUSTER));
    fx.store.insert_resource_ai_agent(agent("host", HOST_WEB));
    let resource = json!({ "resourceType": "Host", "resourceId": HOST_WEB });
    for (uri, body) in [
        (
            "/api/kubernetes-cluster/ai-access/status",
            json!({ "clusterId": CLUSTER }),
        ),
        (
            "/api/kubernetes-cluster/ai-access/test",
            json!({ "clusterId": CLUSTER }),
        ),
        (
            "/api/kubernetes-cluster/ai-access/reset-agent",
            json!({ "clusterId": CLUSTER }),
        ),
        (
            "/api/kubernetes-cluster/ai-access/logs",
            json!({ "clusterId": CLUSTER }),
        ),
        (
            "/api/kubernetes-cluster/ai-access/insights",
            json!({ "clusterId": CLUSTER }),
        ),
        ("/api/resource-ai-access/status", resource.clone()),
        ("/api/resource-ai-access/test", resource.clone()),
        ("/api/resource-ai-access/reset-agent", resource.clone()),
        ("/api/resource-ai-access/agent-key", resource.clone()),
        ("/api/resource-ai-access/organization", resource.clone()),
        (
            "/api/resource-ai-access/organization-agent-keys",
            resource.clone(),
        ),
        (
            "/api/resource-ai-access/organization-keys",
            resource.clone(),
        ),
        ("/api/resource-ai-access/logs", resource.clone()),
        ("/api/resource-ai-access/insights", resource.clone()),
    ] {
        let reply = fx.post(uri).with_api_key().json(body).send().await?;
        assert_refused(&reply, uri, StatusCode::UNPROCESSABLE_ENTITY, NO_ACCESS);
    }
    for (kind, id) in [("kubernetes-cluster", CLUSTER), ("host", HOST_WEB)] {
        let stored = fx
            .store
            .get_resource_ai_agent(PROJECT, kind, id)
            .await?
            .ok_or("the agent is gone")?;
        assert_eq!(
            (
                stored.connected,
                stored.agent_key_hash.as_deref(),
                stored.reset_count
            ),
            (true, Some("stored-hash"), 2),
            "{kind}"
        );
    }
    Ok(())
}

/// Resetting a cluster's agent forgets its key and disconnects it, and
/// counts the reset; it takes a project owner, admin, or EditAutoRemediationRule.
#[tokio::test]
async fn resetting_a_clusters_agent_forgets_its_key() -> TestResult {
    let fx = Fixture::new()?;
    fx.store
        .insert_resource_ai_agent(agent("kubernetes-cluster", CLUSTER));
    let reply = fx
        .post("/api/kubernetes-cluster/ai-access/reset-agent")
        .by_owner()
        .json(json!({ "clusterId": CLUSTER }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json["ok"], true);
    assert!(reply.json["message"].is_string());
    assert_eq!(reply.json["status"]["aiAgent"]["isOnline"], false);
    assert_eq!(
        reply.json["status"]["aiAgent"]["connectionStatus"],
        "disconnected"
    );
    let stored = fx
        .store
        .get_resource_ai_agent(PROJECT, "kubernetes-cluster", CLUSTER)
        .await?
        .ok_or("the agent is gone")?;
    assert_eq!(
        (
            stored.connected,
            stored.agent_key_hash,
            stored.agent_key_hint,
            stored.reset_count
        ),
        (false, None, None, 3)
    );
    fx.post("/api/kubernetes-cluster/ai-access/reset-agent")
        .by_member()
        .json(json!({ "clusterId": CLUSTER }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Only Project Owners, Project Admins, or roles with Edit Auto Remediation Rule can reset the Kubernetes AI agent.",
        );
    grant(&fx.resolver, MEMBER, PROJECT, &["ProjectAdmin"]);
    let admin = fx
        .post("/api/kubernetes-cluster/ai-access/reset-agent")
        .by_member()
        .json(json!({ "clusterId": CLUSTER }))
        .send()
        .await?;
    admin.assert_ok();
    assert_eq!(admin.json["ok"], true);
    Ok(())
}

/// A cluster with no Kubernetes AI agent in the project has nothing to
/// reset, as Node's (`KubernetesClusterAiAccessAPI.ts`): refused, and no
/// agent is made up for it - another project's agent for the same id
/// included.
#[tokio::test]
async fn a_cluster_without_an_agent_has_nothing_to_reset() -> TestResult {
    let fx = Fixture::new()?;
    let mut elsewhere = agent("kubernetes-cluster", CLUSTER);
    elsewhere.project_id = OTHER_PROJECT.to_string();
    fx.store.insert_resource_ai_agent(elsewhere);
    fx.post("/api/kubernetes-cluster/ai-access/reset-agent")
        .by_owner()
        .json(json!({ "clusterId": CLUSTER }))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "This cluster has no Kubernetes AI agent to reset.",
        );
    assert!(fx
        .store
        .get_resource_ai_agent(PROJECT, "kubernetes-cluster", CLUSTER)
        .await?
        .is_none());
    let other = fx
        .store
        .get_resource_ai_agent(OTHER_PROJECT, "kubernetes-cluster", CLUSTER)
        .await?
        .ok_or("the other agent is gone")?;
    assert_eq!((other.connected, other.reset_count), (true, 2));
    Ok(())
}

// ---------------------------------------------------------------------------
// OpenStack
// ---------------------------------------------------------------------------

#[tokio::test]
async fn every_openstack_view_returns_empty_shape_in_memory_and_refuses_writes() -> TestResult {
    let fx = Fixture::new()?;
    for action in OPENSTACK_CLOUD_ACTIONS {
        let reply = fx
            .post(&format!(
                "/api/openstack-resource/{action}/{}",
                OPENSTACK.to_uppercase()
            ))
            .by_owner()
            .send()
            .await?;
        if *action == "storage-pool-ceph-confirm" {
            reply.assert_error(
                StatusCode::BAD_REQUEST,
                "OpenStack inventory updates require PostgreSQL storage.",
            );
        } else {
            assert_eq!(
                reply.status,
                StatusCode::OK,
                "action={action}: {}",
                reply.json
            );
        }
    }
    for action in OPENSTACK_RESOURCE_ACTIONS {
        let reply = fx
            .post(&format!("/api/openstack-resource/{action}/{PLACED}"))
            .by_owner()
            .send()
            .await?;
        assert_eq!(
            reply.status,
            StatusCode::OK,
            "action={action}: {}",
            reply.json
        );
    }
    for action in OPENSTACK_NOTICE_CLOUD_ACTIONS {
        let reply = fx
            .post(&format!(
                "/api/openstack-project-notice/{action}/{OPENSTACK}"
            ))
            .by_owner()
            .send()
            .await?;
        if action.starts_with("make-") {
            reply.assert_error(
                StatusCode::BAD_REQUEST,
                "OpenStack notice writes require PostgreSQL storage.",
            );
        } else {
            assert_eq!(
                reply.status,
                StatusCode::OK,
                "action={action}: {}",
                reply.json
            );
        }
    }
    Ok(())
}

/// A project notice requires previewing to get a previewToken before turn-on,
/// and works in its own project only; another project's notice is not found.
#[tokio::test]
async fn an_openstack_notice_is_previewed_and_turned_on_and_off() -> TestResult {
    let fx = Fixture::new()?;
    seed_notices(&fx);
    let notice_uri =
        |action: &str, id: &str| format!("/api/openstack-project-notice/{action}/{id}");

    // Turn-on without previewToken is refused.
    fx.post(&notice_uri("turn-on", NOTICE))
        .by_owner()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "See who this tells first: open its preview again, and turn it on from there.",
        );

    // Preview returns previewToken + example { subject, markdown }.
    let preview_reply = fx
        .post(&notice_uri("preview", NOTICE))
        .by_owner()
        .send()
        .await?;
    preview_reply.assert_ok();
    let token = preview_reply.json["previewToken"]
        .as_str()
        .ok_or("missing previewToken")?
        .to_string();
    assert!(preview_reply.json["example"]["subject"].is_string());
    assert!(preview_reply.json["example"]["markdown"].is_string());

    // Turn-on with matching previewToken succeeds.
    fx.post(&notice_uri("turn-on", &NOTICE.to_uppercase()))
        .by_owner()
        .json(json!({ "previewToken": token }))
        .send()
        .await?
        .assert_ok();
    let stored = fx
        .store
        .get_openstack_notice(PROJECT, NOTICE)
        .await?
        .ok_or("the notice is gone")?;
    assert!(stored.enabled);

    // Turn-off succeeds.
    fx.post(&notice_uri("turn-off", NOTICE))
        .by_owner()
        .send()
        .await?
        .assert_ok();
    let stored = fx
        .store
        .get_openstack_notice(PROJECT, NOTICE)
        .await?
        .ok_or("the notice is gone")?;
    assert!(!stored.enabled);

    for action in ["preview", "turn-on", "turn-off"] {
        fx.post(&notice_uri(action, NOTICE_ELSEWHERE))
            .by_owner()
            .json(json!({ "previewToken": "unused" }))
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "OpenStack project notice not found.");
    }
    let elsewhere = fx
        .store
        .get_openstack_notice(OTHER_PROJECT, NOTICE_ELSEWHERE)
        .await?
        .ok_or("the other notice is gone")?;
    assert!(!elsewhere.enabled);
    Ok(())
}

// ---------------------------------------------------------------------------
// Hypervisors, storage and IoT
// ---------------------------------------------------------------------------

/// The storage array summary counts the array's inventory; the other
/// platforms' read their record and inventory in Postgres
/// (`infra_inventory_pg`), so a store without it holds no such record.
#[tokio::test]
async fn the_inventory_summaries_find_no_record_without_its_row() -> TestResult {
    let fx = Fixture::new()?;
    for (prefix, not_found) in [
        ("docker-swarm-resource", "Docker Swarm Cluster not found"),
        ("proxmox-resource", "Proxmox Cluster not found"),
        ("vmware-resource", "vCenter not found"),
        ("ceph-resource", "Ceph Cluster not found"),
        (
            "xcp-ng-resource",
            "No XCP-ng pool with this ID is in this project. Check the ID, and that you can see the pool.",
        ),
        ("iot-device", "IoT Fleet not found"),
    ] {
        fx.post(&format!(
            "/api/{prefix}/inventory-summary/{}",
            SCOPE.to_uppercase()
        ))
        .by_member()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, not_found);
    }
    let reply = fx
        .post(&format!(
            "/api/storage-array-resource/inventory-summary/{SCOPE}"
        ))
        .by_member()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "countsByKind": {},
            "volumeCount": 0,
            "hostCount": 0,
            "podCount": 0,
            "hardwareCount": 0,
            "driveCount": 0,
            "controllerCount": 0,
            "networkInterfaceCount": 0,
            "directoryCount": 0,
            "fileSystemCount": 0,
            "bucketCount": 0,
            "unhealthyHardwareCount": 0,
            "projectId": PROJECT,
            "kind": "storage-array",
            "scopeId": SCOPE,
            "totalResources": 0,
        })
    );
    Ok(())
}

/// Removing a Proxmox node deletes its row in Postgres (`infra_inventory_pg`):
/// a store without it holds no cluster the caller may edit, and never says a
/// node was removed.
#[tokio::test]
async fn a_proxmox_node_is_not_said_removed_without_its_cluster() -> TestResult {
    let fx = Fixture::new()?;
    fx.post(&format!("/api/proxmox-resource/remove-node/{SCOPE}"))
        .by_owner()
        .json(json!({ "nodeName": "pve-2" }))
        .send()
        .await?
        .assert_error(
            StatusCode::NOT_FOUND,
            "Proxmox Cluster not found, or you do not have permission to edit it. Removing a node needs permission to edit its cluster.",
        );
    for (body, message) in [
        (json!({}), "Node name is required"),
        (json!({ "nodeName": "  " }), "Node name is required"),
        (json!({ "nodeName": 3 }), "Node name is required"),
        (
            json!({ "nodeName": "pve/2" }),
            "Node name must not contain a slash",
        ),
    ] {
        fx.post(&format!("/api/proxmox-resource/remove-node/{SCOPE}"))
            .by_owner()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Cloud resources and connections
// ---------------------------------------------------------------------------

/// App Platforms' strip and an App Service app's activity are read from
/// Postgres (`app_platforms_pg`): a store without it never answers them
/// empty, and the role setup offers an access key on a server that reaches no
/// cloud.
#[tokio::test]
async fn the_cloud_views_say_what_a_store_without_postgres_cannot_read() -> TestResult {
    let fx = Fixture::new()?;
    fx.post("/api/cloud-resource/app-platforms-summary")
        .by_member()
        .send()
        .await?
        .assert_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "App Platforms' environments, apps and instances are kept in the database, which this server is not connected to.",
        );
    fx.get(&format!(
        "/api/cloud-connection/app-service-site/{}/activity",
        VM.to_uppercase()
    ))
    .by_member()
    .send()
    .await?
    .assert_error(
        StatusCode::BAD_REQUEST,
        "This cloud resource was not found in the project.",
    );
    let role = fx
        .get("/api/cloud-connection/aws-role-setup")
        .by_owner()
        .send()
        .await?;
    role.assert_ok();
    // A server that reaches no cloud has no AWS identity to offer: an access key it is.
    assert_eq!(
        role.json,
        json!({
            "isAvailable": false,
            "externalId": ou_domain_core::cloud_savings::aws::external_id_for_project(PROJECT),
        })
    );
    Ok(())
}

/// A test answers what the cloud client says of the account given.
#[tokio::test]
async fn a_cloud_connection_test_answers_what_the_client_reads() -> TestResult {
    let fx = Fixture::new()?;
    for (body, provider) in [(json!({}), "aws"), (json!({ "provider": "gcp" }), "gcp")] {
        let reply = fx
            .post("/api/cloud-connection/test")
            .by_owner()
            .json(body)
            .send()
            .await?;
        reply.assert_ok();
        assert_eq!(
            reply.json,
            json!({ "ok": true, "provider": provider, "accountVerified": true })
        );
    }
    Ok(())
}

#[tokio::test]
async fn reading_a_cloud_connection_now_syncs_the_projects_own() -> TestResult {
    let fx = Fixture::new()?;
    seed_clouds(&fx);
    let reply = fx
        .post(&format!(
            "/api/cloud-connection/{}/read-now",
            CLOUD.to_uppercase()
        ))
        .by_owner()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "projectId": PROJECT, "connectionId": CLOUD, "resourcesSynced": 12 })
    );
    fx.post(&format!("/api/cloud-connection/{CLOUD_ELSEWHERE}/read-now"))
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, "Cloud connection not found.");
    Ok(())
}

/// Stream keys are generated and rotated for AWS and GCP connections only (`#14158`):
/// only the SHA-256 hash is persisted, rotating keeps the previous key working for 24h,
/// GCP derives `pushServiceAccount` from `config.keyProjectId`, Azure refuses stream keys,
/// and another project's connection is not found.
#[tokio::test]
async fn stream_keys_are_issued_and_rotated_for_aws_and_gcp_only() -> TestResult {
    const GCP: &str = "44000000-0000-4000-8000-000000000002";
    const GCP_NO_PROJECT: &str = "44000000-0000-4000-8000-000000000004";
    const AZURE: &str = "44000000-0000-4000-8000-000000000003";
    let fx = Fixture::new()?;
    seed_clouds(&fx);
    fx.store.insert_cloud_connection(CloudConnectionRecord {
        id: GCP.to_string(),
        project_id: PROJECT.to_string(),
        provider: "gcp".to_string(),
        config: Some(json!({ "keyProjectId": "acme-prod-123" })),
        ..Default::default()
    });
    fx.store.insert_cloud_connection(CloudConnectionRecord {
        id: GCP_NO_PROJECT.to_string(),
        project_id: PROJECT.to_string(),
        provider: "gcp".to_string(),
        ..Default::default()
    });
    fx.store.insert_cloud_connection(CloudConnectionRecord {
        id: AZURE.to_string(),
        project_id: PROJECT.to_string(),
        provider: "azure".to_string(),
        ..Default::default()
    });

    // AWS: first key issued -> no previousKeyWorksUntil, hash stored (never plaintext).
    let first = fx
        .post(&format!("/api/cloud-connection/{CLOUD}/stream-key"))
        .by_owner()
        .send()
        .await?;
    first.assert_ok();
    assert_eq!(
        first
            .headers
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let key1 = first.json["streamKey"].as_str().ok_or("no streamKey")?;
    assert!(key1.starts_with(&format!("oucs_{CLOUD}_")));
    assert_eq!(first.json["previousKeyWorksUntil"], Value::Null);
    assert_eq!(first.json["pushServiceAccount"], Value::Null);
    let stored1 = fx
        .store
        .get_cloud_connection(PROJECT, CLOUD)
        .await?
        .ok_or("missing aws")?;
    assert!(stored1.is_streaming);
    assert_eq!(
        stored1.stream_key_hash.as_deref(),
        Some(ou_domain_core::cloud_parity::sha256_hex(key1).as_str())
    );

    // AWS rotation: second key sets 24h previousKeyWorksUntil.
    let second = fx
        .post(&format!("/api/cloud-connection/{CLOUD}/stream-key"))
        .by_owner()
        .send()
        .await?;
    second.assert_ok();
    assert!(second.json["previousKeyWorksUntil"].is_string());

    // GCP with keyProjectId returns derived pushServiceAccount.
    let gcp_reply = fx
        .post(&format!("/api/cloud-connection/{GCP}/stream-key"))
        .by_owner()
        .send()
        .await?;
    gcp_reply.assert_ok();
    assert_eq!(
        gcp_reply.json["pushServiceAccount"],
        "oneuptime-push-44000000@acme-prod-123.iam.gserviceaccount.com"
    );

    // GCP without keyProjectId, Azure, and other project's connection are refused.
    for (id, status, message) in [
        (
            GCP_NO_PROJECT,
            StatusCode::BAD_REQUEST,
            "This connection does not say which project its service account is from. Save the connection again with its key to stream.",
        ),
        (
            AZURE,
            StatusCode::BAD_REQUEST,
            "Only AWS, Azure and Google Cloud connections stream, and only AWS and Google Cloud with a stream key.",
        ),
        (
            CLOUD_ELSEWHERE,
            StatusCode::NOT_FOUND,
            "Cloud connection not found.",
        ),
    ] {
        fx.post(&format!("/api/cloud-connection/{id}/stream-key"))
            .by_owner()
            .send()
            .await?
            .assert_error(status, message);
    }
    Ok(())
}

#[tokio::test]
async fn streaming_is_turned_on_and_off_on_the_projects_own_connection() -> TestResult {
    const AZURE: &str = "44000000-0000-4000-8000-000000000003";
    const SUB_ID: &str = "77000000-0000-4000-8000-000000000001";
    let fx = Fixture::new()?;
    seed_clouds(&fx);
    fx.store.insert_cloud_connection(CloudConnectionRecord {
        id: AZURE.to_string(),
        project_id: PROJECT.to_string(),
        provider: "azure".to_string(),
        stream_state: Some(json!({ "hostSubscriptionId": SUB_ID, "offsets": { "hub/0": "10" } })),
        ..Default::default()
    });

    // start-streaming is Azure-only and requires a UUID hostSubscriptionId.
    fx.post(&format!("/api/cloud-connection/{CLOUD}/start-streaming"))
        .by_owner()
        .json(json!({ "hostSubscriptionId": SUB_ID }))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Only Azure connections are read from their event hubs.",
        );
    fx.post(&format!("/api/cloud-connection/{AZURE}/start-streaming"))
        .by_owner()
        .json(json!({ "hostSubscriptionId": "not-a-uuid" }))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Give the subscription the event hubs are in, as its ID.",
        );

    let start = fx
        .post(&format!("/api/cloud-connection/{AZURE}/start-streaming"))
        .by_owner()
        .json(json!({ "hostSubscriptionId": SUB_ID }))
        .send()
        .await?;
    start.assert_ok();
    assert!(start.json["startedAt"].is_string());
    let stored = fx
        .store
        .get_cloud_connection(PROJECT, AZURE)
        .await?
        .ok_or("missing azure")?;
    assert!(stored.is_streaming);
    assert_eq!(
        stored.stream_state,
        Some(json!({ "hostSubscriptionId": SUB_ID, "offsets": { "hub/0": "10" } }))
    );

    // stop-streaming clears keys/createdAt while keeping Azure streamState intact.
    let stop = fx
        .post(&format!("/api/cloud-connection/{AZURE}/stop-streaming"))
        .by_owner()
        .send()
        .await?;
    stop.assert_ok();
    assert_eq!(stop.json, json!({ "stopped": true }));
    let stopped = fx
        .store
        .get_cloud_connection(PROJECT, AZURE)
        .await?
        .ok_or("missing azure")?;
    assert!(!stopped.is_streaming);
    assert!(stopped.stream_state.is_some());

    for action in ["start-streaming", "stop-streaming"] {
        fx.post(&format!("/api/cloud-connection/{CLOUD_ELSEWHERE}/{action}"))
            .by_owner()
            .json(json!({ "hostSubscriptionId": SUB_ID }))
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "Cloud connection not found.");
    }
    Ok(())
}

/// A resource's added metrics enforce Node's full `CloudAddedMetric` schema,
/// `canEdit`, type-wide promotion, `keep-for`, and `remove`, isolated by project (`#14159`).
#[tokio::test]
async fn a_cloud_resources_metrics_are_added_once_and_removed() -> TestResult {
    let fx = Fixture::new()?;
    fx.store
        .set_cloud_resource_metrics(PROJECT, VM, Vec::new())
        .await?;
    fx.store
        .set_cloud_resource_metrics(OTHER_PROJECT, VM_ELSEWHERE, vec!["DiskReadOps".to_string()])
        .await?;
    let metrics_uri =
        |action: &str| format!("/api/cloud-connection/resource-metrics/{VM}/{action}");

    // Member can read published listing (`canEdit: false`), owner gets `canEdit: true`.
    let published_member = fx
        .post(&metrics_uri("published"))
        .by_member()
        .send()
        .await?;
    published_member.assert_ok();
    assert_eq!(published_member.json["canEdit"], false);
    assert_eq!(published_member.json["addedForResource"], 0);

    let published_owner = fx.post(&metrics_uri("published")).by_owner().send().await?;
    published_owner.assert_ok();
    assert_eq!(published_owner.json["canEdit"], true);

    // Add resource-scoped CPUUtilization.
    let added1 = fx
        .post(&metrics_uri("add"))
        .by_owner()
        .json(json!({ "name": "CPUUtilization", "scope": "resource", "namespace": "AWS/EC2" }))
        .send()
        .await?;
    added1.assert_ok();
    let cpu_key = added1.json["added"]["key"]
        .as_str()
        .ok_or("no key")?
        .to_string();
    assert_eq!(
        cpu_key,
        format!("resource|aws::ec2::instance|{VM}|aws/ec2|cpuutilization")
    );
    assert_eq!(
        added1.json["addedMetrics"].as_array().map(Vec::len),
        Some(1)
    );

    // Duplicate resource-scoped addition is refused.
    fx.post(&metrics_uri("add"))
        .by_owner()
        .json(json!({ "name": "CPUUtilization", "scope": "resource", "namespace": "AWS/EC2" }))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Its cloud connection already reads this metric for this resource.",
        );

    // Type-wide addition promotes & replaces the resource-scoped entry.
    let added_type = fx
        .post(&metrics_uri("add"))
        .by_owner()
        .json(json!({ "name": "CPUUtilization", "scope": "type", "namespace": "AWS/EC2" }))
        .send()
        .await?;
    added_type.assert_ok();
    let type_key = added_type.json["added"]["key"]
        .as_str()
        .ok_or("no type key")?
        .to_string();
    assert_eq!(type_key, "type|aws::ec2::instance||aws/ec2|cpuutilization");
    assert_eq!(
        added_type.json["addedMetrics"].as_array().map(Vec::len),
        Some(1)
    );

    // keep-for converts type-wide back to resource-scoped for VM alone.
    let kept = fx
        .post(&metrics_uri("keep-for"))
        .by_owner()
        .json(json!({ "key": type_key, "cloudResourceIds": [VM] }))
        .send()
        .await?;
    kept.assert_ok();
    assert_eq!(kept.json["addedMetrics"][0]["scope"], "resource");
    assert_eq!(kept.json["addedMetrics"][0]["key"], cpu_key);

    // Remove by key.
    let removed = fx
        .post(&metrics_uri("remove"))
        .by_owner()
        .json(json!({ "key": cpu_key }))
        .send()
        .await?;
    removed.assert_ok();
    assert_eq!(removed.json["addedMetrics"], json!([]));

    // Collection returns `{ collection: null }`; readers & unreported succeed.
    let collection = fx
        .post(&metrics_uri("collection"))
        .by_owner()
        .send()
        .await?;
    collection.assert_ok();
    assert_eq!(collection.json, json!({ "collection": Value::Null }));

    assert_eq!(
        fx.store
            .get_cloud_resource_metrics(OTHER_PROJECT, VM_ELSEWHERE)
            .await?,
        ["DiskReadOps"]
    );

    for (action, body, message) in [
        ("add", json!({}), "Name the metric to add."),
        ("add", json!({ "name": " " }), "Name the metric to add."),
        (
            "add",
            json!({ "name": "CPUUtilization" }),
            "Say whether to read the metric for this resource or for every resource of its type.",
        ),
        ("remove", json!({}), "Say which added metric to remove."),
        ("keep-for", json!({}), "Say which added metric to keep."),
        (
            "keep-for",
            json!({ "key": "x" }),
            "Say which resources to keep the metric for.",
        ),
    ] {
        fx.post(&metrics_uri(action))
            .by_owner()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Resource AI access
// ---------------------------------------------------------------------------

/// A resource's AI access status is its agent's in the project; the type is
/// read in any case.
#[tokio::test]
async fn a_resources_ai_access_status_is_its_agents() -> TestResult {
    let fx = Fixture::new()?;
    fx.store.insert_resource_ai_agent(agent("Host", HOST_WEB));
    for (body, id, has_agent) in [
        (
            json!({ "resourceType": " Host ", "resourceId": HOST_WEB.to_uppercase() }),
            HOST_WEB,
            true,
        ),
        (
            json!({ "resourceType": "Host", "resourceId": HOST_DB }),
            HOST_DB,
            false,
        ),
    ] {
        let reply = fx
            .post("/api/resource-ai-access/status")
            .by_member()
            .json(body)
            .send()
            .await?;
        reply.assert_ok();
        assert_eq!(reply.json["resourceType"], "Host");
        assert_eq!(reply.json["resourceId"], id);
        if has_agent {
            assert_eq!(reply.json["agent"]["isOnline"], true);
            assert_eq!(reply.json["agent"]["connectionStatus"], "connected");
        } else {
            assert!(reply.json["agent"].is_null());
        }
        assert!(reply.json["gaps"].is_array());
    }
    let body = json!({ "resourceType": "Host", "resourceId": HOST_WEB });
    let org = fx
        .post("/api/resource-ai-access/organization")
        .by_member()
        .json(body.clone())
        .send()
        .await?;
    org.assert_ok();
    assert_eq!(
        org.json,
        json!({
            "isOrganization": false,
            "managementAccountId": Value::Null,
            "accounts": [],
            "isTruncated": false,
        })
    );
    let logs = fx
        .post("/api/resource-ai-access/logs")
        .by_member()
        .json(body.clone())
        .send()
        .await?;
    logs.assert_ok();
    assert_eq!(
        logs.json,
        json!({
            "resourceType": "Host",
            "resourceId": HOST_WEB,
            "investigations": [],
            "fixes": [],
            "commandCounts": { "investigation": 0, "remediation": 0 },
        })
    );
    let insights = fx
        .post("/api/resource-ai-access/insights")
        .by_member()
        .json(body)
        .send()
        .await?;
    insights.assert_ok();
    assert_eq!(insights.json["windowInDays"], 30);
    assert_eq!(insights.json["insights"], json!([]));
    assert_eq!(insights.json["trend"].as_array().map(Vec::len), Some(30));
    Ok(())
}

#[tokio::test]
async fn the_resource_ai_routes_need_the_resources_type_and_id() -> TestResult {
    let fx = Fixture::new()?;
    let bad_type_msg = "resourceType is required and must be one of DockerHost, PodmanHost, DockerSwarmCluster, ProxmoxCluster, VMwareVCenter, CephCluster, DatabaseServer, Host, AwsAccount, AzureSubscription, GoogleCloudProject, OpenStackCloud, XcpNgPool.";
    for route in [
        "status",
        "test",
        "reset-agent",
        "agent-key",
        "organization",
        "organization-agent-keys",
        "organization-keys",
        "logs",
        "insights",
    ] {
        for (body, message) in [
            (json!({}), bad_type_msg),
            (json!({ "resourceType": " " }), bad_type_msg),
            (json!({ "resourceType": "Host" }), "resourceId is required."),
            (
                json!({ "resourceType": "Host", "resourceId": "x" }),
                "resourceId is required.",
            ),
        ] {
            let uri = format!("/api/resource-ai-access/{route}");
            let reply = fx.post(&uri).by_owner().json(body).send().await?;
            assert_refused(&reply, &uri, StatusCode::BAD_REQUEST, message);
        }
    }
    Ok(())
}

/// Resetting a resource's agent forgets its key and disconnects it, and
/// counts the reset; it takes a project owner, admin, or EditAutoRemediationRule.
#[tokio::test]
async fn resetting_a_resources_agent_forgets_its_key() -> TestResult {
    let fx = Fixture::new()?;
    fx.store.insert_resource_ai_agent(agent("Host", HOST_WEB));
    for (id, resets) in [(HOST_WEB, 3), (HOST_DB, 1)] {
        let reply = fx
            .post("/api/resource-ai-access/reset-agent")
            .by_owner()
            .json(json!({ "resourceType": "Host", "resourceId": id }))
            .send()
            .await?;
        reply.assert_ok();
        assert_eq!(reply.json["ok"], true);
        assert!(reply.json["message"].is_string());
        assert_eq!(
            reply.json["status"]["agent"]["connectionStatus"],
            "disconnected"
        );
        let stored = fx
            .store
            .get_resource_ai_agent(PROJECT, "Host", id)
            .await?
            .ok_or("no agent")?;
        assert_eq!(
            (
                stored.connected,
                stored.agent_key_hash,
                stored.agent_key_hint,
                stored.reset_count
            ),
            (false, None, None, resets)
        );
    }
    fx.post("/api/resource-ai-access/reset-agent")
        .by_member()
        .json(json!({ "resourceType": "Host", "resourceId": HOST_WEB }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Only Project Owners, Project Admins, or roles with Edit Auto Remediation Rule can reset the Host AI agent.",
        );
    Ok(())
}

/// Issuing an AI agent key requires PostgreSQL backing; a Project Owner or Admin is
/// told so in memory, while non-admins are refused first.
#[tokio::test]
async fn an_agent_key_is_not_served_yet() -> TestResult {
    let fx = Fixture::new()?;
    fx.store
        .insert_resource_ai_agent(agent("AwsAccount", AWS_ACCOUNT_WITH_AGENT));
    for id in [AWS_ACCOUNT, AWS_ACCOUNT_WITH_AGENT] {
        fx.post("/api/resource-ai-access/agent-key")
            .by_owner()
            .json(json!({ "resourceType": "AwsAccount", "resourceId": id }))
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, AGENT_KEY_NOT_SERVED);
    }
    assert!(fx
        .store
        .get_resource_ai_agent(PROJECT, "AwsAccount", AWS_ACCOUNT)
        .await?
        .is_none());
    let kept = fx
        .store
        .get_resource_ai_agent(PROJECT, "AwsAccount", AWS_ACCOUNT_WITH_AGENT)
        .await?
        .ok_or("no agent")?;
    assert_eq!(
        (
            kept.agent_key_hash.as_deref(),
            kept.agent_key_hint.as_deref(),
            kept.connected,
            kept.reset_count
        ),
        (Some("stored-hash"), Some("9f3c"), true, 2)
    );
    fx.post("/api/resource-ai-access/agent-key")
        .by_member()
        .json(json!({ "resourceType": "AwsAccount", "resourceId": AWS_ACCOUNT }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Only Project Owners, Project Admins, or roles with Edit Auto Remediation Rule can issue a Cloud AI agent key.",
        );
    Ok(())
}

/// Organization agent keys require persistent CloudAccount backing (PG);
/// without it, owners/admins get an explicit refusal instead of an unpersisted
/// phantom key, while non-admins are refused first.
#[tokio::test]
async fn organization_agent_keys_are_handed_out_fresh() -> TestResult {
    let fx = Fixture::new()?;
    for route in ["organization-agent-keys", "organization-keys"] {
        let uri = format!("/api/resource-ai-access/{route}");
        fx.post(&uri)
            .by_owner()
            .json(json!({ "resourceType": "AwsAccount", "resourceId": AWS_ACCOUNT }))
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, AGENT_KEY_NOT_SERVED);
        fx.post(&uri)
            .by_member()
            .json(json!({ "resourceType": "AwsAccount", "resourceId": AWS_ACCOUNT }))
            .send()
            .await?
            .assert_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Only Project Owners, Project Admins, or roles with Edit Auto Remediation Rule can generate organization AI agent keys.",
            );
    }
    assert!(fx
        .store
        .get_resource_ai_agent(PROJECT, "AwsAccount", AWS_ACCOUNT)
        .await?
        .is_none());
    Ok(())
}

// ---------------------------------------------------------------------------
// Each model's permissions (Node's ORM permission layer, #13886)
// ---------------------------------------------------------------------------

// Node's words, from running its permission checks for the same callers.
const UPDATE_SCANS_REFUSED: &str = "You do not have permission to update network device discovery scans. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Settings Admin, Settings Member, Edit Network Device Discovery Scan, Network Admin, Network Member.";
const READ_CLOUD_RESOURCES_REFUSED: &str = "You do not have permission to read cloud resources. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Settings Admin, Settings Member, Settings Viewer, Read Cloud Resource, Cloud Admin, Cloud Member, Cloud Viewer, App Platform Admin, App Platform Member, App Platform Viewer.";
const SEE_IMPORTS_REFUSED: &str =
    "You may not see this project's discovery scans, so you cannot see their imports.";
const CREATE_DEVICES_REFUSED: &str = "You may not create network devices in this project, so you cannot import them. Ask a Project Owner or Project Admin.";
const READ_DEVICES_REFUSED: &str =
    "You may not read this project's network devices, so you cannot give them monitors.";
const CREATE_MONITORS_REFUSED: &str = "You may not create monitors in this project, so the import cannot give each device a monitor. Import them without monitors, or ask a Project Owner or Project Admin.";
const SEE_DISCOVERED_REFUSED: &str = "You may not see this project's discovered devices.";
const OPERATE_CLOUD_REFUSED: &str =
    "Project Owners and Project Admins can connect, test and read cloud accounts.";
const OPERATE_CONTROLLERS_REFUSED: &str =
    "Project Owners and Project Admins can connect, test and read Meraki organizations.";
const CHANGE_CLOUD_READS_REFUSED: &str =
    "Project Owners and Project Admins can change what a cloud connection reads.";
const APPLY_NAMING_REFUSED: &str = "You do not have permission to apply the naming rules. Missing permission: Edit Network Device Naming Rule, for all resources in the project.";
const RENAME_DEVICES_REFUSED: &str = "You do not have permission to rename every network device in this project, which applying the naming rules does. Missing permission: Edit Network Device, for all resources in the project.";

/// The routes that act as the person who asks refuse any project API key,
/// a Viewer's as well as an owner's, as somebody outside the project.
#[tokio::test]
async fn a_route_that_acts_as_a_person_refuses_every_project_key() -> TestResult {
    let fx = Fixture::new()?;
    seed_everything(&fx).await?;
    for route in every_route()
        .into_iter()
        .filter(|route| is_for_persons(&route.uri))
    {
        for call in [
            route.call(&fx).with_api_key(),
            route.call(&fx).with_viewer_api_key(),
        ] {
            let reply = call.send().await?;
            assert_refused(
                &reply,
                &route.uri,
                StatusCode::UNPROCESSABLE_ENTITY,
                NO_ACCESS,
            );
        }
    }
    Ok(())
}

/// Every route asks what its caller may do to what it reads or changes: a member whose teams may
/// read status pages and nothing else is refused by each of them.
#[tokio::test]
async fn every_route_asks_what_its_caller_may_do() -> TestResult {
    let fx = Fixture::new()?;
    seed_everything(&fx).await?;
    fx.make_member(&["ReadProjectStatusPage"]);
    let mut answered = Vec::new();
    for route in every_route()
        .into_iter()
        .filter(|route| !reads_postgres_inventory(&route.uri))
    {
        let reply = route.call(&fx).by_member().send().await?;
        if reply.status != StatusCode::UNPROCESSABLE_ENTITY {
            answered.push(format!("{} {}: {}", route.uri, reply.status, reply.json));
        }
    }
    assert!(answered.is_empty(), "{answered:#?}");
    Ok(())
}

/// Running a network rule over every device takes what it does to them: a Viewer, and a member
/// who may change devices and not the rules, may not run one.
#[tokio::test]
async fn running_a_network_rule_takes_changing_the_rules_and_the_devices() -> TestResult {
    let fx = Fixture::new()?;
    seed_everything(&fx).await?;
    for (rule, kind, may_change_the_rules) in [
        (
            "network-site-assignment-rule",
            "site assignment rules",
            "EditNetworkSiteAssignmentRule",
        ),
        (
            "network-device-label-rule",
            "network device label rules",
            "EditNetworkDeviceLabelRule",
        ),
        (
            "network-device-auto-import-rule",
            "auto-import rules",
            "EditNetworkDeviceAutoImportRule",
        ),
    ] {
        let uri = format!("/api/{rule}/{RULE}/run");
        let run = || {
            fx.post(&uri)
                .by_member()
                .json(json!({ "dryRun": true }))
                .send()
        };
        for permissions in [
            &["Viewer"][..],
            &["EditNetworkDevice", "CreateNetworkDevice"],
        ] {
            fx.make_member(permissions);
            let reply = run().await?;
            let refusal = reply.json["message"].as_str().unwrap_or_default();
            assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
            assert!(
                refusal.starts_with(&format!("You do not have permission to run {kind}.")),
                "{refusal}"
            );
        }
        fx.make_member(&[may_change_the_rules]);
        let reply = run().await?;
        let refusal = reply.json["message"].as_str().unwrap_or_default();
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
        assert!(
            refusal.contains(&format!("in this project, which running {kind} does.")),
            "{refusal}"
        );
        fx.make_member(&[
            may_change_the_rules,
            "EditNetworkDevice",
            "CreateNetworkDevice",
        ]);
        run().await?.assert_ok();
    }
    Ok(())
}

/// A Viewer, and a key that holds no more, may not run a discovery scan,
/// which edits it.
#[tokio::test]
async fn running_a_discovery_scan_takes_its_edit_permission() -> TestResult {
    let fx = Fixture::new()?;
    fx.make_member(&["Viewer"]);
    let uri = format!("/api/network-device-discovery-scan/{SCAN}/run");
    for call in [
        fx.post(&uri).by_member(),
        fx.post(&uri).with_viewer_api_key(),
    ] {
        call.send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, UPDATE_SCANS_REFUSED);
    }
    fx.post(&uri).with_api_key().send().await?.assert_ok();
    Ok(())
}

/// An import asks what Node's runner asks of the person, by where its
/// hosts come from, and refuses in its words.
#[tokio::test]
async fn an_import_asks_the_person_what_its_source_needs() -> TestResult {
    let fx = Fixture::new()?;
    seed_everything(&fx).await?;
    let start = |route: &str| format!("/api/network-device-discovery-import/{route}");
    let refusals = [
        ("start", json!({ "scanId": SCAN }), CREATE_DEVICES_REFUSED),
        (
            "start-from-discovered-devices",
            json!({}),
            CREATE_DEVICES_REFUSED,
        ),
        ("start-from-devices", json!({}), CREATE_MONITORS_REFUSED),
    ];
    fx.make_member(&["Viewer"]);
    for (route, body, refusal) in &refusals {
        fx.post(&start(route))
            .by_member()
            .json(body.clone())
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, refusal);
    }
    for uri in [
        format!("/api/network-device-discovery-import/import/{IMPORT_RUNNING}/stop"),
        format!("/api/network-device-discovery-import/import/{IMPORT_DONE}/retry"),
    ] {
        fx.post(&uri)
            .by_member()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, CREATE_DEVICES_REFUSED);
    }

    // Devices may be created, but monitors are asked for too.
    fx.make_member(&[
        "NetworkMember",
        "ReadNetworkDeviceDiscoveryScan",
        "ReadNetworkEndpoint",
    ]);
    let with_monitors = json!({ "scanId": SCAN, "settings": { "alerting": "MonitorTemplate" } });
    fx.post(&start("start"))
        .by_member()
        .json(with_monitors)
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, CREATE_MONITORS_REFUSED);
    fx.post(&start("start"))
        .by_member()
        .json(json!({ "scanId": SCAN }))
        .send()
        .await?
        .assert_ok();

    // Nothing of the scans, the discovered devices or the devices to read.
    fx.make_member(&["ReadProjectIncident"]);
    for (route, refusal) in [
        ("start", SEE_IMPORTS_REFUSED),
        ("start-from-discovered-devices", SEE_DISCOVERED_REFUSED),
        ("start-from-devices", READ_DEVICES_REFUSED),
    ] {
        fx.post(&start(route))
            .by_member()
            .json(json!({}))
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, refusal);
    }
    for uri in [
        format!("/api/network-device-discovery-import/import/{IMPORT_DONE}"),
        format!("/api/network-device-discovery-import/scan/{SCAN}/latest"),
        "/api/network-device-discovery-import/active".to_string(),
    ] {
        fx.get(&uri)
            .by_member()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, SEE_IMPORTS_REFUSED);
    }
    Ok(())
}

/// An import of no scan is seen by who may read where its hosts came from:
/// the network devices, or the discovered devices; the active list keeps
/// to the imports the person may see.
#[tokio::test]
async fn an_import_of_no_scan_is_seen_by_who_may_read_its_hosts() -> TestResult {
    const OF_DEVICES: &str = "5e000000-0000-4000-8000-000000000004";
    const OF_DISCOVERED: &str = "5e000000-0000-4000-8000-000000000005";
    let fx = Fixture::new()?;
    for (id, is_of_devices) in [(OF_DEVICES, true), (OF_DISCOVERED, false)] {
        fx.store
            .upsert_discovery_import(NetworkDiscoveryImportRecord {
                scan_id: None,
                is_of_devices,
                ..import(id, PROJECT, "Running")
            })
            .await?;
    }
    seed_imports(&fx).await?;
    let get = |id: &str| format!("/api/network-device-discovery-import/import/{id}");
    fx.make_member(&["ReadNetworkDevice"]);
    fx.get(&get(OF_DEVICES))
        .by_member()
        .send()
        .await?
        .assert_ok();
    fx.get(&get(OF_DISCOVERED))
        .by_member()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, SEE_DISCOVERED_REFUSED);
    let reply = fx
        .get("/api/network-device-discovery-import/active")
        .by_member()
        .send()
        .await?;
    assert_eq!(by("id", &reply.json["imports"]).len(), 1);
    assert_eq!(reply.json["imports"][0]["id"], OF_DEVICES);
    fx.post(&format!("{}/retry", get(OF_DEVICES)))
        .by_member()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "This import is still running. Its failed hosts can be tried again once it finishes.",
        );

    fx.make_member(&["ReadNetworkEndpoint"]);
    fx.get(&get(OF_DEVICES))
        .by_member()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, READ_DEVICES_REFUSED);
    fx.get(&get(OF_DISCOVERED))
        .by_member()
        .send()
        .await?
        .assert_ok();
    let reply = fx
        .get("/api/network-device-discovery-import/active")
        .by_member()
        .send()
        .await?;
    assert_eq!(reply.json["imports"][0]["id"], OF_DISCOVERED);

    // A finished import of the devices is retried by who may read them.
    fx.store
        .upsert_discovery_import(NetworkDiscoveryImportRecord {
            scan_id: None,
            is_of_devices: true,
            ..import(OF_DEVICES, PROJECT, "Completed")
        })
        .await?;
    fx.post(&format!("{}/retry", get(OF_DEVICES)))
        .by_member()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, READ_DEVICES_REFUSED);
    fx.make_member(&["ReadNetworkDevice"]);
    fx.post(&format!("{}/retry", get(OF_DEVICES)))
        .by_member()
        .send()
        .await?
        .assert_ok();
    Ok(())
}

/// Planning and applying the naming rules takes editing the rules and
/// every network device across the project; a preview takes reading what
/// it previews.
#[tokio::test]
async fn the_naming_rules_ask_what_node_asks() -> TestResult {
    let fx = Fixture::new()?;
    seed_everything(&fx).await?;
    let naming = |route: &str| format!("/api/network-device-naming/{route}");
    fx.make_member(&["Viewer"]);
    for route in ["plan", "apply"] {
        fx.post(&naming(route))
            .by_member()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, APPLY_NAMING_REFUSED);
    }
    fx.make_member(&["EditNetworkDeviceNamingRule"]);
    fx.post(&naming("plan"))
        .by_member()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, RENAME_DEVICES_REFUSED);
    fx.make_member_rows(vec![
        UserPermission::allow("EditNetworkDeviceNamingRule"),
        UserPermission::allow("EditNetworkDevice").with_labels([SCOPE]),
    ]);
    fx.post(&naming("plan"))
        .by_member()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, RENAME_DEVICES_REFUSED);
    fx.make_member(&["ReadProjectIncident"]);
    for (route, refusal) in [
        ("preview-scan", SEE_IMPORTS_REFUSED),
        ("preview-discovered-devices", SEE_DISCOVERED_REFUSED),
    ] {
        fx.post(&naming(route))
            .by_member()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, refusal);
    }
    Ok(())
}

/// The cloud and controller connection routes are a Project Owner's or
/// Admin's, but for those that read a cloud resource, which take its read
/// permission.
#[tokio::test]
async fn the_cloud_and_controller_routes_take_a_project_owner_or_admin() -> TestResult {
    let fx = Fixture::new()?;
    seed_everything(&fx).await?;
    for route in every_route()
        .into_iter()
        .filter(|route| is_for_admins(&route.uri))
    {
        let reply = route.call(&fx).by_member().send().await?;
        let refusal = if route.uri.starts_with("/api/network-controller-connection/") {
            OPERATE_CONTROLLERS_REFUSED
        } else if route.uri.contains("/resource-metrics/") {
            CHANGE_CLOUD_READS_REFUSED
        } else {
            OPERATE_CLOUD_REFUSED
        };
        assert_refused(
            &reply,
            &route.uri,
            StatusCode::UNPROCESSABLE_ENTITY,
            refusal,
        );
    }
    fx.make_member(&["ReadProjectIncident"]);
    for route in every_route().into_iter().filter(|route| {
        is_for_persons(&route.uri)
            && route.uri.starts_with("/api/cloud-connection/")
            && !is_for_admins(&route.uri)
    }) {
        let reply = route.call(&fx).by_member().send().await?;
        assert_refused(
            &reply,
            &route.uri,
            StatusCode::UNPROCESSABLE_ENTITY,
            READ_CLOUD_RESOURCES_REFUSED,
        );
    }
    Ok(())
}

/// What reads an added metric, and why a key metric did not report (#15682): each route validates
/// its request as Node's did, and answers with real reader lists and unreported explanations.
#[tokio::test]
async fn what_reads_an_added_metric_and_why_a_key_metric_did_not_report_work_as_node_did(
) -> TestResult {
    let fx = Fixture::new()?;
    seed_everything(&fx).await?;
    let uri = |action: &str| format!("/api/cloud-connection/resource-metrics/{VM}/{action}");
    let reply = fx
        .post(&uri("readers"))
        .by_owner()
        .json(json!({}))
        .send()
        .await?;
    assert_refused(
        &reply,
        "readers without a key",
        StatusCode::BAD_REQUEST,
        "Say which added metric to look up what reads.",
    );
    let reply = fx
        .post(&uri("readers"))
        .by_owner()
        .json(json!({ "key": "resource|aws::ec2::instance|x|aws/ec2|cpuutilization" }))
        .send()
        .await?;
    if crate::ON_POSTGRES {
        // On PostgreSQL the resource is read by its project's AWS connection
        // (`ensure_cloud_resource_and_connection` in `twin_network.rs`), which reads no metric
        // of it yet: Node's next refusal. Once one is added, `/readers` answers with its readers.
        assert_refused(
            &reply,
            "readers of a metric not added",
            StatusCode::BAD_REQUEST,
            "This metric is not added to what this resource's cloud connection reads.",
        );
        let added = fx
            .post(&uri("add"))
            .by_owner()
            .json(json!({ "name": "CPUUtilization", "scope": "resource", "namespace": "AWS/EC2" }))
            .send()
            .await?;
        added.assert_ok();
        let key = added.json["added"]["key"]
            .as_str()
            .ok_or("no key")?
            .to_string();
        assert_eq!(
            key,
            format!("resource|aws::ec2::instance|{VM}|aws/ec2|cpuutilization")
        );
        let reply = fx
            .post(&uri("readers"))
            .by_owner()
            .json(json!({ "key": key }))
            .send()
            .await?;
        reply.assert_ok();
        assert_eq!(
            reply.json,
            json!({
                "readers": [],
                "hidden": 0,
                "uncheckedKinds": [],
                "hiddenByKind": {},
            })
        );
    } else {
        // The in-memory store keeps no connection of a resource: Node's refusal for one no
        // connection reads.
        assert_refused(
            &reply,
            "readers of a resource no connection reads",
            StatusCode::BAD_REQUEST,
            "No cloud connection reads this resource, so it has no added metrics.",
        );
    }
    let reply = fx
        .post(&uri("unreported"))
        .by_member()
        .json(json!({}))
        .send()
        .await?;
    assert_refused(
        &reply,
        "unreported without keys",
        StatusCode::BAD_REQUEST,
        "Name the key metrics to explain, by their keys.",
    );
    let reply = fx
        .post(&uri("unreported"))
        .by_member()
        .json(json!({ "keys": ["aws/ec2|cpuutilization"] }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json["metrics"].as_array().map(Vec::len), Some(1));
    assert_eq!(reply.json["metrics"][0]["key"], "aws/ec2|cpuutilization");
    assert_eq!(reply.json["metrics"][0]["name"], "CPUUtilization");
    Ok(())
}
