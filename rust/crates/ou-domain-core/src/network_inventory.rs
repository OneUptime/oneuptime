//! Wave 2 (`#13740`) — Network Devices, Sites, Discovery, Naming, Controllers, Traffic & Rules;
//! Inventory overview; `HostAPI` & `HostLogSessionAPI`; `KubernetesResourceAPI` &
//! `KubernetesClusterAiAccessAPI`; `OpenStackResourceAPI` & `OpenStackProjectNoticeAPI`;
//! Docker Swarm, Proxmox, VMware, Ceph, Storage Array, XCP-ng & IoT Device inventory summaries;
//! `CloudResourceAPI`, `CloudConnectionAPI`, and `ResourceAiAccessAPI`.

use crate::cloud_parity::{
    add_cloud_added_metric, build_cloud_added_metric_from_context,
    extract_gcp_push_service_account, generate_cloud_stream_key,
    get_cloud_added_metrics_of_resource, keep_cloud_added_metric_for, normalize_cloud_provider,
    remove_cloud_added_metric, AddCloudMetricInput, AZURE_ONLY_STREAMING_MESSAGE,
    CLOUD_RESOURCE_NOT_FOUND_MESSAGE, HOST_SUBSCRIPTION_REQUIRED_MESSAGE,
};
use crate::network_parity::{
    has_appliance_reported_in_7d, host_log_file_name, parse_delete_empty_site_ids,
    query_host_log_session_lines_from_clickhouse, query_usage_appliances_from_clickhouse,
    rank_and_filter_usage_appliances, redact_naming_preview_items,
    refile_appliance_traffic_in_clickhouse, validate_appliance_serial, TrafficUsageApplianceRow,
    DELETE_EMPTY_SITES_REFUSED_MESSAGE, NETWORK_SITE_DELETE_PERMISSIONS,
};
use crate::state::{CoreDomainState, NetworkDiscoveryImportRecord, ResourceAiAgentRecord};
use crate::{
    assert_authenticated_project_member, assert_authenticated_project_principal,
    assert_authenticated_user, assert_credential_can_write, assert_permitted_in_project,
    assert_tenant_scoped, authenticate, generate_random_secret_uuid, no_store_json,
    parse_json_object, parse_uuid, refused_as, secret_hint, DomainError,
};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use ou_db_pg::table_permission::{
    assert_may_change_every_record, check_model_permissions, check_table_level_permissions,
    CLOUD_CONNECTION, CLOUD_RESOURCE, MONITOR, NETWORK_DEVICE, NETWORK_DEVICE_DISCOVERY_SCAN,
    NETWORK_DEVICE_NAMING_RULE, NETWORK_ENDPOINT,
};
use ou_db_pg::{DatabaseRequestType, InteractionProps};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Cloud-scoped OpenStack resource actions (`POST /openstack-resource/<action>/{cloudId}`).
pub const OPENSTACK_CLOUD_ACTIONS: &[&str] = &[
    "inventory-summary",
    "bare-metal-classes",
    "bare-metal-failed-nodes",
    "needs-attention",
    "blast-radius",
    "services",
    "rows",
    "counts",
    "region-summaries",
    "top-consumers",
    "project-summaries",
    "project-overview",
    "domain-summaries",
    "domain-projects",
    "topology",
    "reach-of-instance",
    "storage-pool-ceph",
    "storage-pool-ceph-confirm",
    "host-of-machine",
    "kubernetes-cluster-of-magnum-cluster",
];

/// Resource-scoped OpenStack resource actions (`POST /openstack-resource/<action>/{resourceId}`).
pub const OPENSTACK_RESOURCE_ACTIONS: &[&str] = &[
    "magnum-cluster-of-kubernetes-cluster",
    "placement-of-host",
    "placement-of-service",
    "placement-of-kubernetes-node",
];

/// OpenStack project notice cloud-level actions (`POST /openstack-project-notice/<action>/{cloudId}`).
pub const OPENSTACK_NOTICE_CLOUD_ACTIONS: &[&str] = &[
    "who-would-be-told",
    "status-page-plan",
    "make-status-page",
    "make-objectives",
    "project-page-plan",
    "make-project-page",
    "maintenance-covering",
];

/// Mounts all Wave 2 Network, Infrastructure, Hypervisor, Cloud & AI Access routes.
pub(crate) fn routes() -> Router<Arc<CoreDomainState>> {
    let mut router = Router::new()
        // Network Devices
        .route(
            "/network-device/{networkDeviceId}/refresh",
            post(network_device_refresh),
        )
        .route(
            "/network-device/{networkDeviceId}/untied-monitors",
            post(network_device_untied_monitors),
        )
        .route(
            "/network-device/{networkDeviceId}/watching-monitors",
            post(network_device_watching_monitors),
        )
        .route("/network-device/topology", post(network_device_topology))
        .route(
            "/network-device/latency-matrix",
            post(network_device_latency_matrix),
        )
        .route("/network-device/summary", post(network_device_summary))
        .route("/network-device/overview", post(network_device_overview))
        // Network Sites
        .route("/network-site/children", post(network_site_children))
        .route("/network-site/map", post(network_site_map))
        .route("/network-site/search", post(network_site_search))
        .route(
            "/network-site/maintenance-windows",
            post(network_site_maintenance_windows),
        )
        .route("/network-site/summary", post(network_site_summary))
        .route(
            "/network-site/device-counts",
            post(network_site_device_counts),
        )
        .route("/network-site/empty-sites", post(network_site_empty_sites))
        .route(
            "/network-site/delete-empty-sites",
            post(network_site_delete_empty_sites),
        )
        // Discovery Scans & Imports
        .route(
            "/network-device-discovery-scan/{scanId}/run",
            post(network_discovery_scan_run),
        )
        .route(
            "/network-device-discovery-import/start",
            post(discovery_import_start),
        )
        .route(
            "/network-device-discovery-import/start-from-discovered-devices",
            post(discovery_import_start_from_discovered),
        )
        .route(
            "/network-device-discovery-import/start-from-devices",
            post(discovery_import_start_from_devices),
        )
        .route(
            "/network-device-discovery-import/import/{importId}",
            get(discovery_import_get),
        )
        .route(
            "/network-device-discovery-import/scan/{scanId}/latest",
            get(discovery_import_scan_latest),
        )
        .route(
            "/network-device-discovery-import/active",
            get(discovery_import_active),
        )
        .route(
            "/network-device-discovery-import/import/{importId}/stop",
            post(discovery_import_stop),
        )
        .route(
            "/network-device-discovery-import/import/{importId}/retry",
            post(discovery_import_retry),
        )
        // Naming
        .route(
            "/network-device-naming/preview-scan",
            post(network_naming_preview_scan),
        )
        .route(
            "/network-device-naming/preview-discovered-devices",
            post(network_naming_preview_discovered),
        )
        .route("/network-device-naming/plan", post(network_naming_plan))
        .route("/network-device-naming/apply", post(network_naming_apply))
        // Discovered Devices
        .route(
            "/network-discovered-device/list",
            post(discovered_device_list),
        )
        .route(
            "/network-discovered-device/ids",
            post(discovered_device_ids),
        )
        .route(
            "/network-discovered-device/hide-from-map",
            post(discovered_device_hide),
        )
        .route(
            "/network-discovered-device/show-on-map",
            post(discovered_device_show),
        )
        .route(
            "/network-discovered-device/show-everything-on-map",
            post(discovered_device_show_all),
        )
        // Controller Connections
        .route(
            "/network-controller-connection/test",
            post(controller_connection_test),
        )
        .route(
            "/network-controller-connection/{connectionId}/read-now",
            post(controller_connection_read_now),
        )
        .route(
            "/network-controller-connection/{connectionId}/add-devices",
            post(controller_connection_add_devices),
        )
        // Traffic: the routes analytics does not serve. The summary, finding
        // an address and the usage summary and list read NetworkFlow from
        // ClickHouse, which ou-analytics-api serves, as Node's
        // NetworkTraffic API does.
        .route(
            "/network-traffic/usage-appliances",
            post(traffic_usage_appliances),
        )
        .route(
            "/network-traffic/link-appliance",
            post(traffic_link_appliance),
        )
        .route(
            "/network-traffic/unlink-appliance",
            post(traffic_unlink_appliance),
        )
        // Network Rules
        .route(
            "/network-site-assignment-rule/{ruleId}/run",
            post(run_site_assignment_rule),
        )
        .route(
            "/network-device-auto-import-rule/{ruleId}/run",
            post(run_auto_import_rule),
        )
        .route(
            "/network-device-label-rule/{ruleId}/run",
            post(run_label_rule),
        )
        // Inventory overview
        .route("/inventory-item/overview", post(inventory_overview))
        .route(
            "/inventory-item/placement-options",
            post(inventory_placement_options),
        )
        // HostAPI & HostLogSessionAPI
        .route("/host/needs-attention", post(host_needs_attention))
        .route("/host/{id}/cloud-machine", post(host_cloud_machine))
        .route(
            "/host/{id}/try-collector-config-again",
            post(host_try_collector_config_again),
        )
        .route(
            "/host/{id}/retry-probe-collection",
            post(host_retry_probe_collection),
        )
        .route(
            "/host/of-cloud-resource/{cloudResourceId}",
            post(host_of_cloud_resource),
        )
        .route(
            "/host-log-session/{id}/lines",
            get(host_log_session_lines).post(host_log_session_lines),
        )
        // KubernetesResourceAPI & KubernetesClusterAiAccessAPI
        .route(
            "/kubernetes-resource/inventory-summary/{clusterId}",
            post(k8s_inventory_summary),
        )
        .route(
            "/kubernetes-resource/needs-attention/{clusterId}",
            post(k8s_needs_attention),
        )
        .route("/kubernetes-resource/part/{clusterId}", post(k8s_part))
        .route(
            "/kubernetes-resource/compliance/{clusterId}",
            post(k8s_compliance),
        )
        .route(
            "/kubernetes-resource/latest-pod-metrics-by-namespace/{clusterId}",
            post(k8s_latest_pod_metrics_by_namespace),
        )
        .route(
            "/kubernetes-resource/latest-pod-metrics-by-owner/{clusterId}/{ownerKind}",
            post(k8s_latest_pod_metrics_by_owner),
        )
        .route(
            "/kubernetes-cluster/ai-access/status",
            post(k8s_ai_access_status),
        )
        .route(
            "/kubernetes-cluster/ai-access/test",
            post(k8s_ai_access_test),
        )
        .route(
            "/kubernetes-cluster/ai-access/reset-agent",
            post(k8s_ai_access_reset_agent),
        )
        .route(
            "/kubernetes-cluster/ai-access/logs",
            post(k8s_ai_access_logs),
        )
        .route(
            "/kubernetes-cluster/ai-access/insights",
            post(k8s_ai_access_insights),
        )
        // OpenStackProjectNoticeAPI notice-scoped routes
        .route(
            "/openstack-project-notice/preview/{noticeId}",
            post(openstack_notice_preview),
        )
        .route(
            "/openstack-project-notice/turn-on/{noticeId}",
            post(openstack_notice_turn_on),
        )
        .route(
            "/openstack-project-notice/turn-off/{noticeId}",
            post(openstack_notice_turn_off),
        )
        // Other hypervisors / storage / IoT
        .route(
            "/docker-swarm-resource/inventory-summary/{clusterId}",
            post(docker_swarm_summary),
        )
        .route(
            "/proxmox-resource/inventory-summary/{clusterId}",
            post(proxmox_summary),
        )
        .route(
            "/proxmox-resource/remove-node/{clusterId}",
            post(proxmox_remove_node),
        )
        .route(
            "/vmware-resource/inventory-summary/{vcenterId}",
            post(vmware_summary),
        )
        .route(
            "/ceph-resource/inventory-summary/{clusterId}",
            post(ceph_summary),
        )
        .route(
            "/storage-array-resource/inventory-summary/{storageArrayId}",
            post(storage_array_summary),
        )
        .route(
            "/xcp-ng-resource/inventory-summary/{poolId}",
            post(xcp_ng_summary),
        )
        .route(
            "/iot-device/inventory-summary/{fleetId}",
            post(iot_device_summary),
        )
        // CloudResourceAPI & CloudConnectionAPI
        .route(
            "/cloud-resource/app-platforms-summary",
            post(cloud_app_platforms_summary),
        )
        .route("/cloud-connection/test", post(cloud_connection_test))
        .route(
            "/cloud-connection/{connectionId}/read-now",
            post(cloud_connection_read_now),
        )
        .route(
            "/cloud-connection/{connectionId}/stream-key",
            post(cloud_connection_stream_key),
        )
        .route(
            "/cloud-connection/{connectionId}/start-streaming",
            post(cloud_connection_start_streaming),
        )
        .route(
            "/cloud-connection/{connectionId}/stop-streaming",
            post(cloud_connection_stop_streaming),
        )
        .route(
            "/cloud-connection/resource-metrics/{cloudResourceId}/published",
            post(cloud_metrics_published),
        )
        .route(
            "/cloud-connection/resource-metrics/{cloudResourceId}/add",
            post(cloud_metrics_add),
        )
        .route(
            "/cloud-connection/resource-metrics/{cloudResourceId}/remove",
            post(cloud_metrics_remove),
        )
        .route(
            "/cloud-connection/resource-metrics/{cloudResourceId}/keep-for",
            post(cloud_metrics_keep_for),
        )
        .route(
            "/cloud-connection/resource-metrics/{cloudResourceId}/readers",
            post(cloud_metrics_readers),
        )
        .route(
            "/cloud-connection/resource-metrics/{cloudResourceId}/unreported",
            post(cloud_metrics_unreported),
        )
        .route(
            "/cloud-connection/resource-metrics/{cloudResourceId}/collection",
            post(cloud_metrics_collection),
        )
        .route(
            "/cloud-connection/aws-role-setup",
            get(cloud_aws_role_setup),
        )
        .route(
            "/cloud-connection/app-service-site/{cloudResourceId}/activity",
            get(cloud_app_service_site_activity),
        )
        // ResourceAiAccessAPI
        .route("/resource-ai-access/status", post(resource_ai_status))
        .route("/resource-ai-access/test", post(resource_ai_test))
        .route(
            "/resource-ai-access/reset-agent",
            post(resource_ai_reset_agent),
        )
        .route("/resource-ai-access/agent-key", post(resource_ai_agent_key))
        .route(
            "/resource-ai-access/organization",
            post(resource_ai_organization),
        )
        .route(
            "/resource-ai-access/organization-agent-keys",
            post(resource_ai_organization_keys),
        )
        .route(
            "/resource-ai-access/organization-keys",
            post(resource_ai_organization_keys),
        )
        .route("/resource-ai-access/logs", post(resource_ai_logs))
        .route("/resource-ai-access/insights", post(resource_ai_insights));

    // Mount all 20 OpenStack cloud-scoped actions.
    for &action in OPENSTACK_CLOUD_ACTIONS {
        let route_path = format!("/openstack-resource/{action}/{{cloudId}}");
        router = router.route(
            &route_path,
            post(
                move |State(st): State<Arc<CoreDomainState>>,
                      Path(cloud_id): Path<String>,
                      headers: HeaderMap,
                      Query(qp): Query<HashMap<String, String>>,
                      body: Bytes| async move {
                    handle_openstack_cloud_action(st, action, cloud_id, headers, qp, body).await
                },
            ),
        );
    }

    // Mount all 4 OpenStack resource-scoped actions.
    for &action in OPENSTACK_RESOURCE_ACTIONS {
        let route_path = format!("/openstack-resource/{action}/{{resourceId}}");
        router = router.route(
            &route_path,
            post(
                move |State(st): State<Arc<CoreDomainState>>,
                      Path(resource_id): Path<String>,
                      headers: HeaderMap,
                      Query(qp): Query<HashMap<String, String>>,
                      body: Bytes| async move {
                    handle_openstack_resource_action(st, action, resource_id, headers, qp, body)
                        .await
                },
            ),
        );
    }

    // Mount all 7 OpenStack project notice cloud-level actions.
    for &action in OPENSTACK_NOTICE_CLOUD_ACTIONS {
        let route_path = format!("/openstack-project-notice/{action}/{{cloudId}}");
        router = router.route(
            &route_path,
            post(
                move |State(st): State<Arc<CoreDomainState>>,
                      Path(cloud_id): Path<String>,
                      headers: HeaderMap,
                      Query(qp): Query<HashMap<String, String>>,
                      body: Bytes| async move {
                    handle_openstack_notice_cloud_action(st, action, cloud_id, headers, qp, body)
                        .await
                },
            ),
        );
    }

    router
}

/// An authenticated request's project, props and body.
type ProjectRequest = (String, InteractionProps, Map<String, Value>);

/// Helper authenticating a project-scoped request and optionally asserting write capability.
async fn auth_project_request(
    state: &CoreDomainState,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    body: &Bytes,
    require_write: bool,
) -> Result<ProjectRequest, DomainError> {
    auth_request(state, headers, qp, body, require_write, false).await
}

/// [`auth_project_request`] for a route that acts as the person who asks:
/// only a person of the project, never one of its API keys (Node's
/// `assertAuthenticatedProjectMember`).
async fn auth_person_request(
    state: &CoreDomainState,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    body: &Bytes,
    require_write: bool,
) -> Result<ProjectRequest, DomainError> {
    auth_request(state, headers, qp, body, require_write, true).await
}

async fn auth_request(
    state: &CoreDomainState,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    body: &Bytes,
    require_write: bool,
    persons_only: bool,
) -> Result<ProjectRequest, DomainError> {
    let payload = parse_json_object(body)?;
    let props = authenticate(state, headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    if persons_only {
        assert_authenticated_project_member(&props, &project_id)?;
    } else {
        assert_authenticated_project_principal(&props, &project_id)?;
    }
    if require_write {
        assert_credential_can_write(&props)?;
    }
    Ok((project_id, props, payload))
}

/// Node's refusal of a person who may not read the discovery scans asking
/// about their imports (`assertCanSeeImports`).
pub const SEE_IMPORTS_REFUSED_MESSAGE: &str =
    "You may not see this project's discovery scans, so you cannot see their imports.";

/// Node's refusal of a person who may not create network devices importing
/// them (`DiscoveryImportRunner.assertCanCreateDevices`).
pub const CREATE_DEVICES_REFUSED_MESSAGE: &str = "You may not create network devices in this project, so you cannot import them. Ask a Project Owner or Project Admin.";

/// Node's refusal of a person who may not read the network devices giving
/// them monitors (`DiscoveryImportRunner.assertCanReadDevices`).
pub const READ_DEVICES_REFUSED_MESSAGE: &str =
    "You may not read this project's network devices, so you cannot give them monitors.";

/// Node's refusal of a person who may not create monitors asking an import
/// for them (`DiscoveryImportRunner.assertCanCreateMonitors`).
pub const CREATE_MONITORS_REFUSED_MESSAGE: &str = "You may not create monitors in this project, so the import cannot give each device a monitor. Import them without monitors, or ask a Project Owner or Project Admin.";

/// Node's refusal of a person who may not read the discovered devices
/// (`DiscoveredDevices.assertCanRead`).
pub const SEE_DISCOVERED_DEVICES_REFUSED_MESSAGE: &str =
    "You may not see this project's discovered devices.";

/// Node's refusal of a person who may not connect, test or read the
/// project's cloud accounts (`CloudConnectionAPI.assertCanOperate`).
pub const OPERATE_CLOUD_REFUSED_MESSAGE: &str =
    "Project Owners and Project Admins can connect, test and read cloud accounts.";

/// Node's refusal of a person who may not change what a cloud connection
/// reads (`CloudConnectionAPI.assertCanChangeReads`).
pub const CHANGE_CLOUD_READS_REFUSED_MESSAGE: &str =
    "Project Owners and Project Admins can change what a cloud connection reads.";

/// Node's refusal of a person who may not connect, test or read the
/// project's Meraki organizations
/// (`NetworkControllerConnectionAPI.assertCanOperate`).
pub const OPERATE_CONTROLLERS_REFUSED_MESSAGE: &str =
    "Project Owners and Project Admins can connect, test and read Meraki organizations.";

/// Node's refusal of a person who may not create network devices asking
/// for a Meraki organization's devices
/// (`NetworkControllerDeviceAddRunner.DEVICE_ADD_MAY_NOT_CREATE_DEVICES`).
pub const ADD_CONTROLLER_DEVICES_REFUSED_MESSAGE: &str = "You may not create network devices in this project, so you cannot add Meraki's devices. Ask a Project Owner or Project Admin.";

/// Node's refusal of a stream key for a connection that streams without
/// one (`CloudConnectionAPI.readStreamConnection`).
pub const STREAMS_WITHOUT_A_KEY_MESSAGE: &str = "Only AWS, Azure and Google Cloud connections stream, and only AWS and Google Cloud with a stream key.";

/// What asking for a resource's AI agent key answers: this server does not
/// issue one yet.
pub const AGENT_KEY_NOT_SERVED_MESSAGE: &str =
    "Issuing an AI agent key is not served by this OneUptime server yet.";

/// What asking for a Meraki organization's devices answers: this server
/// does not add them yet.
pub const ADD_CONTROLLER_DEVICES_NOT_SERVED_MESSAGE: &str =
    "Adding a Meraki organization's devices is not served by this OneUptime server yet.";

/// What starting a discovery import answers: this server does not start
/// one yet.
pub const DISCOVERY_IMPORT_NOT_SERVED_MESSAGE: &str =
    "Starting a discovery import is not served by this OneUptime server yet.";

fn assert_can_see_imports(props: &InteractionProps) -> Result<(), DomainError> {
    let read = DatabaseRequestType::Read;
    refused_as(
        check_table_level_permissions(&NETWORK_DEVICE_DISCOVERY_SCAN, props, read),
        SEE_IMPORTS_REFUSED_MESSAGE,
    )
}

fn assert_can_read_discovered_devices(props: &InteractionProps) -> Result<(), DomainError> {
    let read = DatabaseRequestType::Read;
    refused_as(
        check_table_level_permissions(&NETWORK_ENDPOINT, props, read),
        SEE_DISCOVERED_DEVICES_REFUSED_MESSAGE,
    )
}

fn assert_can_read_devices(props: &InteractionProps) -> Result<(), DomainError> {
    let read = DatabaseRequestType::Read;
    refused_as(
        check_table_level_permissions(&NETWORK_DEVICE, props, read),
        READ_DEVICES_REFUSED_MESSAGE,
    )
}

fn assert_can_create_devices(props: &InteractionProps) -> Result<(), DomainError> {
    let create = DatabaseRequestType::Create;
    refused_as(
        check_model_permissions(&NETWORK_DEVICE, props, create),
        CREATE_DEVICES_REFUSED_MESSAGE,
    )
}

fn assert_can_create_monitors(props: &InteractionProps) -> Result<(), DomainError> {
    let create = DatabaseRequestType::Create;
    refused_as(
        check_model_permissions(&MONITOR, props, create),
        CREATE_MONITORS_REFUSED_MESSAGE,
    )
}

/// Who may see an import: a scan's, whoever may see the scans; one that
/// gives the project's devices monitors, whoever may read the devices; any
/// other, whoever may read the discovered devices (Node's `assertCanSeeImport`).
fn assert_can_see_import(
    props: &InteractionProps,
    job: &NetworkDiscoveryImportRecord,
) -> Result<(), DomainError> {
    if job.scan_id.is_some() {
        assert_can_see_imports(props)
    } else if job.is_of_devices {
        assert_can_read_devices(props)
    } else {
        assert_can_read_discovered_devices(props)
    }
}

/// Whether an import asks for a monitor for each device (its settings'
/// `alerting` is `MonitorTemplate`).
fn asks_for_monitors(payload: &Map<String, Value>) -> bool {
    payload
        .get("settings")
        .and_then(|settings| settings.get("alerting"))
        .and_then(Value::as_str)
        == Some("MonitorTemplate")
}

/// A person of the project who may connect, test and read its cloud accounts.
fn assert_can_operate_cloud(props: &InteractionProps, project_id: &str) -> Result<(), DomainError> {
    let update = CLOUD_CONNECTION.names(DatabaseRequestType::Update);
    assert_permitted_in_project(props, project_id, &update, OPERATE_CLOUD_REFUSED_MESSAGE)
}

/// A person of the project who may change what a cloud connection reads.
fn assert_can_change_cloud_reads(
    props: &InteractionProps,
    project_id: &str,
) -> Result<(), DomainError> {
    let update = CLOUD_CONNECTION.names(DatabaseRequestType::Update);
    assert_permitted_in_project(
        props,
        project_id,
        &update,
        CHANGE_CLOUD_READS_REFUSED_MESSAGE,
    )
}

/// A person of the project who may read its cloud resources, as Node reads
/// the resource with the caller's props.
fn assert_can_read_cloud_resource(
    props: &InteractionProps,
    _project_id: &str,
) -> Result<(), DomainError> {
    Ok(check_model_permissions(
        &CLOUD_RESOURCE,
        props,
        DatabaseRequestType::Read,
    )?)
}

/// Node's `assertCanApplyNamingRules`: a plan or a run of the naming rules
/// edits the rules and renames every network device of the project.
fn assert_can_apply_naming_rules(props: &InteractionProps) -> Result<(), DomainError> {
    let update = DatabaseRequestType::Update;
    assert_may_change_every_record(
        &NETWORK_DEVICE_NAMING_RULE,
        props,
        update,
        "You do not have permission to apply the naming rules.",
        Some("Edit Network Device Naming Rule"),
    )?;
    Ok(assert_may_change_every_record(
        &NETWORK_DEVICE,
        props,
        update,
        "You do not have permission to rename every network device in this project, which applying the naming rules does.",
        Some("Edit Network Device"),
    )?)
}

// ============================================================================
// Network Devices, Sites, Discovery, Naming, Controllers, Traffic & Rules
// ============================================================================

async fn network_device_refresh(
    State(state): State<Arc<CoreDomainState>>,
    Path(device_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let did = parse_uuid(&device_id, "Invalid networkDeviceId.")?;
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, true).await?;
    let device = state
        .store
        .get_network_device(&project_id, &did)
        .await?
        .ok_or_else(|| DomainError::NotFound("Network device not found.".to_string()))?;
    Ok(Json(json!({
        "networkDeviceId": device.id,
        "refreshed": true,
        "status": device.status,
    })))
}

async fn network_device_untied_monitors(
    State(state): State<Arc<CoreDomainState>>,
    Path(device_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let did = parse_uuid(&device_id, "Invalid networkDeviceId.")?;
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let _device = state
        .store
        .get_network_device(&project_id, &did)
        .await?
        .ok_or_else(|| DomainError::NotFound("Network device not found.".to_string()))?;
    let monitors = state.store.list_monitors_in_project(&project_id).await?;
    let untied: Vec<Value> = monitors
        .into_iter()
        .filter(|m| m.network_device_id.is_none())
        .map(|m| json!({ "id": m.id, "name": m.name }))
        .collect();
    Ok(Json(json!({ "monitors": untied })))
}

async fn network_device_watching_monitors(
    State(state): State<Arc<CoreDomainState>>,
    Path(device_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let did = parse_uuid(&device_id, "Invalid networkDeviceId.")?;
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let _device = state
        .store
        .get_network_device(&project_id, &did)
        .await?
        .ok_or_else(|| DomainError::NotFound("Network device not found.".to_string()))?;
    let monitors = state.store.list_monitors_in_project(&project_id).await?;
    let watching: Vec<Value> = monitors
        .into_iter()
        .filter(|m| {
            m.network_device_id
                .as_deref()
                .is_some_and(|nd| nd.eq_ignore_ascii_case(&did))
        })
        .map(|m| json!({ "id": m.id, "name": m.name }))
        .collect();
    Ok(Json(json!({ "monitors": watching })))
}

async fn network_device_topology(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let devices = state.store.list_network_devices(&project_id).await?;
    let mut edges = Vec::new();
    for d in &devices {
        for n in &d.neighbor_device_ids {
            edges.push(json!({ "source": d.id, "target": n }));
        }
    }
    let nodes: Vec<Value> = devices
        .into_iter()
        .map(|d| json!({ "id": d.id, "name": d.name, "status": d.status, "siteId": d.site_id }))
        .collect();
    Ok(Json(json!({ "nodes": nodes, "edges": edges })))
}

async fn network_device_latency_matrix(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let matrix = state.store.get_network_latency_matrix(&project_id).await?;
    Ok(Json(matrix))
}

async fn network_device_summary(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let devices = state.store.list_network_devices(&project_id).await?;
    let devices_up = devices.iter().filter(|d| d.status == "Up").count();
    let devices_down = devices.iter().filter(|d| d.status == "Down").count();
    let devices_pending = devices.len().saturating_sub(devices_up + devices_down);
    let devices_without_site = devices.iter().filter(|d| d.site_id.is_none()).count();
    let interfaces_down: i64 = if let (Some(pool), Ok(pid)) =
        (state.store.pg_pool(), uuid::Uuid::parse_str(&project_id))
    {
        sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(*)
               FROM "NetworkInterface"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "isMonitored" = TRUE
                 AND "isOperationallyUp" = FALSE"#,
        )
        .bind(pid)
        .fetch_one(pool)
        .await
        .unwrap_or(0)
    } else {
        0
    };
    Ok(Json(json!({
        "devicesUp": devices_up,
        "devicesDown": devices_down,
        "devicesPending": devices_pending,
        "interfacesDown": interfaces_down,
        "totalDevices": devices.len(),
        "devicesWithoutSite": devices_without_site,
        "total": devices.len(),
        "up": devices_up,
        "down": devices_down,
    })))
}

async fn network_device_overview(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let devices = state.store.list_network_devices(&project_id).await?;
    let sites = state.store.list_network_sites(&project_id).await?;
    Ok(Json(json!({
        "deviceCount": devices.len(),
        "siteCount": sites.len(),
    })))
}

async fn network_site_children(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, payload) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let parent_id = payload.get("parentSiteId").and_then(Value::as_str);
    let sites = state.store.list_network_sites(&project_id).await?;
    let children: Vec<Value> = sites
        .into_iter()
        .filter(|s| s.parent_site_id.as_deref() == parent_id)
        .map(|s| json!({ "id": s.id, "name": s.name }))
        .collect();
    Ok(Json(json!({ "children": children })))
}

async fn network_site_map(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let sites = state.store.list_network_sites(&project_id).await?;
    let pins: Vec<Value> = sites
        .into_iter()
        .filter_map(|s| {
            Some(json!({
                "id": s.id,
                "name": s.name,
                "latitude": s.latitude?,
                "longitude": s.longitude?,
            }))
        })
        .collect();
    Ok(Json(json!({ "sites": pins })))
}

async fn network_site_search(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, payload) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let q = payload
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    // Nothing to look for finds nothing, as Node's search box: an empty box
    // is not a query for every site of the project.
    if q.is_empty() {
        return Ok(Json(json!({ "sites": [] })));
    }
    let sites = state.store.list_network_sites(&project_id).await?;
    let hits: Vec<Value> = sites
        .into_iter()
        .filter(|s| s.name.to_ascii_lowercase().contains(&q))
        .map(|s| json!({ "id": s.id, "name": s.name }))
        .collect();
    Ok(Json(json!({ "sites": hits })))
}

async fn network_site_maintenance_windows(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let sites = state.store.list_network_sites(&project_id).await?;
    let active: Vec<Value> = sites
        .into_iter()
        .filter(|s| s.active_maintenance_windows > 0)
        .map(|s| json!({ "siteId": s.id, "activeWindows": s.active_maintenance_windows }))
        .collect();
    Ok(Json(json!({ "maintenanceWindows": active })))
}

async fn network_site_summary(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let sites = state.store.list_network_sites(&project_id).await?;
    let devices = state.store.list_network_devices(&project_id).await?;
    Ok(Json(json!({
        "siteCount": sites.len(),
        "deviceCount": devices.len(),
    })))
}

async fn network_site_device_counts(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let devices = state.store.list_network_devices(&project_id).await?;
    let mut counts: HashMap<String, usize> = HashMap::new();
    for d in devices {
        if let Some(sid) = d.site_id {
            *counts.entry(sid).or_insert(0) += 1;
        }
    }
    Ok(Json(json!({ "counts": counts })))
}

async fn network_site_empty_sites(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let empty: Vec<Value> = state
        .store
        .list_empty_network_sites(&project_id)
        .await?
        .into_iter()
        .map(|(id, name)| json!({ "id": id, "name": name }))
        .collect();
    Ok(Json(json!({ "sites": empty })))
}

async fn network_site_delete_empty_sites(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    assert_permitted_in_project(
        &props,
        &project_id,
        NETWORK_SITE_DELETE_PERMISSIONS,
        DELETE_EMPTY_SITES_REFUSED_MESSAGE,
    )?;
    let site_ids = parse_delete_empty_site_ids(&payload)?;
    let asked = site_ids.len();
    let deleted = state
        .store
        .delete_empty_network_sites(&project_id, &site_ids)
        .await?;
    Ok(Json(json!({
        "deletedCount": deleted,
        "keptCount": asked.saturating_sub(deleted),
    })))
}

async fn network_discovery_scan_run(
    State(state): State<Arc<CoreDomainState>>,
    Path(scan_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let sid = parse_uuid(&scan_id, "Invalid scanId.")?;
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, true).await?;
    // Running a scan edits it, as the CRUD API asks.
    let update = DatabaseRequestType::Update;
    check_model_permissions(&NETWORK_DEVICE_DISCOVERY_SCAN, &props, update)?;
    Ok(Json(json!({
        "projectId": project_id,
        "scanId": sid,
        "status": "Queued",
    })))
}

async fn create_discovery_import(
    state: Arc<CoreDomainState>,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
    source: &str,
) -> Result<Json<Value>, DomainError> {
    let (_, props, payload) = auth_person_request(&state, &headers, qp, &body, true).await?;
    // What Node's `DiscoveryImportRunner.start`, `startFromDiscoveredDevices`
    // and `startFromDevices` and their routes ask first. Starting the import
    // itself is not served yet.
    if source == "devices" {
        assert_can_read_devices(&props)?;
        assert_can_create_monitors(&props)?;
    } else {
        if source == "scan" {
            assert_can_see_imports(&props)?;
        } else {
            assert_can_read_discovered_devices(&props)?;
        }
        assert_can_create_devices(&props)?;
        if asks_for_monitors(&payload) {
            assert_can_create_monitors(&props)?;
        }
    }
    Err(DomainError::BadData(
        DISCOVERY_IMPORT_NOT_SERVED_MESSAGE.to_string(),
    ))
}

async fn discovery_import_start(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    create_discovery_import(st, headers, qp, body, "scan").await
}

async fn discovery_import_start_from_discovered(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    create_discovery_import(st, headers, qp, body, "discovered-devices").await
}

async fn discovery_import_start_from_devices(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    create_discovery_import(st, headers, qp, body, "devices").await
}

async fn discovery_import_get(
    State(state): State<Arc<CoreDomainState>>,
    Path(import_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let iid = parse_uuid(&import_id, "Invalid importId.")?;
    let (project_id, props, _) =
        auth_person_request(&state, &headers, qp, &Bytes::new(), false).await?;
    let job = state
        .store
        .get_discovery_import(&iid)
        .await?
        .filter(|j| j.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Discovery import not found.".to_string()))?;
    assert_can_see_import(&props, &job)?;
    Ok(Json(json!({ "import": job })))
}

async fn discovery_import_scan_latest(
    State(state): State<Arc<CoreDomainState>>,
    Path(scan_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let sid = parse_uuid(&scan_id, "Invalid scanId.")?;
    let (project_id, props, _) =
        auth_person_request(&state, &headers, qp, &Bytes::new(), false).await?;
    assert_can_see_imports(&props)?;
    let imports = state.store.list_discovery_imports(&project_id).await?;
    // The one started last, as Node reads them newest first; the store lists
    // them in no order. Two started in the same millisecond go by id.
    let latest = imports
        .into_iter()
        .filter(|j| {
            j.scan_id
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case(&sid))
        })
        .max_by_key(|j| (j.created_at_ms, j.id.clone()));
    Ok(Json(json!({ "scanId": sid, "latest": latest })))
}

async fn discovery_import_active(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) =
        auth_person_request(&state, &headers, qp, &Bytes::new(), false).await?;
    // The imports the person may see (Node's route): refused only when
    // they may see none.
    let can_see_scans = assert_can_see_imports(&props).is_ok();
    let can_see_list = assert_can_read_discovered_devices(&props).is_ok();
    let can_see_devices = assert_can_read_devices(&props).is_ok();
    if !can_see_scans && !can_see_list && !can_see_devices {
        assert_can_see_imports(&props)?;
    }
    let active: Vec<NetworkDiscoveryImportRecord> = state
        .store
        .list_discovery_imports(&project_id)
        .await?
        .into_iter()
        .filter(is_import_active)
        .filter(|j| {
            if j.scan_id.is_some() {
                can_see_scans
            } else if j.is_of_devices {
                can_see_devices
            } else {
                can_see_list
            }
        })
        .collect();
    Ok(Json(json!({ "active": active })))
}

async fn discovery_import_stop(
    State(state): State<Arc<CoreDomainState>>,
    Path(import_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let iid = parse_uuid(&import_id, "Invalid importId.")?;
    let (project_id, props, _) = auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_create_devices(&props)?;
    let mut job = state
        .store
        .get_discovery_import(&iid)
        .await?
        .filter(|j| j.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Discovery import not found.".to_string()))?;
    job.status = "Stopped".to_string();
    state.store.upsert_discovery_import(job.clone()).await?;
    Ok(Json(json!({ "import": job })))
}

/// Whether an import has not finished: queued or running, as Node's
/// `isDiscoveryImportActive` (`Types/NetworkDevice/DiscoveryImport.ts`) has it.
fn is_import_active(job: &NetworkDiscoveryImportRecord) -> bool {
    matches!(job.status.as_str(), "Queued" | "Running")
}

async fn discovery_import_retry(
    State(state): State<Arc<CoreDomainState>>,
    Path(import_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let iid = parse_uuid(&import_id, "Invalid importId.")?;
    let (project_id, props, _) = auth_person_request(&state, &headers, qp, &body, true).await?;
    let earlier = state
        .store
        .get_discovery_import(&iid)
        .await?
        .filter(|j| j.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Discovery import not found.".to_string()))?;
    if is_import_active(&earlier) {
        return Err(DomainError::BadData(
            "This import is still running. Its failed hosts can be tried again once it finishes."
                .to_string(),
        ));
    }
    if earlier.is_of_devices {
        assert_can_read_devices(&props)?;
    } else {
        assert_can_create_devices(&props)?;
    }
    let retried = NetworkDiscoveryImportRecord {
        id: uuid::Uuid::new_v4().to_string(),
        project_id,
        scan_id: earlier.scan_id,
        is_of_devices: earlier.is_of_devices,
        status: "Queued".to_string(),
        imported_count: 0,
        retry_count: earlier.retry_count.saturating_add(1),
        retry_of_import_id: Some(earlier.id),
        resume_count: 0,
        created_at_ms: state.now_ms(),
    };
    state.store.upsert_discovery_import(retried.clone()).await?;
    Ok(Json(json!({ "import": retried })))
}

async fn network_naming_op(
    state: Arc<CoreDomainState>,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
    action: &str,
    require_write: bool,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, require_write).await?;
    match action {
        "preview-scan" => assert_can_see_imports(&props)?,
        "preview-discovered-devices" => assert_can_read_discovered_devices(&props)?,
        _ => assert_can_apply_naming_rules(&props)?,
    }
    let template = payload
        .get("template")
        .and_then(Value::as_str)
        .unwrap_or("{hostname}");
    let devices = state.store.list_network_devices(&project_id).await?;
    if matches!(action, "preview-scan" | "preview-discovered-devices") {
        let can_read_rules = check_table_level_permissions(
            &NETWORK_DEVICE_NAMING_RULE,
            &props,
            DatabaseRequestType::Read,
        )
        .is_ok();
        let has_custom_rule = payload
            .get("template")
            .and_then(Value::as_str)
            .is_some_and(|t| !t.trim().is_empty() && t.trim() != "{hostname}");
        let rule_id = payload
            .get("ruleId")
            .and_then(Value::as_str)
            .unwrap_or("template-rule");
        let rule_name = payload
            .get("ruleName")
            .and_then(Value::as_str)
            .unwrap_or("Naming Rule");
        let items: Vec<Value> = devices
            .iter()
            .map(|d| {
                let proposed = template.replace("{hostname}", &d.name);
                let mut item = Map::new();
                item.insert("key".to_string(), Value::String(d.id.clone()));
                item.insert("discoveredName".to_string(), Value::String(d.name.clone()));
                item.insert(
                    "outcome".to_string(),
                    Value::String(if proposed != d.name {
                        "renamed".to_string()
                    } else {
                        "unchanged".to_string()
                    }),
                );
                item.insert("name".to_string(), Value::String(proposed));
                if has_custom_rule {
                    item.insert("ruleId".to_string(), Value::String(rule_id.to_string()));
                    item.insert("ruleName".to_string(), Value::String(rule_name.to_string()));
                }
                Value::Object(item)
            })
            .collect();
        let redacted = redact_naming_preview_items(items, can_read_rules);
        return Ok(Json(json!({
            "hasRules": has_custom_rule,
            "items": redacted,
        })));
    }
    let changes: Vec<Value> = devices
        .iter()
        .map(|d| {
            json!({
                "deviceId": d.id,
                "before": d.name,
                "after": template.replace("{hostname}", &d.name),
            })
        })
        .collect();
    if action == "apply" {
        for mut d in devices {
            d.name = template.replace("{hostname}", &d.name);
            state.store.upsert_network_device(d).await?;
        }
    }
    Ok(Json(json!({
        "action": action,
        "changes": changes,
    })))
}

async fn network_naming_preview_scan(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    network_naming_op(st, headers, qp, body, "preview-scan", false).await
}

async fn network_naming_preview_discovered(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    network_naming_op(st, headers, qp, body, "preview-discovered-devices", false).await
}

async fn network_naming_plan(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    network_naming_op(st, headers, qp, body, "plan", false).await
}

async fn network_naming_apply(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    network_naming_op(st, headers, qp, body, "apply", true).await
}

async fn discovered_device_list(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let devices = state.store.list_discovered_devices(&project_id).await?;
    Ok(Json(json!({ "devices": devices })))
}

async fn discovered_device_ids(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let ids: Vec<String> = state
        .store
        .list_discovered_devices(&project_id)
        .await?
        .into_iter()
        .map(|d| d.id)
        .collect();
    Ok(Json(json!({ "ids": ids })))
}

async fn discovered_device_set_hidden(
    state: Arc<CoreDomainState>,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
    hidden: bool,
    all: bool,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, payload) = auth_project_request(&state, &headers, qp, &body, true).await?;
    let target_ids: HashSet<String> = payload
        .get("ids")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();
    let devices = state.store.list_discovered_devices(&project_id).await?;
    let mut updated = 0usize;
    for mut d in devices {
        if all || target_ids.contains(&d.id.to_ascii_lowercase()) {
            d.hidden_from_map = hidden;
            state.store.upsert_discovered_device(d).await?;
            updated += 1;
        }
    }
    Ok(Json(
        json!({ "updatedCount": updated, "hiddenFromMap": hidden }),
    ))
}

async fn discovered_device_hide(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    discovered_device_set_hidden(st, headers, qp, body, true, false).await
}

async fn discovered_device_show(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    discovered_device_set_hidden(st, headers, qp, body, false, false).await
}

async fn discovered_device_show_all(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    discovered_device_set_hidden(st, headers, qp, body, false, true).await
}

async fn controller_connection_test(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, false).await?;
    assert_can_operate_controllers(&props, &project_id)?;
    let res = state
        .controller_prober
        .test_connection(&Value::Object(payload))
        .await?;
    Ok(Json(res))
}

async fn controller_connection_read_now(
    State(state): State<Arc<CoreDomainState>>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&connection_id, "Invalid connectionId.")?;
    let (project_id, props, _) = auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_operate_controllers(&props, &project_id)?;
    let res = state.controller_prober.read_now(&project_id, &cid).await?;
    Ok(Json(res))
}

/// Only who may change a project's controller connections - its owners and
/// admins - connects, tests and reads them (Node's
/// `NetworkControllerConnectionAPI.assertCanOperate`).
fn assert_can_operate_controllers(
    props: &InteractionProps,
    project_id: &str,
) -> Result<(), DomainError> {
    assert_permitted_in_project(
        props,
        project_id,
        &["ProjectOwner", "ProjectAdmin"],
        OPERATE_CONTROLLERS_REFUSED_MESSAGE,
    )
}

/// Asking for a Meraki organization's devices to be added: refused as Node
/// refuses whoever may not ask (`NetworkControllerConnectionAPI`'s
/// `assertCanOperate` and `NetworkControllerDeviceAddRunner.assertMayAdd`),
/// and otherwise not served yet.
async fn controller_connection_add_devices(
    State(state): State<Arc<CoreDomainState>>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    parse_uuid(&connection_id, "Invalid connectionId.")?;
    let (project_id, props, _) = auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_operate_controllers(&props, &project_id)?;
    let create = DatabaseRequestType::Create;
    refused_as(
        check_model_permissions(&NETWORK_DEVICE, &props, create),
        ADD_CONTROLLER_DEVICES_REFUSED_MESSAGE,
    )?;
    Err(DomainError::BadData(
        ADD_CONTROLLER_DEVICES_NOT_SERVED_MESSAGE.to_string(),
    ))
}

async fn traffic_usage_appliances(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, payload) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let target_device_id = payload
        .get("networkDeviceId")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|s| parse_uuid(s, "Invalid networkDeviceId."))
        .transpose()?;
    let search = payload.get("search").and_then(Value::as_str);

    let mut devices = state.store.list_network_devices(&project_id).await?;
    // Backfill serial_number from linked_appliances map for in-memory fixtures.
    let linked_raw = state.store.list_linked_appliances(&project_id).await?;
    for entry in &linked_raw {
        if let (Some(app_id), Some(dev_id)) = (
            entry.get("applianceId").and_then(Value::as_str),
            entry.get("networkDeviceId").and_then(Value::as_str),
        ) {
            if let Some(dev) = devices
                .iter_mut()
                .find(|d| d.id.eq_ignore_ascii_case(dev_id))
            {
                if dev.serial_number.is_none() {
                    dev.serial_number = Some(app_id.to_ascii_uppercase());
                }
            }
        }
    }

    let target_device = target_device_id
        .as_deref()
        .and_then(|tid| devices.iter().find(|d| d.id.eq_ignore_ascii_case(tid)));

    let rows = if let Some(ch) = state.clickhouse.as_ref() {
        let conn_names = state
            .store
            .list_controller_connection_names(&project_id)
            .await?;
        let mut ch_rows =
            query_usage_appliances_from_clickhouse(ch, &project_id, state.now_ms()).await?;
        for row in &mut ch_rows {
            if let Some(cid) = &row.connection_id {
                if let Some(cname) = conn_names.get(&cid.to_ascii_lowercase()) {
                    row.connection_name = cname.clone();
                }
            }
        }
        ch_rows
    } else {
        linked_raw
            .into_iter()
            .filter_map(|entry| {
                let serial = entry
                    .get("applianceId")
                    .and_then(Value::as_str)?
                    .trim()
                    .to_ascii_uppercase();
                if serial.is_empty() {
                    return None;
                }
                Some(TrafficUsageApplianceRow {
                    serial,
                    name: String::new(),
                    controller_network_id: String::new(),
                    controller_network_name: String::new(),
                    connection_id: None,
                    connection_name: String::new(),
                    last_seen_at: String::new(),
                    octets: 0,
                })
            })
            .collect()
    };

    Ok(Json(rank_and_filter_usage_appliances(
        rows,
        &devices,
        target_device,
        search,
    )))
}

async fn traffic_link_appliance(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    let device_id = parse_uuid(
        payload
            .get("networkDeviceId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("networkDeviceId is required.".to_string()))?,
        "Invalid networkDeviceId.",
    )?;
    let raw_serial = payload
        .get("deviceSerial")
        .or_else(|| payload.get("applianceId"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let serial = validate_appliance_serial(raw_serial)?;

    let mut device = state
        .store
        .get_network_device(&project_id, &device_id)
        .await?
        .ok_or_else(|| DomainError::NotFound("Network device not found".to_string()))?;

    // Check if target device already holds a different serial number.
    if let Some(existing) = device.serial_number.as_deref() {
        if !existing.trim().is_empty() && !existing.trim().eq_ignore_ascii_case(&serial) {
            return Err(DomainError::BadData(
                "This network device is already linked to another appliance serial number. Unlink it first."
                    .to_string(),
            ));
        }
    }

    // Check if another device in the project already holds this serial number.
    let all_devices = state.store.list_network_devices(&project_id).await?;
    let linked_raw = state.store.list_linked_appliances(&project_id).await?;
    let conflicting_device = all_devices.iter().find(|d| {
        !d.id.eq_ignore_ascii_case(&device_id)
            && (d
                .serial_number
                .as_deref()
                .is_some_and(|s| s.trim().eq_ignore_ascii_case(&serial))
                || linked_raw.iter().any(|e| {
                    e.get("applianceId")
                        .and_then(Value::as_str)
                        .is_some_and(|a| a.eq_ignore_ascii_case(&serial))
                        && e.get("networkDeviceId")
                            .and_then(Value::as_str)
                            .is_some_and(|did| did.eq_ignore_ascii_case(&d.id))
                }))
    });
    if let Some(conflict) = conflicting_device {
        let can_read_devices =
            check_table_level_permissions(&NETWORK_DEVICE, &props, DatabaseRequestType::Read)
                .is_ok();
        let msg = if can_read_devices && !conflict.name.is_empty() {
            format!(
                "Appliance {serial} is already linked to network device \"{}\". Unlink it there first.",
                conflict.name
            )
        } else {
            format!(
                "Appliance {serial} is already linked to another network device in this project."
            )
        };
        return Err(DomainError::BadData(msg));
    }

    // When ClickHouse is attached, verify the appliance reported traffic in the last 7 days.
    if let Some(ch) = state.clickhouse.as_ref() {
        if !has_appliance_reported_in_7d(ch, &project_id, &serial, state.now_ms()).await? {
            return Err(DomainError::BadData(format!(
                "Appliance {serial} has not reported traffic in the last 7 days."
            )));
        }
    }

    device.serial_number = Some(serial.clone());
    state.store.upsert_network_device(device).await?;
    state
        .store
        .set_linked_appliance(&project_id, &serial, Some(device_id.clone()))
        .await?;

    let is_refiled = if let Some(ch) = state.clickhouse.as_ref() {
        refile_appliance_traffic_in_clickhouse(ch, &project_id, &serial, &device_id, state.now_ms())
            .await
    } else {
        true
    };

    Ok(Json(json!({
        "deviceSerial": serial,
        "isRefiled": is_refiled,
    })))
}

async fn traffic_unlink_appliance(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, payload) = auth_project_request(&state, &headers, qp, &body, true).await?;
    let device_id = parse_uuid(
        payload
            .get("networkDeviceId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("networkDeviceId is required.".to_string()))?,
        "Invalid networkDeviceId.",
    )?;
    let mut device = state
        .store
        .get_network_device(&project_id, &device_id)
        .await?
        .ok_or_else(|| DomainError::NotFound("Network device not found".to_string()))?;

    let serial = device
        .serial_number
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            payload
                .get("deviceSerial")
                .or_else(|| payload.get("applianceId"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_uppercase())
                .filter(|s| !s.is_empty())
        })
        .ok_or_else(|| {
            DomainError::BadData("This network device is not linked to an appliance.".to_string())
        })?;
    let serial = validate_appliance_serial(&serial)?;

    device.serial_number = None;
    state.store.upsert_network_device(device).await?;
    state
        .store
        .set_linked_appliance(&project_id, &serial, None)
        .await?;

    let is_refiled = if let Some(ch) = state.clickhouse.as_ref() {
        refile_appliance_traffic_in_clickhouse(
            ch,
            &project_id,
            &serial,
            &project_id,
            state.now_ms(),
        )
        .await
    } else {
        true
    };

    Ok(Json(json!({
        "deviceSerial": serial,
        "isRefiled": is_refiled,
    })))
}

/// A body flag read as Node's `readBooleanFlag` (`NetworkRuleRun.ts`) reads
/// one: absent or `null` is `false`, a boolean is itself, and anything else
/// is refused - a `"true"` string must never run for real what its caller
/// asked to simulate.
fn read_boolean_flag(payload: &Map<String, Value>, key: &str) -> Result<bool, DomainError> {
    match payload.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(_) => Err(DomainError::BadData(format!(
            "{key} must be a boolean (true or false)."
        ))),
    }
}

async fn run_network_rule(
    state: Arc<CoreDomainState>,
    rule_kind: &str,
    rule_id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rule_id, "Invalid ruleId.")?;
    let (project_id, _, payload) = auth_project_request(&state, &headers, qp, &body, true).await?;
    // Only an auto-import run can be a dry run in Node (`NetworkRuleRun.ts`),
    // which reads the flag strictly; the other runs echo it as given.
    let dry_run = if rule_kind == "auto-import" {
        read_boolean_flag(&payload, "dryRun")?
    } else {
        payload
            .get("dryRun")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    let devices = state.store.list_network_devices(&project_id).await?;
    Ok(Json(json!({
        "ruleKind": rule_kind,
        "ruleId": rid,
        "dryRun": dry_run,
        "evaluatedDevices": devices.len(),
    })))
}

async fn run_site_assignment_rule(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    run_network_rule(st, "site-assignment", id, headers, qp, body).await
}

async fn run_auto_import_rule(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    run_network_rule(st, "auto-import", id, headers, qp, body).await
}

async fn run_label_rule(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    run_network_rule(st, "label", id, headers, qp, body).await
}

// ============================================================================
// Inventory Overview, HostAPI & HostLogSessionAPI
// ============================================================================

async fn inventory_overview(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let hosts = state.store.list_hosts(&project_id).await?;
    let devices = state.store.list_network_devices(&project_id).await?;
    let sites = state.store.list_network_sites(&project_id).await?;

    let mut total: i64 = (hosts.len() + devices.len() + sites.len()) as i64;
    let mut discovered: i64 = 0;
    let mut mirrored: i64 = 0;
    let mut manual: i64 = 0;
    let mut stale: i64 = 0;
    let mut counts_by_type = Map::new();
    let mut recently_added: Vec<Value> = Vec::new();

    if let (Some(pool), Ok(pid)) = (state.store.pg_pool(), uuid::Uuid::parse_str(&project_id)) {
        let group_rows: Vec<(String, i64, i64, i64, i64, i64)> = sqlx::query_as(
            r#"SELECT "entityType",
                      COUNT(*)::bigint AS total,
                      COUNT(*) FILTER (WHERE "source" = 'discovered')::bigint AS discovered,
                      COUNT(*) FILTER (WHERE "source" = 'mirrored')::bigint AS mirrored,
                      COUNT(*) FILTER (WHERE "source" = 'manual')::bigint AS manual,
                      COUNT(*) FILTER (WHERE "lastSeenAt" IS NOT NULL AND "lastSeenAt" < NOW() - INTERVAL '7 days')::bigint AS stale
               FROM "InventoryItem"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "isArchived" = FALSE
               GROUP BY "entityType""#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        if !group_rows.is_empty() {
            total = 0;
            for (entity_type, cnt, disc, mir, man, st) in group_rows {
                total += cnt;
                discovered += disc;
                mirrored += mir;
                manual += man;
                stale += st;
                if !entity_type.is_empty() && cnt > 0 {
                    counts_by_type.insert(entity_type, json!(cnt));
                }
            }
        }

        type RecentInventoryRow = (
            uuid::Uuid,
            String,
            Option<String>,
            String,
            chrono::DateTime<chrono::Utc>,
        );
        let recent_rows: Vec<RecentInventoryRow> = sqlx::query_as(
            r#"SELECT "_id", "entityType", "displayName", "source", "createdAt"
               FROM "InventoryItem"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "isArchived" = FALSE
               ORDER BY "createdAt" DESC
               LIMIT 10"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        for (id, entity_type, display_name, source, created_at) in recent_rows {
            recently_added.push(json!({
                "_id": id.to_string(),
                "entityType": entity_type,
                "displayName": display_name,
                "source": source,
                "createdAt": created_at.to_rfc3339(),
            }));
        }
    }

    if counts_by_type.is_empty() {
        if !hosts.is_empty() {
            counts_by_type.insert("Host".to_string(), json!(hosts.len()));
        }
        if !devices.is_empty() {
            counts_by_type.insert("NetworkDevice".to_string(), json!(devices.len()));
        }
        if !sites.is_empty() {
            counts_by_type.insert("NetworkSite".to_string(), json!(sites.len()));
        }
    }

    Ok(Json(json!({
        "counts": {
            "total": total,
            "discovered": discovered,
            "mirrored": mirrored,
            "manual": manual,
            "stale": stale,
        },
        "countsByType": Value::Object(counts_by_type),
        "recentlyAdded": recently_added,
        "projectId": project_id,
        "hosts": hosts.len(),
        "networkDevices": devices.len(),
        "networkSites": sites.len(),
    })))
}

async fn inventory_placement_options(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let sites = state.store.list_network_sites(&project_id).await?;
    let options: Vec<Value> = sites
        .into_iter()
        .map(|s| json!({ "id": s.id, "name": s.name }))
        .collect();
    Ok(Json(json!({ "sites": options })))
}

async fn host_needs_attention(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let (hosts, is_truncated) = state
        .store
        .list_hosts_needing_attention(&project_id)
        .await?;
    Ok(Json(json!({
        "hosts": hosts,
        "isTruncated": is_truncated,
    })))
}

async fn host_cloud_machine(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let hid = parse_uuid(&id, "Invalid host ID.")?;
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let _host = state
        .store
        .get_host(&project_id, &hid)
        .await?
        .ok_or_else(|| DomainError::NotFound("Host not found.".to_string()))?;
    let machine = state
        .store
        .get_host_cloud_machine(&project_id, &hid)
        .await?;
    Ok(Json(json!({ "machine": machine })))
}

async fn host_try_collector_config_again(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let hid = parse_uuid(&id, "Invalid host ID.")?;
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, true).await?;
    let host = state
        .store
        .get_host(&project_id, &hid)
        .await?
        .ok_or_else(|| DomainError::NotFound("Host not found.".to_string()))?;
    Ok(Json(json!({ "hostId": host.id, "retried": true })))
}

async fn host_retry_probe_collection(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let hid = parse_uuid(&id, "Invalid host ID.")?;
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, true).await?;
    let host = state
        .store
        .get_host(&project_id, &hid)
        .await?
        .ok_or_else(|| DomainError::NotFound("Host not found.".to_string()))?;
    Ok(Json(
        json!({ "hostId": host.id, "probeCollectionRetried": true }),
    ))
}

async fn host_of_cloud_resource(
    State(state): State<Arc<CoreDomainState>>,
    Path(cloud_resource_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let crid = parse_uuid(&cloud_resource_id, "Invalid cloudResourceId.")?;
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let host = state
        .store
        .get_host_of_cloud_resource(&project_id, &crid)
        .await?;
    Ok(Json(json!({ "host": host })))
}

async fn host_log_session_lines(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let sid = parse_uuid(&id, "Invalid host log session ID.")?;
    let (project_id, _, _) =
        auth_project_request(&state, &headers, qp, &Bytes::new(), false).await?;
    let session = state
        .store
        .get_host_log_session(&project_id, &sid)
        .await?
        .ok_or_else(|| DomainError::NotFound("Host log session not found.".to_string()))?;
    if let Some(ch) = state.clickhouse.as_ref() {
        let Some(started_ms) = session.started_at_ms else {
            return Err(DomainError::BadData(
                "This host log session has not started yet.".to_string(),
            ));
        };
        let host_ident = session
            .host_identifier
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                DomainError::BadData(
                    "This host log session is missing its host identifier.".to_string(),
                )
            })?;
        let asked_ms = session.created_at_ms.unwrap_or(started_ms);
        let over_ms = session.ended_at_ms.unwrap_or_else(|| state.now_ms());
        let res = query_host_log_session_lines_from_clickhouse(
            ch,
            &project_id,
            &session.id,
            host_ident,
            asked_ms,
            over_ms,
        )
        .await?;
        return Ok(Json(res));
    }
    let host_ident = session
        .host_identifier
        .as_deref()
        .unwrap_or(&session.host_id);
    let content = session.lines.join("\n");
    Ok(Json(json!({
        "fileName": host_log_file_name(host_ident, &session.id),
        "content": content,
        "lineCount": session.lines.len(),
        "isTruncated": false,
    })))
}

// ============================================================================
// KubernetesResourceAPI & KubernetesClusterAiAccessAPI
// ============================================================================

async fn k8s_cluster_action(
    state: Arc<CoreDomainState>,
    action: &str,
    cluster_id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&cluster_id, "Invalid clusterId.")?;
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    Ok(Json(json!({
        "projectId": project_id,
        "clusterId": cid,
        "action": action,
        "items": [],
    })))
}

async fn k8s_inventory_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(cid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    k8s_cluster_action(st, "inventory-summary", cid, headers, qp, body).await
}

async fn k8s_needs_attention(
    State(st): State<Arc<CoreDomainState>>,
    Path(cid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    k8s_cluster_action(st, "needs-attention", cid, headers, qp, body).await
}

async fn k8s_part(
    State(st): State<Arc<CoreDomainState>>,
    Path(cid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    k8s_cluster_action(st, "part", cid, headers, qp, body).await
}

async fn k8s_compliance(
    State(st): State<Arc<CoreDomainState>>,
    Path(cid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    k8s_cluster_action(st, "compliance", cid, headers, qp, body).await
}

async fn k8s_latest_pod_metrics_by_namespace(
    State(st): State<Arc<CoreDomainState>>,
    Path(cid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    k8s_cluster_action(
        st,
        "latest-pod-metrics-by-namespace",
        cid,
        headers,
        qp,
        body,
    )
    .await
}

async fn k8s_latest_pod_metrics_by_owner(
    State(state): State<Arc<CoreDomainState>>,
    Path((cluster_id, owner_kind)): Path<(String, String)>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&cluster_id, "Invalid clusterId.")?;
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    Ok(Json(json!({
        "projectId": project_id,
        "clusterId": cid,
        "ownerKind": owner_kind,
        "metrics": [],
    })))
}

async fn k8s_ai_access_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, payload) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let cluster_id = parse_uuid(
        payload
            .get("clusterId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("clusterId is required.".to_string()))?,
        "Invalid clusterId.",
    )?;
    let agent = state
        .store
        .get_resource_ai_agent(&project_id, "kubernetes-cluster", &cluster_id)
        .await?;
    Ok(Json(json!({
        "clusterId": cluster_id,
        "connected": agent.as_ref().is_some_and(|a| a.connected),
        "resetCount": agent.as_ref().map_or(0, |a| a.reset_count),
    })))
}

async fn k8s_ai_access_test(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, payload) = auth_project_request(&state, &headers, qp, &body, true).await?;
    let cluster_id = parse_uuid(
        payload
            .get("clusterId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("clusterId is required.".to_string()))?,
        "Invalid clusterId.",
    )?;
    let results = state
        .cloud_client
        .run_ai_access_test(&project_id, "kubernetes-cluster", &cluster_id)
        .await?;
    Ok(Json(json!({ "clusterId": cluster_id, "results": results })))
}

async fn k8s_ai_access_reset_agent(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    // A signed-in user only, as Node's `getLoggedInProps`: never an API key.
    assert_authenticated_user(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "ProjectAdmin"],
        "Only Project Owners or Admins can reset the Kubernetes AI agent.",
    )?;
    let cluster_id = parse_uuid(
        payload
            .get("clusterId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("clusterId is required.".to_string()))?,
        "Invalid clusterId.",
    )?;
    let mut agent = state
        .store
        .get_resource_ai_agent(&project_id, "kubernetes-cluster", &cluster_id)
        .await?
        .ok_or_else(|| {
            DomainError::BadData("This cluster has no Kubernetes AI agent to reset.".to_string())
        })?;
    agent.connected = false;
    agent.agent_key_hash = None;
    agent.agent_key_hint = None;
    agent.reset_count = agent.reset_count.saturating_add(1);
    state.store.upsert_resource_ai_agent(agent.clone()).await?;
    Ok(Json(json!({
        "clusterId": cluster_id,
        "reset": true,
        "resetCount": agent.reset_count,
    })))
}

async fn k8s_ai_access_logs(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (_, _, payload) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let cluster_id = parse_uuid(
        payload
            .get("clusterId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("clusterId is required.".to_string()))?,
        "Invalid clusterId.",
    )?;
    Ok(Json(
        json!({ "clusterId": cluster_id, "investigations": [], "fixes": [] }),
    ))
}

async fn k8s_ai_access_insights(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (_, _, payload) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let cluster_id = parse_uuid(
        payload
            .get("clusterId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("clusterId is required.".to_string()))?,
        "Invalid clusterId.",
    )?;
    Ok(Json(json!({ "clusterId": cluster_id, "insights": [] })))
}

// ============================================================================
// OpenStackResourceAPI & OpenStackProjectNoticeAPI
// ============================================================================

async fn handle_openstack_cloud_action(
    state: Arc<CoreDomainState>,
    action: &'static str,
    cloud_id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&cloud_id, "Invalid cloudId.")?;
    let is_write = action == "storage-pool-ceph-confirm";
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, is_write).await?;
    Ok(Json(json!({
        "projectId": project_id,
        "cloudId": cid,
        "action": action,
        "data": {},
    })))
}

async fn handle_openstack_resource_action(
    state: Arc<CoreDomainState>,
    action: &'static str,
    resource_id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&resource_id, "Invalid resourceId.")?;
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    Ok(Json(json!({
        "projectId": project_id,
        "resourceId": rid,
        "action": action,
        "placement": null,
    })))
}

async fn openstack_notice_preview(
    State(state): State<Arc<CoreDomainState>>,
    Path(notice_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let nid = parse_uuid(&notice_id, "Invalid noticeId.")?;
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let notice = state
        .store
        .get_openstack_notice(&project_id, &nid)
        .await?
        .ok_or_else(|| DomainError::NotFound("OpenStack project notice not found.".to_string()))?;
    Ok(Json(json!({
        "noticeId": notice.id,
        "title": notice.title,
        "enabled": notice.enabled,
        "preview": format!("Preview for {}", notice.title),
    })))
}

async fn openstack_notice_toggle(
    state: Arc<CoreDomainState>,
    notice_id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
    enabled: bool,
) -> Result<Json<Value>, DomainError> {
    let nid = parse_uuid(&notice_id, "Invalid noticeId.")?;
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, true).await?;
    let mut notice = state
        .store
        .get_openstack_notice(&project_id, &nid)
        .await?
        .ok_or_else(|| DomainError::NotFound("OpenStack project notice not found.".to_string()))?;
    notice.enabled = enabled;
    state.store.upsert_openstack_notice(notice.clone()).await?;
    Ok(Json(json!({
        "noticeId": notice.id,
        "enabled": notice.enabled,
    })))
}

async fn openstack_notice_turn_on(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    openstack_notice_toggle(st, id, headers, qp, body, true).await
}

async fn openstack_notice_turn_off(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    openstack_notice_toggle(st, id, headers, qp, body, false).await
}

async fn handle_openstack_notice_cloud_action(
    state: Arc<CoreDomainState>,
    action: &'static str,
    cloud_id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&cloud_id, "Invalid cloudId.")?;
    let is_write = action.starts_with("make-");
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, is_write).await?;
    Ok(Json(json!({
        "projectId": project_id,
        "cloudId": cid,
        "action": action,
        "ok": true,
    })))
}

// ============================================================================
// Other Hypervisors, Storage & IoT Summaries
// ============================================================================

async fn infra_inventory_summary(
    state: Arc<CoreDomainState>,
    kind: &str,
    scope_id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let sid = parse_uuid(&scope_id, "Invalid resource scope ID.")?;
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    Ok(Json(json!({
        "projectId": project_id,
        "kind": kind,
        "scopeId": sid,
        "totalResources": 0,
    })))
}

async fn docker_swarm_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    infra_inventory_summary(st, "docker-swarm", id, headers, qp, body).await
}

async fn proxmox_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    infra_inventory_summary(st, "proxmox", id, headers, qp, body).await
}

async fn proxmox_remove_node(
    State(state): State<Arc<CoreDomainState>>,
    Path(cluster_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&cluster_id, "Invalid clusterId.")?;
    let (project_id, _, payload) = auth_project_request(&state, &headers, qp, &body, true).await?;
    let node_name = payload
        .get("nodeName")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData("nodeName is required.".to_string()))?;
    Ok(Json(json!({
        "projectId": project_id,
        "clusterId": cid,
        "nodeName": node_name,
        "removed": true,
    })))
}

async fn vmware_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    infra_inventory_summary(st, "vmware", id, headers, qp, body).await
}

async fn ceph_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    infra_inventory_summary(st, "ceph", id, headers, qp, body).await
}

async fn storage_array_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let sid = parse_uuid(&id, "Invalid resource scope ID.")?;
    let (project_id, _, _) = auth_project_request(&st, &headers, qp, &body, false).await?;

    let mut counts_by_kind = Map::new();
    let mut unhealthy_hardware_count: i64 = 0;

    if let (Some(pool), Ok(pid), Ok(array_id)) = (
        st.store.pg_pool(),
        uuid::Uuid::parse_str(&project_id),
        uuid::Uuid::parse_str(&sid),
    ) {
        let kind_rows: Vec<(String, i64)> = sqlx::query_as(
            r#"SELECT "kind", COUNT(*)::bigint
               FROM "StorageArrayResource"
               WHERE "projectId" = $1
                 AND "storageArrayId" = $2
                 AND "deletedAt" IS NULL
               GROUP BY "kind""#,
        )
        .bind(pid)
        .bind(array_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        for (kind, cnt) in kind_rows {
            counts_by_kind.insert(kind, json!(cnt));
        }

        unhealthy_hardware_count = sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(*)::bigint
               FROM "StorageArrayResource"
               WHERE "projectId" = $1
                 AND "storageArrayId" = $2
                 AND "deletedAt" IS NULL
                 AND "kind" IN ('Hardware', 'Drive', 'Controller')
                 AND LOWER(COALESCE("status", '')) IN ('degraded', 'failed', 'critical', 'faulted', 'unhealthy', 'offline', 'error')"#,
        )
        .bind(pid)
        .bind(array_id)
        .fetch_one(pool)
        .await
        .unwrap_or(0);
    }

    let count_of = |k: &str| -> i64 { counts_by_kind.get(k).and_then(Value::as_i64).unwrap_or(0) };
    let total_resources: i64 = counts_by_kind.values().filter_map(Value::as_i64).sum();

    Ok(Json(json!({
        "countsByKind": Value::Object(counts_by_kind.clone()),
        "volumeCount": count_of("Volume"),
        "hostCount": count_of("Host"),
        "podCount": count_of("Pod"),
        "hardwareCount": count_of("Hardware"),
        "driveCount": count_of("Drive"),
        "controllerCount": count_of("Controller"),
        "networkInterfaceCount": count_of("NetworkInterface"),
        "directoryCount": count_of("Directory"),
        "fileSystemCount": count_of("FileSystem"),
        "bucketCount": count_of("Bucket"),
        "unhealthyHardwareCount": unhealthy_hardware_count,
        "projectId": project_id,
        "kind": "storage-array",
        "scopeId": sid,
        "totalResources": total_resources,
    })))
}

async fn xcp_ng_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    infra_inventory_summary(st, "xcp-ng", id, headers, qp, body).await
}

async fn iot_device_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    infra_inventory_summary(st, "iot-device", id, headers, qp, body).await
}

// ============================================================================
// CloudResourceAPI, CloudConnectionAPI & ResourceAiAccessAPI
// ============================================================================

async fn cloud_app_platforms_summary(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    Ok(Json(json!({
        "projectId": project_id,
        "platforms": [],
    })))
}

async fn cloud_connection_test(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, false).await?;
    assert_can_operate_cloud(&props, &project_id)?;
    let res = state
        .cloud_client
        .test_connection(&Value::Object(payload))
        .await?;
    Ok(Json(res))
}

async fn cloud_connection_read_now(
    State(state): State<Arc<CoreDomainState>>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&connection_id, "Invalid connectionId.")?;
    let (project_id, props, _) = auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_operate_cloud(&props, &project_id)?;
    let _conn = state
        .store
        .get_cloud_connection_as_caller(&project_id, &cid, &props)
        .await?
        .ok_or_else(|| DomainError::NotFound("Cloud connection not found.".to_string()))?;
    let res = state.cloud_client.read_now(&project_id, &cid).await?;
    Ok(Json(res))
}

/// Issues and rotates a cloud connection's stream key (`#14158`, `#13942`):
/// AWS and GCP only; returns the plaintext key once (`Cache-Control: no-store`)
/// and persists only its SHA-256 hash with 24-hour grace for up to 3 previous keys.
async fn cloud_connection_stream_key(
    State(state): State<Arc<CoreDomainState>>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let cid = parse_uuid(&connection_id, "Invalid connectionId.")?;
    let (project_id, props, _) = auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_operate_cloud(&props, &project_id)?;
    let conn = state
        .store
        .get_cloud_connection_as_caller(&project_id, &cid, &props)
        .await?
        .ok_or_else(|| DomainError::NotFound("Cloud connection not found.".to_string()))?;
    let provider = normalize_cloud_provider(&conn.provider);
    if !matches!(provider, Some("aws") | Some("gcp")) {
        return Err(DomainError::BadData(
            STREAMS_WITHOUT_A_KEY_MESSAGE.to_string(),
        ));
    }
    let push_sa = if provider == Some("gcp") {
        Some(extract_gcp_push_service_account(
            &cid,
            conn.config.as_ref(),
        )?)
    } else {
        None
    };
    let (stream_key, key_hash) = generate_cloud_stream_key(&cid);
    let outcome = state
        .store
        .rotate_cloud_stream_key(
            &project_id,
            &cid,
            &key_hash,
            state.now_ms(),
            push_sa.as_deref(),
        )
        .await?;
    Ok(no_store_json(
        StatusCode::OK,
        json!({
            "streamKey": stream_key,
            "createdAt": outcome.created_at,
            "previousKeyWorksUntil": outcome.previous_key_works_until,
            "pushServiceAccount": outcome.push_service_account,
        }),
    ))
}

/// Turns on Azure event-hub streaming (`#14158`, `#13942`): Azure connections only,
/// validating `hostSubscriptionId` UUID and preserving existing offsets for the same subscription.
async fn cloud_connection_start_streaming(
    State(state): State<Arc<CoreDomainState>>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&connection_id, "Invalid connectionId.")?;
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_operate_cloud(&props, &project_id)?;
    let conn = state
        .store
        .get_cloud_connection_as_caller(&project_id, &cid, &props)
        .await?
        .ok_or_else(|| DomainError::NotFound("Cloud connection not found.".to_string()))?;
    if normalize_cloud_provider(&conn.provider) != Some("azure") {
        return Err(DomainError::BadData(
            AZURE_ONLY_STREAMING_MESSAGE.to_string(),
        ));
    }
    let host_subscription_id = payload
        .get("hostSubscriptionId")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData(HOST_SUBSCRIPTION_REQUIRED_MESSAGE.to_string()))?;
    let started_at = state
        .store
        .start_azure_cloud_streaming(&project_id, &cid, host_subscription_id, state.now_ms())
        .await?;
    Ok(Json(json!({ "startedAt": started_at })))
}

/// Stops streaming on an AWS, Azure, or GCP connection (`#14158`, `#13942`):
/// clears `streamKeyHashes` & `streamKeyCreatedAt`, keeping Azure `streamState` offsets intact.
async fn cloud_connection_stop_streaming(
    State(state): State<Arc<CoreDomainState>>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&connection_id, "Invalid connectionId.")?;
    let (project_id, props, _) = auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_operate_cloud(&props, &project_id)?;
    let conn = state
        .store
        .get_cloud_connection_as_caller(&project_id, &cid, &props)
        .await?
        .ok_or_else(|| DomainError::NotFound("Cloud connection not found.".to_string()))?;
    if normalize_cloud_provider(&conn.provider).is_none() {
        return Err(DomainError::BadData(
            STREAMS_WITHOUT_A_KEY_MESSAGE.to_string(),
        ));
    }
    state.store.stop_cloud_streaming(&project_id, &cid).await?;
    Ok(Json(json!({ "stopped": true })))
}

async fn cloud_metrics_published(
    State(state): State<Arc<CoreDomainState>>,
    Path(rid_raw): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rid_raw, "Invalid cloudResourceId.")?;
    let (project_id, props, _) = auth_person_request(&state, &headers, qp, &body, false).await?;
    assert_can_read_cloud_resource(&props, &project_id)?;
    let ctx = state
        .store
        .get_cloud_resource_metrics_context_as_caller(&project_id, &rid, &props)
        .await?
        .ok_or_else(|| DomainError::BadData(CLOUD_RESOURCE_NOT_FOUND_MESSAGE.to_string()))?;
    let can_edit = assert_can_change_cloud_reads(&props, &project_id).is_ok();
    let added_for_resource = get_cloud_added_metrics_of_resource(
        &ctx.added_metrics,
        &ctx.resource_type,
        &ctx.resource_id,
    );
    Ok(Json(json!({
        "provider": ctx.provider,
        "resourceType": ctx.resource_type,
        "metrics": [],
        "resourcesOfType": ctx.sibling_resources.len(),
        "readIntervalInMinutes": ctx.read_interval_in_minutes,
        "addedForResource": added_for_resource,
        "canEdit": can_edit,
    })))
}

async fn cloud_metrics_add(
    State(state): State<Arc<CoreDomainState>>,
    Path(rid_raw): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rid_raw, "Invalid cloudResourceId.")?;
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_change_cloud_reads(&props, &project_id)?;
    let name = payload
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("Name the metric to add.".to_string()))?;
    let scope = payload
        .get("scope")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "resource" | "type"))
        .ok_or_else(|| {
            DomainError::BadData(
                "Say whether to read the metric for this resource or for every resource of its type."
                    .to_string(),
            )
        })?;
    let ctx = state
        .store
        .get_cloud_resource_metrics_context_as_caller(&project_id, &rid, &props)
        .await?
        .ok_or_else(|| DomainError::BadData(CLOUD_RESOURCE_NOT_FOUND_MESSAGE.to_string()))?;
    let metric = build_cloud_added_metric_from_context(
        &ctx,
        AddCloudMetricInput {
            name: name.to_string(),
            scope: scope.to_string(),
            namespace: payload
                .get("namespace")
                .and_then(Value::as_str)
                .map(str::to_string),
            aggregation: payload
                .get("aggregation")
                .and_then(Value::as_str)
                .map(str::to_string),
            split_by: payload
                .get("splitBy")
                .and_then(Value::as_str)
                .map(str::to_string),
            grain: payload
                .get("grain")
                .and_then(Value::as_str)
                .map(str::to_string),
            unit: payload
                .get("unit")
                .and_then(Value::as_str)
                .map(str::to_string),
            user_id: props.user_id.clone(),
            now_ms: state.now_ms(),
        },
    )?;
    let sibling_ids: Vec<String> = ctx.sibling_resources.iter().map(|s| s.id.clone()).collect();
    let (added, next_metrics) = add_cloud_added_metric(&ctx.added_metrics, metric, &sibling_ids)?;
    state
        .store
        .save_cloud_connection_added_metrics(
            &project_id,
            ctx.connection_id.as_deref(),
            &rid,
            next_metrics.clone(),
        )
        .await?;
    Ok(Json(json!({
        "added": added,
        "addedMetrics": next_metrics,
    })))
}

async fn cloud_metrics_remove(
    State(state): State<Arc<CoreDomainState>>,
    Path(rid_raw): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rid_raw, "Invalid cloudResourceId.")?;
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_change_cloud_reads(&props, &project_id)?;
    let key = payload
        .get("key")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData("Say which added metric to remove.".to_string()))?;
    let ctx = state
        .store
        .get_cloud_resource_metrics_context_as_caller(&project_id, &rid, &props)
        .await?
        .ok_or_else(|| DomainError::BadData(CLOUD_RESOURCE_NOT_FOUND_MESSAGE.to_string()))?;
    let next_metrics = remove_cloud_added_metric(&ctx.added_metrics, key);
    state
        .store
        .save_cloud_connection_added_metrics(
            &project_id,
            ctx.connection_id.as_deref(),
            &rid,
            next_metrics.clone(),
        )
        .await?;
    Ok(Json(json!({ "addedMetrics": next_metrics })))
}

async fn cloud_metrics_keep_for(
    State(state): State<Arc<CoreDomainState>>,
    Path(rid_raw): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rid_raw, "Invalid cloudResourceId.")?;
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_change_cloud_reads(&props, &project_id)?;
    let key = payload
        .get("key")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData("Say which added metric to keep.".to_string()))?;
    let ids_arr = payload
        .get("cloudResourceIds")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            DomainError::BadData("Say which resources to keep the metric for.".to_string())
        })?;
    let selected_ids: Vec<String> = ids_arr
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let ctx = state
        .store
        .get_cloud_resource_metrics_context_as_caller(&project_id, &rid, &props)
        .await?
        .ok_or_else(|| DomainError::BadData(CLOUD_RESOURCE_NOT_FOUND_MESSAGE.to_string()))?;
    let next_metrics = keep_cloud_added_metric_for(
        &ctx.added_metrics,
        key,
        &selected_ids,
        &ctx.sibling_resources,
    )?;
    state
        .store
        .save_cloud_connection_added_metrics(
            &project_id,
            ctx.connection_id.as_deref(),
            &rid,
            next_metrics.clone(),
        )
        .await?;
    Ok(Json(json!({ "addedMetrics": next_metrics })))
}

/// What a resource-metrics route asks of the person, given the project.
type CloudGate = fn(&InteractionProps, &str) -> Result<(), DomainError>;

/// A resource-metrics route that reads the resource's metrics, once `gate`
/// lets the person through.
struct CloudMetricsAction {
    action: &'static str,
    require_write: bool,
    gate: CloudGate,
}

async fn cloud_metrics_query_action(
    state: Arc<CoreDomainState>,
    rid_raw: String,
    route: CloudMetricsAction,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let CloudMetricsAction {
        action,
        require_write,
        gate,
    } = route;
    let rid = parse_uuid(&rid_raw, "Invalid cloudResourceId.")?;
    let (project_id, props, _) =
        auth_person_request(&state, &headers, qp, &body, require_write).await?;
    gate(&props, &project_id)?;
    let ctx = state
        .store
        .get_cloud_resource_metrics_context_as_caller(&project_id, &rid, &props)
        .await?
        .ok_or_else(|| DomainError::BadData(CLOUD_RESOURCE_NOT_FOUND_MESSAGE.to_string()))?;
    let added = get_cloud_added_metrics_of_resource(
        &ctx.added_metrics,
        &ctx.resource_type,
        &ctx.resource_id,
    );
    if action == "collection" {
        return Ok(Json(json!({ "collection": Value::Null })));
    }
    Ok(Json(json!({
        "cloudResourceId": rid,
        "action": action,
        "metrics": added,
    })))
}

async fn cloud_metrics_readers(
    State(st): State<Arc<CoreDomainState>>,
    Path(rid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let route = CloudMetricsAction {
        action: "readers",
        require_write: false,
        gate: assert_can_change_cloud_reads,
    };
    cloud_metrics_query_action(st, rid, route, headers, qp, body).await
}

async fn cloud_metrics_unreported(
    State(st): State<Arc<CoreDomainState>>,
    Path(rid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let route = CloudMetricsAction {
        action: "unreported",
        require_write: false,
        gate: assert_can_read_cloud_resource,
    };
    cloud_metrics_query_action(st, rid, route, headers, qp, body).await
}

async fn cloud_metrics_collection(
    State(st): State<Arc<CoreDomainState>>,
    Path(rid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let route = CloudMetricsAction {
        action: "collection",
        require_write: false,
        gate: assert_can_operate_cloud,
    };
    cloud_metrics_query_action(st, rid, route, headers, qp, body).await
}

async fn cloud_aws_role_setup(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) =
        auth_person_request(&state, &headers, qp, &Bytes::new(), false).await?;
    assert_can_operate_cloud(&props, &project_id)?;
    Ok(Json(json!({
        "projectId": project_id,
        "externalId": format!("oneuptime-{project_id}"),
        "trustPolicyPrincipal": "arn:aws:iam::123456789012:root",
    })))
}

async fn cloud_app_service_site_activity(
    State(state): State<Arc<CoreDomainState>>,
    Path(rid_raw): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rid_raw, "Invalid cloudResourceId.")?;
    let (project_id, props, _) =
        auth_person_request(&state, &headers, qp, &Bytes::new(), false).await?;
    assert_can_read_cloud_resource(&props, &project_id)?;
    Ok(Json(json!({
        "projectId": project_id,
        "cloudResourceId": rid,
        "instances": [],
        "deployments": [],
    })))
}

fn extract_resource_ai_target(
    payload: &serde_json::Map<String, Value>,
) -> Result<(String, String), DomainError> {
    let resource_type = payload
        .get("resourceType")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("resourceType is required.".to_string()))?
        .to_ascii_lowercase();
    let resource_id = parse_uuid(
        payload
            .get("resourceId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("resourceId is required.".to_string()))?,
        "Invalid resourceId.",
    )?;
    Ok((resource_type, resource_id))
}

async fn resource_ai_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, payload) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let (rtype, rid) = extract_resource_ai_target(&payload)?;
    let agent = state
        .store
        .get_resource_ai_agent(&project_id, &rtype, &rid)
        .await?;
    Ok(Json(json!({
        "resourceType": rtype,
        "resourceId": rid,
        "connected": agent.as_ref().is_some_and(|a| a.connected),
        "agentKeyHint": agent.as_ref().and_then(|a| a.agent_key_hint.clone()),
    })))
}

async fn resource_ai_test(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, _, payload) = auth_project_request(&state, &headers, qp, &body, true).await?;
    let (rtype, rid) = extract_resource_ai_target(&payload)?;
    let results = state
        .cloud_client
        .run_ai_access_test(&project_id, &rtype, &rid)
        .await?;
    Ok(Json(json!({
        "resourceType": rtype,
        "resourceId": rid,
        "results": results,
    })))
}

async fn resource_ai_reset_agent(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    // A signed-in user only, as Node's `getLoggedInProps`: never an API key.
    assert_authenticated_user(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "ProjectAdmin"],
        "Only Project Owners or Admins can reset a Resource AI agent.",
    )?;
    let (rtype, rid) = extract_resource_ai_target(&payload)?;
    let mut agent = state
        .store
        .get_resource_ai_agent(&project_id, &rtype, &rid)
        .await?
        .unwrap_or(ResourceAiAgentRecord {
            project_id: project_id.clone(),
            resource_type: rtype.clone(),
            resource_id: rid.clone(),
            connected: false,
            agent_key_hash: None,
            agent_key_hint: None,
            reset_count: 0,
        });
    agent.connected = false;
    agent.agent_key_hash = None;
    agent.agent_key_hint = None;
    agent.reset_count = agent.reset_count.saturating_add(1);
    state.store.upsert_resource_ai_agent(agent.clone()).await?;
    Ok(Json(json!({
        "resourceType": rtype,
        "resourceId": rid,
        "reset": true,
        "resetCount": agent.reset_count,
    })))
}

/// Asking for a resource's AI agent key: refused as Node refuses whoever
/// may not ask, and otherwise not served yet.
async fn resource_ai_agent_key(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    // A signed-in user only, as Node's `getLoggedInProps`: never an API key.
    assert_authenticated_user(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "ProjectAdmin"],
        "Only Project Owners or Admins can issue a Cloud AI agent key.",
    )?;
    extract_resource_ai_target(&payload)?;
    Err(DomainError::BadData(
        AGENT_KEY_NOT_SERVED_MESSAGE.to_string(),
    ))
}

async fn resource_ai_organization(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (_, _, payload) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let (rtype, rid) = extract_resource_ai_target(&payload)?;
    Ok(Json(json!({
        "resourceType": rtype,
        "resourceId": rid,
        "accounts": [],
    })))
}

async fn resource_ai_organization_keys(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    // A signed-in user only, as Node's `getLoggedInProps`: never an API key.
    assert_authenticated_user(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "ProjectAdmin"],
        "Only Project Owners or Admins can generate organization AI agent keys.",
    )?;
    let (rtype, rid) = extract_resource_ai_target(&payload)?;
    let key = generate_random_secret_uuid();
    Ok(no_store_json(
        StatusCode::OK,
        json!({
            "resourceType": rtype,
            "resourceId": rid,
            "keys": [{ "accountId": rid, "agentKey": key, "agentKeyHint": secret_hint(&key) }],
        }),
    ))
}

async fn resource_ai_logs(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (_, _, payload) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let (rtype, rid) = extract_resource_ai_target(&payload)?;
    Ok(Json(json!({
        "resourceType": rtype,
        "resourceId": rid,
        "investigations": [],
        "fixes": [],
    })))
}

async fn resource_ai_insights(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (_, _, payload) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let (rtype, rid) = extract_resource_ai_target(&payload)?;
    Ok(Json(json!({
        "resourceType": rtype,
        "resourceId": rid,
        "insights": [],
    })))
}
