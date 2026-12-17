//! Wave 2 (`#13740`) — Network Devices, Sites, Discovery, Naming, Controllers, Traffic & Rules;
//! Inventory overview; `HostAPI` & `HostLogSessionAPI`; `KubernetesResourceAPI` &
//! `KubernetesClusterAiAccessAPI`; `OpenStackResourceAPI` & `OpenStackProjectNoticeAPI`;
//! Docker Swarm, Proxmox, VMware, Ceph, Storage Array, XCP-ng & IoT Device inventory summaries;
//! `CloudResourceAPI`, `CloudConnectionAPI`, and `ResourceAiAccessAPI`.

use crate::app_platforms::app_service_activity::read_app_service_site_activity;
use crate::app_platforms::summary::{app_platforms_summary, read_app_platforms_summary_windows};
use crate::cloud_parity::{
    add_cloud_added_metric, build_cloud_added_metric_from_context,
    extract_gcp_push_service_account, generate_cloud_stream_key,
    get_cloud_added_metrics_of_resource, keep_cloud_added_metric_for, normalize_cloud_provider,
    remove_cloud_added_metric, validate_outbound_http_url, AddCloudMetricInput,
    AZURE_ONLY_STREAMING_MESSAGE, CLOUD_RESOURCE_NOT_FOUND_MESSAGE,
    HOST_SUBSCRIPTION_REQUIRED_MESSAGE,
};
use crate::infra_inventory::{self, HostRetry, InventoryPlatform, KubernetesView};
use crate::live_clients::{enqueue_device_management_read_now, test_device_management_connection};
use crate::network_controller_device_add::{
    ask, assert_may_add, is_probe_attachable, AskRefusal, DeviceAddRequest,
    DEVICE_ADD_PROBE_NOT_ATTACHABLE,
};
use crate::network_parity::{
    discovery_import_row_to_view, evaluate_naming_rules_for_candidate,
    has_appliance_reported_in_7d, host_log_file_name, ip_matches_cidr, load_discovery_import_view,
    load_enabled_naming_rules, matches_network_pattern, normalize_mac_address,
    parse_delete_empty_site_ids, query_host_log_session_lines_from_clickhouse,
    query_usage_appliances_from_clickhouse, rank_and_filter_usage_appliances,
    redact_naming_preview_items, refile_appliance_traffic_in_clickhouse,
    request_network_site_rollups, run_discovery_import_job, validate_appliance_serial,
    NamingCandidate, SavedNamingRule, TrafficUsageApplianceRow, DELETE_EMPTY_SITES_REFUSED_MESSAGE,
    MAX_NETWORK_DEVICE_NAME_LEN, NETWORK_SITE_DELETE_PERMISSIONS,
};
use crate::network_rule_matching::{
    auto_import_rule_matches_host, AutoImportRuleCandidate, DiscoveredHostFacts,
};
use crate::shown_image_access::{build_pg_service, enrich_props_for_project};
use crate::state::{CoreDomainState, NetworkDiscoveryImportRecord, ResourceAiAgentRecord};
use crate::{
    assert_authenticated_project_member, assert_authenticated_project_principal,
    assert_authenticated_user, assert_credential_can_write, assert_permitted_in_project,
    assert_reads_project_records, assert_tenant_scoped, authenticate, no_store_json,
    parse_json_object, parse_uuid, refused_as, secret_hint, DomainError,
};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::table_permission::{
    assert_may_change_every_record, check_model_permissions, check_table_level_permissions,
    ModelPermissions, CLOUD_CONNECTION, CLOUD_RESOURCE, MONITOR, NETWORK_DEVICE,
    NETWORK_DEVICE_DISCOVERY_SCAN, NETWORK_DEVICE_NAMING_RULE, NETWORK_ENDPOINT,
};
use ou_db_pg::{DatabaseRequestType, InteractionProps};
use rand::RngCore;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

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
        // CloudResourceAPI, CloudConnectionAPI & DeviceManagementConnectionAPI
        .route(
            "/device-management-connection/test",
            post(device_management_connection_test),
        )
        .route(
            "/device-management-connection/{connectionId}/read-now",
            post(device_management_connection_read_now),
        )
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
pub(crate) type ProjectRequest = (String, InteractionProps, Map<String, Value>);

/// Helper authenticating a project-scoped request and optionally asserting write capability.
pub(crate) async fn auth_project_request(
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

/// Refuses a caller who may read no record of `table_name`, as a read with the caller's props
/// refuses them in Node (`TablePermission.checkTableLevelPermissions`).
fn assert_can_read(table_name: &str, props: &InteractionProps) -> Result<(), DomainError> {
    let table = find_table(table_name)
        .ok_or_else(|| DomainError::Internal(format!("No table {table_name} is known.")))?;
    let permissions = ModelPermissions::for_table(table);
    Ok(check_table_level_permissions(
        &permissions,
        props,
        DatabaseRequestType::Read,
    )?)
}

/// Refuses a caller who may not see the record `id` of `table_name`: `not_found`, as Node's
/// read of it with the caller's props has it, its labels and owners narrowing who may. A store
/// with no Postgres asks for the table alone.
async fn assert_can_see(
    state: &CoreDomainState,
    table_name: &str,
    id: &str,
    project_id: &str,
    props: &InteractionProps,
    not_found: &str,
) -> Result<(), DomainError> {
    assert_can_read(table_name, props)?;
    let (Some(pool), Some(table)) = (state.store.pg_pool(), find_table(table_name)) else {
        return Ok(());
    };
    let enriched = enrich_props_for_project(pool, props, project_id).await?;
    let config = &state.config;
    let service = build_pg_service(
        pool,
        &config.encryption_secret,
        config.previous_encryption_secret.as_deref(),
        config.billing_enabled,
    );
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(id));
    query.insert("projectId".to_string(), json!(project_id));
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let found = service
        .find_by(table, query, Some(&select), None, 0, 1, &enriched, false)
        .await?;
    if found.rows.is_empty() {
        return Err(DomainError::NotFound(not_found.to_string()));
    }
    Ok(())
}

/// The kinds of resource an AI agent runs for (`AiResourceType`), each with its table.
const RESOURCE_AI_TABLES: &[(&str, &str)] = &[
    ("dockerhost", "DockerHost"),
    ("podmanhost", "PodmanHost"),
    ("dockerswarmcluster", "DockerSwarmCluster"),
    ("proxmoxcluster", "ProxmoxCluster"),
    ("vmwarevcenter", "VMwareVCenter"),
    ("cephcluster", "CephCluster"),
    ("databaseserver", "DatabaseServer"),
    ("host", "Host"),
    ("awsaccount", "CloudAccount"),
    ("azuresubscription", "CloudAccount"),
    ("googlecloudproject", "CloudAccount"),
    ("cloudaccount", "CloudAccount"),
    ("openstackcloud", "OpenStackCloud"),
    ("xcpngpool", "XcpNgPool"),
];

/// The table of a kind of resource, whichever way the kind was spelled.
fn resource_ai_table(resource_type: &str) -> Option<&'static str> {
    let wanted = resource_type.replace(['-', '_', ' '], "").to_lowercase();
    RESOURCE_AI_TABLES
        .iter()
        .find(|(kind, _)| *kind == wanted)
        .map(|(_, table)| *table)
}

/// Refuses a caller who may not see the resource an AI agent runs for, or may not change it
/// when they ask for what changes it (`ResourceAiAccessAPI`).
async fn assert_can_reach_resource(
    state: &CoreDomainState,
    resource_type: &str,
    resource_id: &str,
    project_id: &str,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> Result<(), DomainError> {
    let table = resource_ai_table(resource_type).ok_or_else(|| {
        DomainError::BadData("OneUptime runs no AI agent for this kind of resource.".to_string())
    })?;
    check_dynamic_model_permission(table, props, op)?;
    assert_can_see(
        state,
        table,
        resource_id,
        project_id,
        props,
        "This resource was not found.",
    )
    .await
}

/// Refuses a person who may not hide discovered devices from the topology map, or show hidden
/// ones again (`DiscoveredDevices.assertCanChangeMap`).
fn assert_can_change_map(props: &InteractionProps, hides: bool) -> Result<(), DomainError> {
    let table = find_table("NetworkTopologySuppression")
        .ok_or_else(|| DomainError::Internal("No hidden devices are kept here.".to_string()))?;
    let (op, refusal) = if hides {
        (
            DatabaseRequestType::Create,
            "You may not hide devices from this project's topology map.",
        )
    } else {
        (
            DatabaseRequestType::Delete,
            "You may not show hidden devices on this project's topology map again.",
        )
    };
    refused_as(
        check_table_level_permissions(&ModelPermissions::for_table(table), props, op),
        refusal,
    )
}

/// Refuses a person who may not run a network rule over every device
/// (`NetworkRuleRun.assertCanRunRule`): they may change every rule of its kind, and make, or
/// change, every network device.
fn assert_can_run_rule(
    props: &InteractionProps,
    rule_table: &str,
    rules: &str,
    makes_devices: bool,
) -> Result<(), DomainError> {
    let table = find_table(rule_table)
        .ok_or_else(|| DomainError::Internal(format!("No table {rule_table} is known.")))?;
    assert_may_change_every_record(
        &ModelPermissions::for_table(table),
        props,
        DatabaseRequestType::Update,
        &format!("You do not have permission to run {rules}."),
        None,
    )?;
    let (write, message, missing) = if makes_devices {
        (
            DatabaseRequestType::Create,
            format!("You do not have permission to create network devices anywhere in this project, which running {rules} does."),
            "Create Network Device",
        )
    } else {
        (
            DatabaseRequestType::Update,
            format!("You do not have permission to edit every network device in this project, which running {rules} does."),
            "Edit Network Device",
        )
    };
    Ok(assert_may_change_every_record(
        &NETWORK_DEVICE,
        props,
        write,
        &message,
        Some(missing),
    )?)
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
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, true).await?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &NETWORK_DEVICE.names(DatabaseRequestType::Update),
        "Refreshing a network device needs permission to edit network devices.",
    )?;
    assert_can_see(
        &state,
        "NetworkDevice",
        &did,
        &project_id,
        &props,
        "This network device does not exist.",
    )
    .await?;

    if let (Some(pool), Ok(pid), Ok(dev_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(&did),
    ) {
        let row = sqlx::query(
            r#"SELECT nd."_id", nd."name",
                      COALESCE(nd."monitoringMethod", 'Probe') AS "monitoringMethod",
                      nd."probeId",
                      COALESCE(nd."isPollingEnabled", TRUE) AS "isPollingEnabled",
                      nd."refreshRequestedAt",
                      nd."serialNumber",
                      p."name" AS "probeName"
               FROM "NetworkDevice" nd
               LEFT JOIN "Probe" p ON p."_id" = nd."probeId" AND p."deletedAt" IS NULL
               WHERE nd."_id" = $1 AND nd."projectId" = $2 AND nd."deletedAt" IS NULL"#,
        )
        .bind(dev_uuid)
        .bind(pid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading network device: {e}")))?
        .ok_or_else(|| DomainError::NotFound("Network device not found.".to_string()))?;

        let method: String = row
            .try_get("monitoringMethod")
            .unwrap_or_else(|_| "Probe".to_string());
        if method.eq_ignore_ascii_case("Monitor") {
            return Err(DomainError::BadData(
                "This device is monitor-backed, so its status comes from its monitor rather than direct probe polling."
                    .to_string(),
            ));
        }

        let probe_id: Option<Uuid> = row.try_get("probeId").ok().flatten();
        let is_polling_enabled: bool = row.try_get("isPollingEnabled").unwrap_or(true);
        let probe_name: Option<String> = row.try_get("probeName").ok().flatten();
        let serial: Option<String> = row
            .try_get::<Option<String>, _>("serialNumber")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty());
        let prev_refresh: Option<DateTime<Utc>> = row.try_get("refreshRequestedAt").ok().flatten();

        let is_probe_reading = probe_id.is_some() && is_polling_enabled;
        let controller_name: Option<String> = if serial.is_some() {
            sqlx::query_scalar::<_, String>(
                r#"SELECT "name" FROM "NetworkControllerConnection"
                   WHERE "projectId" = $1 AND "isEnabled" = TRUE AND "deletedAt" IS NULL
                   ORDER BY "createdAt" ASC LIMIT 1"#,
            )
            .bind(pid)
            .fetch_optional(pool)
            .await
            .map_err(|e| {
                DomainError::Internal(format!("Failed checking controller connection: {e}"))
            })?
        } else {
            None
        };
        let is_controller_reading = controller_name.is_some();

        if !is_probe_reading && !is_controller_reading {
            let reason = if probe_id.is_none() {
                "Assign a probe to this device before refreshing it."
            } else {
                "Direct polling is turned off for this device. Enable polling to refresh it."
            };
            return Err(DomainError::BadData(reason.to_string()));
        }

        let now = Utc::now();
        let was_already_requested = prev_refresh
            .is_some_and(|prev| (now - prev).num_seconds() < 60 && (now - prev).num_seconds() >= 0);

        if !was_already_requested {
            sqlx::query(
                r#"UPDATE "NetworkDevice"
                   SET "refreshRequestedAt" = $2,
                       "nextPollAt" = to_timestamp(0),
                       "updatedAt" = $2
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(dev_uuid)
            .bind(now)
            .execute(pool)
            .await
            .map_err(|e| DomainError::Internal(format!("Failed requesting device refresh: {e}")))?;
        }

        let mut out = Map::new();
        out.insert(
            "requestedAt".to_string(),
            json!(prev_refresh
                .filter(|_| was_already_requested)
                .unwrap_or(now)
                .to_rfc3339_opts(SecondsFormat::Millis, true)),
        );
        out.insert("isProbeReading".to_string(), json!(is_probe_reading));
        if let Some(pn) = probe_name {
            out.insert("probeName".to_string(), json!(pn));
        }
        out.insert(
            "isControllerReading".to_string(),
            json!(is_controller_reading),
        );
        if let Some(cn) = controller_name {
            out.insert("controllerName".to_string(), json!(cn));
        }
        out.insert(
            "wasAlreadyRequested".to_string(),
            json!(was_already_requested),
        );
        return Ok(Json(Value::Object(out)));
    }

    let device = state
        .store
        .get_network_device(&project_id, &did)
        .await?
        .ok_or_else(|| DomainError::NotFound("Network device not found.".to_string()))?;
    let requested_at = DateTime::<Utc>::from_timestamp_millis(state.now_ms())
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    Ok(Json(json!({
        "requestedAt": requested_at,
        "isProbeReading": true,
        "isControllerReading": false,
        "wasAlreadyRequested": false,
        "networkDeviceId": device.id,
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
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_see(
        &state,
        "NetworkDevice",
        &did,
        &project_id,
        &props,
        "This network device does not exist.",
    )
    .await?;
    assert_can_read("Monitor", &props)?;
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
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_see(
        &state,
        "NetworkDevice",
        &did,
        &project_id,
        &props,
        "This network device does not exist.",
    )
    .await?;
    assert_can_read("Monitor", &props)?;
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
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("NetworkDevice", &props)?;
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
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("NetworkDevice", &props)?;
    let matrix = state.store.get_network_latency_matrix(&project_id).await?;
    Ok(Json(matrix))
}

async fn network_device_summary(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("NetworkDevice", &props)?;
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
        .map_err(|e| DomainError::Internal(format!("Failed counting down interfaces: {e}")))?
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
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("NetworkDevice", &props)?;

    if let (Some(pool), Ok(pid)) = (state.store.pg_pool(), Uuid::parse_str(&project_id)) {
        let device_rows = sqlx::query(
            r#"SELECT nd."_id", nd."name", nd."lastSeenAt",
                      COALESCE(nd."interfacesDown", 0) AS "interfacesDown",
                      nd."isReachable", nd."isSnmpReachable",
                      COALESCE(nd."monitoringMethod", 'Probe') AS "monitoringMethod",
                      nd."vendor",
                      ms."isOperationalState"
               FROM "NetworkDevice" nd
               LEFT JOIN "MonitorStatus" ms
                 ON ms."_id" = nd."currentMonitorStatusId" AND ms."deletedAt" IS NULL
               WHERE nd."projectId" = $1
                 AND nd."deletedAt" IS NULL
                 AND COALESCE(nd."isArchived", FALSE) = FALSE
               ORDER BY nd."name" ASC"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| {
            DomainError::Internal(format!("Failed loading network overview devices: {e}"))
        })?;

        let mut total = 0usize;
        let mut up = 0usize;
        let mut down = 0usize;
        let mut pending = 0usize;
        let mut snmp_failing = 0usize;
        let mut vendor_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut attention_devices: Vec<Value> = Vec::new();

        for row in device_rows {
            total += 1;
            let id: Uuid = row.try_get("_id").unwrap_or_else(|_| Uuid::nil());
            let name: String = row.try_get("name").unwrap_or_default();
            let last_seen_at: Option<DateTime<Utc>> = row.try_get("lastSeenAt").ok().flatten();
            let if_down: i32 = row.try_get("interfacesDown").unwrap_or(0);
            let is_reachable: Option<bool> = row.try_get("isReachable").ok().flatten();
            let is_snmp_ok: Option<bool> = row.try_get("isSnmpReachable").ok().flatten();
            let is_op: Option<bool> = row.try_get("isOperationalState").ok().flatten();
            let method: String = row
                .try_get("monitoringMethod")
                .unwrap_or_else(|_| "Probe".to_string());
            let is_monitor_backed = method.eq_ignore_ascii_case("Monitor");
            if let Ok(Some(v)) = row.try_get::<Option<String>, _>("vendor") {
                let trimmed = v.trim();
                if !trimmed.is_empty() {
                    *vendor_counts.entry(trimmed.to_string()).or_insert(0) += 1;
                }
            }

            let is_down = is_op == Some(false) || is_reachable == Some(false);
            let is_up = !is_down && (is_op == Some(true) || is_reachable == Some(true));
            if is_up {
                up += 1;
            } else if is_down {
                down += 1;
            } else {
                pending += 1;
            }
            let is_snmp_failing = is_snmp_ok == Some(false);
            if is_snmp_failing {
                snmp_failing += 1;
            }

            if (is_down || is_snmp_failing || if_down > 0) && attention_devices.len() < 25 {
                attention_devices.push(json!({
                    "_id": id.to_string(),
                    "name": name,
                    "lastSeenAt": last_seen_at.map(|d| d.to_rfc3339()),
                    "interfacesDown": if_down,
                    "isDown": is_down,
                    "isMonitorBacked": is_monitor_backed,
                    "isSnmpFailing": is_snmp_failing,
                }));
            }
        }

        let interfaces_down: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint
               FROM "NetworkInterface"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "isMonitored" = TRUE
                 AND "isOperationallyUp" = FALSE"#,
        )
        .bind(pid)
        .fetch_one(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed counting down interfaces: {e}")))?;

        let endpoint_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "NetworkEndpoint"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_one(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed counting endpoints: {e}")))?;

        let site_rows = sqlx::query(
            r#"SELECT ns."_id", ns."name", ns."siteType",
                      ms."name" AS "statusName",
                      ms."color" AS "statusColor",
                      ms."isOperationalState"
               FROM "NetworkSite" ns
               LEFT JOIN "MonitorStatus" ms
                 ON ms."_id" = ns."currentMonitorStatusId" AND ms."deletedAt" IS NULL
               WHERE ns."projectId" = $1 AND ns."deletedAt" IS NULL
               ORDER BY ns."name" ASC"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed loading overview sites: {e}")))?;

        let site_count = site_rows.len();
        let mut unhealthy_site_count = 0usize;
        let mut attention_sites: Vec<Value> = Vec::new();
        for sr in site_rows {
            let is_op: Option<bool> = sr.try_get("isOperationalState").ok().flatten();
            if is_op == Some(false) {
                unhealthy_site_count += 1;
                if attention_sites.len() < 25 {
                    let id: Uuid = sr.try_get("_id").unwrap_or_else(|_| Uuid::nil());
                    attention_sites.push(json!({
                        "_id": id.to_string(),
                        "name": sr.try_get::<String, _>("name").unwrap_or_default(),
                        "siteType": sr.try_get::<Option<String>, _>("siteType").ok().flatten(),
                        "statusName": sr.try_get::<Option<String>, _>("statusName").ok().flatten(),
                        "statusColor": sr.try_get::<Option<String>, _>("statusColor").ok().flatten(),
                    }));
                }
            }
        }

        let mut vendors: Vec<(String, usize)> = vendor_counts.into_iter().collect();
        vendors.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let vendors_json: Vec<Value> = vendors
            .into_iter()
            .take(15)
            .map(|(vendor, count)| json!({ "vendor": vendor, "count": count }))
            .collect();

        return Ok(Json(json!({
            "fleet": {
                "total": total,
                "up": up,
                "down": down,
                "pending": pending,
                "interfacesDown": interfaces_down,
                "snmpFailing": snmp_failing,
            },
            "siteCount": site_count,
            "unhealthySiteCount": unhealthy_site_count,
            "endpointCount": endpoint_count,
            "vendors": vendors_json,
            "attentionDevices": attention_devices,
            "attentionSites": attention_sites,
        })));
    }

    let devices = state.store.list_network_devices(&project_id).await?;
    let sites = state.store.list_network_sites(&project_id).await?;
    let up = devices.iter().filter(|d| d.status == "Up").count();
    let down = devices.iter().filter(|d| d.status == "Down").count();
    let pending = devices.len().saturating_sub(up + down);
    let attention_devices: Vec<Value> = devices
        .iter()
        .filter(|d| d.status == "Down")
        .map(|d| {
            json!({
                "_id": d.id,
                "name": d.name,
                "lastSeenAt": Value::Null,
                "interfacesDown": 0,
                "isDown": true,
                "isMonitorBacked": false,
                "isSnmpFailing": false,
            })
        })
        .collect();
    Ok(Json(json!({
        "fleet": {
            "total": devices.len(),
            "up": up,
            "down": down,
            "pending": pending,
            "interfacesDown": 0,
            "snmpFailing": 0,
        },
        "siteCount": sites.len(),
        "unhealthySiteCount": 0,
        "endpointCount": 0,
        "vendors": [],
        "attentionDevices": attention_devices,
        "attentionSites": [],
    })))
}

async fn network_site_children(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("NetworkSite", &props)?;
    let parent_id_raw = payload
        .get("siteId")
        .or_else(|| payload.get("parentSiteId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let (Some(pool), Ok(pid)) = (state.store.pg_pool(), Uuid::parse_str(&project_id)) {
        let parent_uuid = parent_id_raw
            .map(|s| {
                parse_uuid(s, "Invalid siteId.").and_then(|u| {
                    Uuid::parse_str(&u)
                        .map_err(|_| DomainError::BadData("Invalid siteId.".to_string()))
                })
            })
            .transpose()?;

        // Load all project sites to build breadcrumb, descendant device counts, and child views cleanly.
        let site_rows = sqlx::query(
            r#"SELECT ns."_id", ns."name", ns."siteType", ns."networkSiteTypeId",
                      ns."parentSiteId", ns."materializedPath", COALESCE(ns."depth", 0) AS "depth",
                      ns."currentMonitorStatusId",
                      ms."name" AS "statusName", ms."color" AS "statusColor",
                      ms."isOperationalState",
                      COALESCE(nst."isUnitLevel", FALSE) AS "isUnitLevel"
               FROM "NetworkSite" ns
               LEFT JOIN "MonitorStatus" ms
                 ON ms."_id" = ns."currentMonitorStatusId" AND ms."deletedAt" IS NULL
               LEFT JOIN "NetworkSiteType" nst
                 ON nst."_id" = ns."networkSiteTypeId" AND nst."deletedAt" IS NULL
               WHERE ns."projectId" = $1 AND ns."deletedAt" IS NULL
               ORDER BY ns."name" ASC"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading network sites: {e}")))?;

        struct SiteRowInfo {
            id: Uuid,
            name: String,
            site_type: Option<String>,
            network_site_type_id: Option<Uuid>,
            parent_site_id: Option<Uuid>,
            depth: i32,
            is_unit_level: bool,
            status_json: Value,
        }

        let mut by_id: HashMap<Uuid, SiteRowInfo> = HashMap::new();
        let mut children_of: HashMap<Option<Uuid>, Vec<Uuid>> = HashMap::new();
        for sr in site_rows {
            let Ok(id) = sr.try_get::<Uuid, _>("_id") else {
                continue;
            };
            let parent: Option<Uuid> = sr.try_get("parentSiteId").ok().flatten();
            let st_id: Option<Uuid> = sr.try_get("currentMonitorStatusId").ok().flatten();
            let status_json = match st_id {
                Some(sid) => json!({
                    "id": sid.to_string(),
                    "name": sr.try_get::<Option<String>, _>("statusName").ok().flatten().unwrap_or_default(),
                    "color": sr.try_get::<Option<String>, _>("statusColor").ok().flatten().unwrap_or_else(|| "#6b7280".to_string()),
                    "isOperationalState": sr.try_get::<Option<bool>, _>("isOperationalState").ok().flatten().unwrap_or(false),
                }),
                None => Value::Null,
            };
            children_of.entry(parent).or_default().push(id);
            by_id.insert(
                id,
                SiteRowInfo {
                    id,
                    name: sr.try_get("name").unwrap_or_default(),
                    site_type: sr.try_get("siteType").ok().flatten(),
                    network_site_type_id: sr.try_get("networkSiteTypeId").ok().flatten(),
                    parent_site_id: parent,
                    depth: sr.try_get("depth").unwrap_or(0),
                    is_unit_level: sr.try_get("isUnitLevel").unwrap_or(false),
                    status_json,
                },
            );
        }

        // Direct device counts & status stats by siteId.
        let dev_rows = sqlx::query(
            r#"SELECT nd."siteId",
                      ms."isOperationalState",
                      nd."isReachable"
               FROM "NetworkDevice" nd
               LEFT JOIN "MonitorStatus" ms
                 ON ms."_id" = nd."currentMonitorStatusId" AND ms."deletedAt" IS NULL
               WHERE nd."projectId" = $1
                 AND nd."deletedAt" IS NULL
                 AND COALESCE(nd."isArchived", FALSE) = FALSE"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading site device stats: {e}")))?;

        let mut own_counts: HashMap<Option<Uuid>, (usize, usize, usize, usize)> = HashMap::new();
        for dr in dev_rows {
            let sid: Option<Uuid> = dr.try_get("siteId").ok().flatten();
            let is_op: Option<bool> = dr.try_get("isOperationalState").ok().flatten();
            let is_reach: Option<bool> = dr.try_get("isReachable").ok().flatten();
            let entry = own_counts.entry(sid).or_insert((0, 0, 0, 0));
            entry.0 += 1;
            if is_op == Some(false) || is_reach == Some(false) {
                entry.2 += 1;
            } else if is_op == Some(true) || is_reach == Some(true) {
                entry.1 += 1;
            } else {
                entry.3 += 1;
            }
        }

        // Build breadcrumb from parent_uuid upward.
        let mut breadcrumb: Vec<Value> = Vec::new();
        let mut walk = parent_uuid;
        let mut seen = HashSet::new();
        while let Some(cur_id) = walk {
            if !seen.insert(cur_id) {
                break;
            }
            let Some(info) = by_id.get(&cur_id) else {
                break;
            };
            breadcrumb.push(json!({
                "id": info.id.to_string(),
                "name": info.name,
                "siteType": info.site_type,
                "isUnitLevel": info.is_unit_level,
            }));
            walk = info.parent_site_id;
        }
        breadcrumb.reverse();

        // Helper to compute recursive (deviceCount, unhealthyCount) for a site subtree.
        let subtree_totals = |root: Uuid| -> (usize, usize) {
            let mut total_d = 0usize;
            let mut down_d = 0usize;
            let mut stack = vec![root];
            let mut visited = HashSet::new();
            while let Some(s) = stack.pop() {
                if !visited.insert(s) {
                    continue;
                }
                if let Some(&(t, _, d, _)) = own_counts.get(&Some(s)) {
                    total_d += t;
                    down_d += d;
                }
                if let Some(kids) = children_of.get(&Some(s)) {
                    stack.extend(kids.iter().copied());
                }
            }
            (total_d, down_d)
        };

        let child_ids = children_of.get(&parent_uuid).cloned().unwrap_or_default();
        let child_set: HashSet<Uuid> = child_ids.iter().copied().collect();
        let children: Vec<Value> = child_ids
            .iter()
            .filter_map(|cid| {
                let info = by_id.get(cid)?;
                let own = own_counts.get(&Some(*cid)).copied().unwrap_or((0, 0, 0, 0));
                let (sub_total, sub_down) = subtree_totals(*cid);
                let direct_kids = children_of.get(&Some(*cid)).map_or(0, Vec::len);
                Some(json!({
                    "id": info.id.to_string(),
                    "name": info.name,
                    "siteType": info.site_type,
                    "networkSiteTypeId": info.network_site_type_id.map(|u| u.to_string()),
                    "isUnitLevel": info.is_unit_level,
                    "depth": info.depth,
                    "currentMonitorStatus": info.status_json,
                    "childCount": direct_kids,
                    "deviceCount": sub_total,
                    "ownDeviceCount": own.0,
                    "unhealthyDeviceCount": sub_down,
                }))
            })
            .collect();

        // Links between sibling children.
        let link_rows = if child_ids.is_empty() {
            Vec::new()
        } else {
            sqlx::query(
                r#"SELECT "_id", "name", "fromSiteId", "toSiteId", "monitorId"
                   FROM "NetworkSiteLink"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
                     AND "fromSiteId" = ANY($2) AND "toSiteId" = ANY($2)"#,
            )
            .bind(pid)
            .bind(&child_ids)
            .fetch_all(pool)
            .await
            .map_err(|e| DomainError::Internal(format!("Failed reading site links: {e}")))?
        };
        let links: Vec<Value> = link_rows
            .into_iter()
            .filter_map(|lr| {
                let from_id: Uuid = lr.try_get("fromSiteId").ok()?;
                let to_id: Uuid = lr.try_get("toSiteId").ok()?;
                if !child_set.contains(&from_id) || !child_set.contains(&to_id) {
                    return None;
                }
                Some(json!({
                    "id": lr.try_get::<Uuid, _>("_id").ok()?.to_string(),
                    "name": lr.try_get::<Option<String>, _>("name").ok().flatten(),
                    "fromSiteId": from_id.to_string(),
                    "toSiteId": to_id.to_string(),
                    "monitorId": lr.try_get::<Option<Uuid>, _>("monitorId").ok().flatten().map(|u| u.to_string()),
                }))
            })
            .collect();

        let (own_t, own_u, own_d, own_p) = own_counts
            .get(&parent_uuid)
            .copied()
            .unwrap_or((0, 0, 0, 0));

        return Ok(Json(json!({
            "breadcrumb": breadcrumb,
            "children": children,
            "links": links,
            "ownDeviceStats": {
                "total": own_t,
                "up": own_u,
                "down": own_d,
                "pending": own_p,
            },
            "deviceScope": if parent_uuid.is_some() { "site" } else { "unassigned" },
            "childrenTruncated": false,
            "descendantCountsTruncated": false,
        })));
    }

    let sites = state.store.list_network_sites(&project_id).await?;
    let devices = state.store.list_network_devices(&project_id).await?;
    let children: Vec<Value> = sites
        .iter()
        .filter(|s| s.parent_site_id.as_deref() == parent_id_raw)
        .map(|s| {
            let own_count = devices
                .iter()
                .filter(|d| d.site_id.as_deref() == Some(s.id.as_str()))
                .count();
            json!({
                "id": s.id,
                "name": s.name,
                "siteType": Value::Null,
                "isUnitLevel": false,
                "depth": if s.parent_site_id.is_some() { 1 } else { 0 },
                "currentMonitorStatus": Value::Null,
                "childCount": sites.iter().filter(|c| c.parent_site_id.as_deref() == Some(s.id.as_str())).count(),
                "deviceCount": own_count,
                "ownDeviceCount": own_count,
                "unhealthyDeviceCount": devices.iter().filter(|d| d.site_id.as_deref() == Some(s.id.as_str()) && d.status == "Down").count(),
            })
        })
        .collect();
    let own_devs: Vec<_> = devices
        .iter()
        .filter(|d| d.site_id.as_deref() == parent_id_raw)
        .collect();
    let own_up = own_devs.iter().filter(|d| d.status == "Up").count();
    let own_down = own_devs.iter().filter(|d| d.status == "Down").count();
    let own_pending = own_devs.len().saturating_sub(own_up + own_down);
    Ok(Json(json!({
        "breadcrumb": [],
        "children": children,
        "links": [],
        "ownDeviceStats": {
            "total": own_devs.len(),
            "up": own_up,
            "down": own_down,
            "pending": own_pending,
        },
        "deviceScope": if parent_id_raw.is_some() { "site" } else { "unassigned" },
        "childrenTruncated": false,
        "descendantCountsTruncated": false,
    })))
}

async fn network_site_map(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("NetworkSite", &props)?;
    let mode = payload
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("sites");

    if let (Some(pool), Ok(pid)) = (state.store.pg_pool(), Uuid::parse_str(&project_id)) {
        let rows = sqlx::query(
            r#"SELECT ns."_id", ns."name", ns."siteType",
                      ns."latitude"::double precision AS "latitude",
                      ns."longitude"::double precision AS "longitude",
                      ns."currentMonitorStatusId",
                      ms."name" AS "statusName", ms."color" AS "statusColor",
                      ms."isOperationalState",
                      (SELECT COUNT(*)::bigint FROM "NetworkDevice" nd
                       WHERE nd."siteId" = ns."_id" AND nd."deletedAt" IS NULL
                         AND COALESCE(nd."isArchived", FALSE) = FALSE) AS "deviceCount"
               FROM "NetworkSite" ns
               LEFT JOIN "MonitorStatus" ms
                 ON ms."_id" = ns."currentMonitorStatusId" AND ms."deletedAt" IS NULL
               WHERE ns."projectId" = $1 AND ns."deletedAt" IS NULL
               ORDER BY ns."name" ASC
               LIMIT 1000"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading network site map: {e}")))?;

        let mut placed = Vec::new();
        let mut unplaced = Vec::new();
        let mut placed_ids = HashSet::new();
        for r in rows {
            let Ok(id) = r.try_get::<Uuid, _>("_id") else {
                continue;
            };
            let name: String = r.try_get("name").unwrap_or_default();
            let site_type: Option<String> = r.try_get("siteType").ok().flatten();
            let lat: Option<f64> = r.try_get("latitude").ok().flatten();
            let lng: Option<f64> = r.try_get("longitude").ok().flatten();
            let dev_count: i64 = r.try_get("deviceCount").unwrap_or(0);
            let st_id: Option<Uuid> = r.try_get("currentMonitorStatusId").ok().flatten();
            let status_json = match st_id {
                Some(sid) => json!({
                    "id": sid.to_string(),
                    "name": r.try_get::<Option<String>, _>("statusName").ok().flatten().unwrap_or_default(),
                    "color": r.try_get::<Option<String>, _>("statusColor").ok().flatten().unwrap_or_else(|| "#6b7280".to_string()),
                    "isOperationalState": r.try_get::<Option<bool>, _>("isOperationalState").ok().flatten().unwrap_or(false),
                }),
                None => Value::Null,
            };
            match (lat, lng) {
                (Some(la), Some(lo)) => {
                    placed_ids.insert(id);
                    placed.push(json!({
                        "id": id.to_string(),
                        "name": name,
                        "siteType": site_type,
                        "latitude": la,
                        "longitude": lo,
                        "currentMonitorStatus": status_json,
                        "deviceCount": dev_count,
                    }));
                }
                _ => {
                    unplaced.push(json!({
                        "id": id.to_string(),
                        "name": name,
                        "siteType": site_type,
                        "currentMonitorStatus": status_json,
                        "deviceCount": dev_count,
                    }));
                }
            }
        }

        let link_rows = sqlx::query(
            r#"SELECT "_id", "name", "fromSiteId", "toSiteId", "monitorId"
               FROM "NetworkSiteLink"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading site map links: {e}")))?;

        let links: Vec<Value> = link_rows
            .into_iter()
            .filter_map(|lr| {
                let from_id: Uuid = lr.try_get("fromSiteId").ok()?;
                let to_id: Uuid = lr.try_get("toSiteId").ok()?;
                if !placed_ids.contains(&from_id) || !placed_ids.contains(&to_id) {
                    return None;
                }
                Some(json!({
                    "id": lr.try_get::<Uuid, _>("_id").ok()?.to_string(),
                    "name": lr.try_get::<Option<String>, _>("name").ok().flatten(),
                    "fromSiteId": from_id.to_string(),
                    "toSiteId": to_id.to_string(),
                    "monitorId": lr.try_get::<Option<Uuid>, _>("monitorId").ok().flatten().map(|u| u.to_string()),
                }))
            })
            .collect();

        return Ok(Json(json!({
            "mode": mode,
            "sites": placed,
            "links": links,
            "unplacedSites": unplaced,
            "isTruncated": false,
        })));
    }

    let sites = state.store.list_network_sites(&project_id).await?;
    let mut placed = Vec::new();
    let mut unplaced = Vec::new();
    for s in sites {
        match (s.latitude, s.longitude) {
            (Some(lat), Some(lng)) => placed.push(json!({
                "id": s.id,
                "name": s.name,
                "latitude": lat,
                "longitude": lng,
                "currentMonitorStatus": Value::Null,
                "deviceCount": 0,
            })),
            _ => unplaced.push(json!({
                "id": s.id,
                "name": s.name,
                "currentMonitorStatus": Value::Null,
                "deviceCount": 0,
            })),
        }
    }
    Ok(Json(json!({
        "mode": mode,
        "sites": placed,
        "links": [],
        "unplacedSites": unplaced,
        "isTruncated": false,
    })))
}

async fn network_site_search(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("NetworkSite", &props)?;
    let q = payload
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if q.is_empty() {
        return Ok(Json(json!({
            "results": [],
            "isTruncated": false,
        })));
    }

    if let (Some(pool), Ok(pid)) = (state.store.pg_pool(), Uuid::parse_str(&project_id)) {
        let rows = sqlx::query(
            r#"SELECT ns."_id", ns."name", ns."siteType", ns."parentSiteId",
                      ns."currentMonitorStatusId",
                      ms."name" AS "statusName", ms."color" AS "statusColor",
                      ms."isOperationalState",
                      COALESCE(nst."isUnitLevel", FALSE) AS "isUnitLevel"
               FROM "NetworkSite" ns
               LEFT JOIN "MonitorStatus" ms
                 ON ms."_id" = ns."currentMonitorStatusId" AND ms."deletedAt" IS NULL
               LEFT JOIN "NetworkSiteType" nst
                 ON nst."_id" = ns."networkSiteTypeId" AND nst."deletedAt" IS NULL
               WHERE ns."projectId" = $1 AND ns."deletedAt" IS NULL
               ORDER BY ns."name" ASC"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed searching network sites: {e}")))?;

        let mut name_parent: HashMap<Uuid, (String, Option<Uuid>)> = HashMap::new();
        for r in &rows {
            if let Ok(id) = r.try_get::<Uuid, _>("_id") {
                name_parent.insert(
                    id,
                    (
                        r.try_get("name").unwrap_or_default(),
                        r.try_get("parentSiteId").ok().flatten(),
                    ),
                );
            }
        }

        let mut results = Vec::new();
        let mut truncated = false;
        for r in rows {
            let name: String = r.try_get("name").unwrap_or_default();
            if !name.to_ascii_lowercase().contains(&q) {
                continue;
            }
            if results.len() >= 50 {
                truncated = true;
                break;
            }
            let Ok(id) = r.try_get::<Uuid, _>("_id") else {
                continue;
            };
            let mut path_parts = Vec::new();
            let mut cur = r.try_get::<Option<Uuid>, _>("parentSiteId").ok().flatten();
            let mut guard = HashSet::new();
            while let Some(pid_cur) = cur {
                if !guard.insert(pid_cur) {
                    break;
                }
                if let Some((pname, pparent)) = name_parent.get(&pid_cur) {
                    path_parts.push(pname.clone());
                    cur = *pparent;
                } else {
                    break;
                }
            }
            path_parts.reverse();
            let st_id: Option<Uuid> = r.try_get("currentMonitorStatusId").ok().flatten();
            let status_json = match st_id {
                Some(sid) => json!({
                    "id": sid.to_string(),
                    "name": r.try_get::<Option<String>, _>("statusName").ok().flatten().unwrap_or_default(),
                    "color": r.try_get::<Option<String>, _>("statusColor").ok().flatten().unwrap_or_else(|| "#6b7280".to_string()),
                    "isOperationalState": r.try_get::<Option<bool>, _>("isOperationalState").ok().flatten().unwrap_or(false),
                }),
                None => Value::Null,
            };
            results.push(json!({
                "id": id.to_string(),
                "name": name,
                "siteType": r.try_get::<Option<String>, _>("siteType").ok().flatten(),
                "isUnitLevel": r.try_get::<bool, _>("isUnitLevel").unwrap_or(false),
                "path": path_parts,
                "currentMonitorStatus": status_json,
            }));
        }

        return Ok(Json(json!({
            "results": results,
            "isTruncated": truncated,
        })));
    }

    let sites = state.store.list_network_sites(&project_id).await?;
    let hits: Vec<Value> = sites
        .iter()
        .filter(|s| s.name.to_ascii_lowercase().contains(&q))
        .map(|s| {
            let mut path = Vec::new();
            if let Some(pid_str) = &s.parent_site_id {
                if let Some(parent) = sites.iter().find(|p| p.id == *pid_str) {
                    path.push(parent.name.clone());
                }
            }
            json!({
                "id": s.id,
                "name": s.name,
                "siteType": Value::Null,
                "isUnitLevel": false,
                "path": path,
                "currentMonitorStatus": Value::Null,
            })
        })
        .collect();
    Ok(Json(json!({
        "results": hits,
        "isTruncated": false,
    })))
}

async fn network_site_maintenance_windows(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("NetworkSite", &props)?;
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
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("NetworkSite", &props)?;

    if let (Some(pool), Ok(pid)) = (state.store.pg_pool(), Uuid::parse_str(&project_id)) {
        let rows = sqlx::query(
            r#"SELECT ns."currentMonitorStatusId", ms."isOperationalState"
               FROM "NetworkSite" ns
               LEFT JOIN "MonitorStatus" ms
                 ON ms."_id" = ns."currentMonitorStatusId" AND ms."deletedAt" IS NULL
               WHERE ns."projectId" = $1 AND ns."deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading network site summary: {e}")))?;

        let total_sites = rows.len();
        let mut unhealthy_sites = 0usize;
        let mut sites_with_no_data = 0usize;
        let mut unhealthy_status_ids: BTreeSet<String> = BTreeSet::new();
        for r in rows {
            let st_id: Option<Uuid> = r.try_get("currentMonitorStatusId").ok().flatten();
            let is_op: Option<bool> = r.try_get("isOperationalState").ok().flatten();
            match (st_id, is_op) {
                (None, _) => sites_with_no_data += 1,
                (Some(sid), Some(false)) => {
                    unhealthy_sites += 1;
                    unhealthy_status_ids.insert(sid.to_string());
                }
                _ => {}
            }
        }

        let devices_without_site: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "NetworkDevice"
               WHERE "projectId" = $1
                 AND "siteId" IS NULL
                 AND "deletedAt" IS NULL
                 AND COALESCE("isArchived", FALSE) = FALSE"#,
        )
        .bind(pid)
        .fetch_one(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed counting unassigned devices: {e}")))?;

        return Ok(Json(json!({
            "totalSites": total_sites,
            "unhealthySites": unhealthy_sites,
            "sitesWithNoData": sites_with_no_data,
            "devicesWithoutSite": devices_without_site,
            "unhealthyStatusIds": unhealthy_status_ids.into_iter().collect::<Vec<_>>(),
        })));
    }

    let sites = state.store.list_network_sites(&project_id).await?;
    let devices = state.store.list_network_devices(&project_id).await?;
    let devices_without_site = devices.iter().filter(|d| d.site_id.is_none()).count();
    Ok(Json(json!({
        "totalSites": sites.len(),
        "unhealthySites": 0,
        "sitesWithNoData": sites.len(),
        "devicesWithoutSite": devices_without_site,
        "unhealthyStatusIds": [],
    })))
}

async fn network_site_device_counts(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("NetworkSite", &props)?;

    if let (Some(pool), Ok(pid)) = (state.store.pg_pool(), Uuid::parse_str(&project_id)) {
        let rows: Vec<(Uuid, i64)> = sqlx::query_as(
            r#"SELECT "siteId", COUNT(*)::bigint
               FROM "NetworkDevice"
               WHERE "projectId" = $1
                 AND "siteId" IS NOT NULL
                 AND "deletedAt" IS NULL
                 AND COALESCE("isArchived", FALSE) = FALSE
               GROUP BY "siteId"
               ORDER BY "siteId" ASC"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading site device counts: {e}")))?;

        let counts: Vec<Value> = rows
            .into_iter()
            .map(|(sid, cnt)| json!({ "siteId": sid.to_string(), "deviceCount": cnt }))
            .collect();
        return Ok(Json(json!({ "counts": counts })));
    }

    let devices = state.store.list_network_devices(&project_id).await?;
    let mut counts_map: BTreeMap<String, usize> = BTreeMap::new();
    for d in devices {
        if let Some(sid) = d.site_id {
            *counts_map.entry(sid).or_insert(0) += 1;
        }
    }
    let counts: Vec<Value> = counts_map
        .into_iter()
        .map(|(sid, cnt)| json!({ "siteId": sid, "deviceCount": cnt }))
        .collect();
    Ok(Json(json!({ "counts": counts })))
}

async fn network_site_empty_sites(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("NetworkSite", &props)?;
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

    if let (Some(pool), Ok(pid), Ok(scan_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(&sid),
    ) {
        let existing: Option<String> = sqlx::query_scalar(
            r#"SELECT "status" FROM "NetworkDeviceDiscoveryScan"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(scan_uuid)
        .bind(pid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading discovery scan: {e}")))?;

        let Some(current_status) = existing else {
            return Err(DomainError::NotFound(
                "Discovery scan not found.".to_string(),
            ));
        };
        if current_status.eq_ignore_ascii_case("Running") {
            return Err(DomainError::BadData(
                "This discovery scan is already running.".to_string(),
            ));
        }

        let actor_user_id = props
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s.trim()).ok());
        sqlx::query(
            r#"UPDATE "NetworkDeviceDiscoveryScan"
               SET "status" = 'Pending',
                   "statusMessage" = NULL,
                   "startedAt" = NULL,
                   "completedAt" = NULL,
                   "runRequestedAt" = NOW(),
                   "runRequestedByUserId" = $3,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(scan_uuid)
        .bind(pid)
        .bind(actor_user_id)
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed queueing discovery scan: {e}")))?;
    }

    Ok(Json(json!({
        "projectId": project_id,
        "scanId": sid,
        "status": "Pending",
    })))
}

async fn create_discovery_import(
    state: Arc<CoreDomainState>,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
    source: &str,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, true).await?;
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

    let scan_id_opt = payload
        .get("scanId")
        .or_else(|| payload.get("networkDeviceDiscoveryScanId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| parse_uuid(s, "Invalid scanId."))
        .transpose()?;

    if source == "scan" && scan_id_opt.is_none() {
        return Err(DomainError::BadData("scanId is required.".to_string()));
    }

    if let (Some(pool), Ok(pid)) = (state.store.pg_pool(), Uuid::parse_str(&project_id)) {
        let mut settings = payload
            .get("settings")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        settings.insert("source".to_string(), json!(source));

        // Resolve hosts from scan, discovered endpoints, or existing devices.
        let mut hosts: Vec<Value> = payload
            .get("hosts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let scan_uuid = scan_id_opt.as_deref().and_then(|s| Uuid::parse_str(s).ok());
        if source == "scan" {
            let sid_uuid =
                scan_uuid.ok_or_else(|| DomainError::BadData("Invalid scanId.".to_string()))?;
            let scan_row = sqlx::query(
                r#"SELECT "probeId", "discoveredDevices"
                   FROM "NetworkDeviceDiscoveryScan"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(sid_uuid)
            .bind(pid)
            .fetch_optional(pool)
            .await
            .map_err(|e| DomainError::Internal(format!("Failed reading scan: {e}")))?
            .ok_or_else(|| DomainError::NotFound("Discovery scan not found.".to_string()))?;

            if !settings.contains_key("probeId") {
                if let Ok(Some(probe_id)) = scan_row.try_get::<Option<Uuid>, _>("probeId") {
                    settings.insert("probeId".to_string(), json!(probe_id.to_string()));
                }
            }
            if hosts.is_empty() {
                let all_discovered: Vec<Value> = scan_row
                    .try_get::<Option<Value>, _>("discoveredDevices")
                    .ok()
                    .flatten()
                    .and_then(|v| v.as_array().cloned())
                    .unwrap_or_default();
                let requested_ips: HashSet<String> = payload
                    .get("ipAddresses")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(|s| s.trim().to_ascii_lowercase())
                            .collect()
                    })
                    .unwrap_or_default();
                hosts = if requested_ips.is_empty() {
                    all_discovered
                } else {
                    all_discovered
                        .into_iter()
                        .filter(|h| {
                            h.get("ipAddress")
                                .or_else(|| h.get("hostname"))
                                .and_then(Value::as_str)
                                .is_some_and(|ip| {
                                    requested_ips.contains(&ip.trim().to_ascii_lowercase())
                                })
                        })
                        .collect()
                };
            }
        } else if source == "discovered-devices" && hosts.is_empty() {
            let endpoint_ids: Vec<Uuid> = payload
                .get("endpointIds")
                .or_else(|| payload.get("ids"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .filter_map(|s| Uuid::parse_str(s.trim()).ok())
                        .collect()
                })
                .unwrap_or_default();
            if !endpoint_ids.is_empty() {
                let ep_rows = sqlx::query(
                    r#"SELECT "_id", "ipAddress", "hostname", "macAddress", "vendor", "siteId"
                       FROM "NetworkEndpoint"
                       WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .bind(&endpoint_ids)
                .fetch_all(pool)
                .await
                .map_err(|e| {
                    DomainError::Internal(format!("Failed reading discovered devices: {e}"))
                })?;
                for ep in ep_rows {
                    let ip: Option<String> = ep.try_get("ipAddress").ok().flatten();
                    let hn: Option<String> = ep.try_get("hostname").ok().flatten();
                    let mac: Option<String> = ep.try_get("macAddress").ok().flatten();
                    let vendor: Option<String> = ep.try_get("vendor").ok().flatten();
                    hosts.push(json!({
                        "ipAddress": ip.or_else(|| hn.clone()).unwrap_or_default(),
                        "sysName": hn,
                        "macAddress": mac,
                        "vendor": vendor,
                    }));
                }
            }
        } else if source == "devices" && hosts.is_empty() {
            let device_ids: Vec<Uuid> = payload
                .get("deviceIds")
                .or_else(|| payload.get("networkDeviceIds"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .filter_map(|s| Uuid::parse_str(s.trim()).ok())
                        .collect()
                })
                .unwrap_or_default();
            if !device_ids.is_empty() {
                let dev_rows = sqlx::query(
                    r#"SELECT "_id", "name", "hostname", "probeId"
                       FROM "NetworkDevice"
                       WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .bind(&device_ids)
                .fetch_all(pool)
                .await
                .map_err(|e| {
                    DomainError::Internal(format!("Failed reading network devices: {e}"))
                })?;
                for d in dev_rows {
                    let did: Uuid = d.try_get("_id").unwrap_or_else(|_| Uuid::nil());
                    let name: String = d.try_get("name").unwrap_or_default();
                    let hn: String = d.try_get("hostname").unwrap_or_default();
                    let probe_id: Option<Uuid> = d.try_get("probeId").ok().flatten();
                    hosts.push(json!({
                        "deviceId": did.to_string(),
                        "name": name,
                        "ipAddress": hn,
                        "probeId": probe_id.map(|u| u.to_string()),
                    }));
                }
            }
        }

        let template_name: Option<String> = if let Some(tid) = settings
            .get("monitorTemplateId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok())
        {
            sqlx::query_scalar::<_, String>(
                r#"SELECT "templateName" FROM "MonitorTemplate"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(tid)
            .bind(pid)
            .fetch_optional(pool)
            .await
            .map_err(|e| DomainError::Internal(format!("Failed reading monitor template: {e}")))?
        } else {
            None
        };

        let import_id = Uuid::new_v4();
        let actor_user_id = props
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s.trim()).ok());
        let total = hosts.len();
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceDiscoveryImport" (
                   "_id", "projectId", "networkDeviceDiscoveryScanId", "status",
                   "settings", "hosts", "results", "progress",
                   "monitorTemplateName", "resumeCount", "createdByUserId",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES (
                   $1, $2, $3, 'Queued',
                   $4, $5, '{}'::jsonb, $6,
                   $7, 0, $8,
                   1, 'User', NOW(), NOW()
               )"#,
        )
        .bind(import_id)
        .bind(pid)
        .bind(scan_uuid)
        .bind(Value::Object(settings))
        .bind(Value::Array(hosts))
        .bind(json!({ "total": total, "processed": 0 }))
        .bind(&template_name)
        .bind(actor_user_id)
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed creating discovery import: {e}")))?;

        let view = run_discovery_import_job(pool, import_id)
            .await
            .map_err(|e| DomainError::Internal(format!("Failed running discovery import: {e}")))?;
        return Ok(Json(json!({ "import": view })));
    }

    let created = NetworkDiscoveryImportRecord {
        id: Uuid::new_v4().to_string(),
        project_id,
        scan_id: scan_id_opt,
        is_of_devices: source == "devices",
        status: "Queued".to_string(),
        imported_count: 0,
        retry_count: 0,
        retry_of_import_id: None,
        resume_count: 0,
        created_at_ms: state.now_ms(),
    };
    state.store.upsert_discovery_import(created.clone()).await?;
    Ok(Json(json!({ "import": created })))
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
    if let (Some(pool), Ok(imp_uuid)) = (state.store.pg_pool(), Uuid::parse_str(&iid)) {
        if let Ok(Some(view)) = load_discovery_import_view(pool, imp_uuid).await {
            return Ok(Json(json!({ "import": view })));
        }
    }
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
    if let (Some(pool), Ok(pid), Ok(scan_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(&sid),
    ) {
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "networkDeviceDiscoveryScanId", "status",
                      "settings", "results", "progress", "monitorTemplateName", "error",
                      "stopRequestedAt", "resumeCount", "retryOfImportId",
                      "createdAt", "startedAt", "completedAt"
               FROM "NetworkDeviceDiscoveryImport"
               WHERE "projectId" = $1
                 AND "networkDeviceDiscoveryScanId" = $2
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC, "_id" DESC
               LIMIT 1"#,
        )
        .bind(pid)
        .bind(scan_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading latest scan import: {e}")))?;
        let view = row.as_ref().map(discovery_import_row_to_view);
        return Ok(Json(json!({ "scanId": sid, "import": view })));
    }
    let imports = state.store.list_discovery_imports(&project_id).await?;
    let latest = imports
        .into_iter()
        .filter(|j| {
            j.scan_id
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case(&sid))
        })
        .max_by_key(|j| (j.created_at_ms, j.id.clone()));
    Ok(Json(json!({ "scanId": sid, "import": latest })))
}

async fn discovery_import_active(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) =
        auth_person_request(&state, &headers, qp, &Bytes::new(), false).await?;
    let can_see_scans = assert_can_see_imports(&props).is_ok();
    let can_see_list = assert_can_read_discovered_devices(&props).is_ok();
    let can_see_devices = assert_can_read_devices(&props).is_ok();
    if !can_see_scans && !can_see_list && !can_see_devices {
        assert_can_see_imports(&props)?;
    }
    if let (Some(pool), Ok(pid)) = (state.store.pg_pool(), Uuid::parse_str(&project_id)) {
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "networkDeviceDiscoveryScanId", "status",
                      "settings", "results", "progress", "monitorTemplateName", "error",
                      "stopRequestedAt", "resumeCount", "retryOfImportId",
                      "createdAt", "startedAt", "completedAt"
               FROM "NetworkDeviceDiscoveryImport"
               WHERE "projectId" = $1
                 AND "status" IN ('Queued', 'Running')
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed listing active imports: {e}")))?;
        let views: Vec<Value> = rows
            .iter()
            .filter(|r| {
                let has_scan = r
                    .try_get::<Option<Uuid>, _>("networkDeviceDiscoveryScanId")
                    .ok()
                    .flatten()
                    .is_some();
                let source = r
                    .try_get::<Value, _>("settings")
                    .ok()
                    .and_then(|s| s.get("source").and_then(Value::as_str).map(str::to_string));
                if has_scan {
                    can_see_scans
                } else if source.as_deref() == Some("devices") {
                    can_see_devices
                } else {
                    can_see_list
                }
            })
            .map(discovery_import_row_to_view)
            .collect();
        return Ok(Json(json!({ "imports": views })));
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
    Ok(Json(json!({ "imports": active })))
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
    if let (Some(pool), Ok(imp_uuid)) = (state.store.pg_pool(), Uuid::parse_str(&iid)) {
        let _ = sqlx::query(
            r#"UPDATE "NetworkDeviceDiscoveryImport"
               SET "stopRequestedAt" = COALESCE("stopRequestedAt", NOW()),
                   "completedAt" = COALESCE("completedAt", NOW()),
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(imp_uuid)
        .execute(pool)
        .await;
        if let Ok(Some(view)) = load_discovery_import_view(pool, imp_uuid).await {
            return Ok(Json(json!({ "import": view })));
        }
    }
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
    if let (Some(pool), Ok(pid), Ok(earlier_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(&iid),
    ) {
        let earlier_row = sqlx::query(
            r#"SELECT "networkDeviceDiscoveryScanId", "settings", "hosts",
                      "results", "monitorTemplateName"
               FROM "NetworkDeviceDiscoveryImport"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(earlier_uuid)
        .bind(pid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading import to retry: {e}")))?
        .ok_or_else(|| DomainError::NotFound("Discovery import not found.".to_string()))?;

        let scan_uuid: Option<Uuid> = earlier_row
            .try_get("networkDeviceDiscoveryScanId")
            .ok()
            .flatten();
        let settings: Value = earlier_row
            .try_get("settings")
            .unwrap_or_else(|_| json!({}));
        let all_hosts: Vec<Value> = earlier_row
            .try_get::<Value, _>("hosts")
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let results: Value = earlier_row.try_get("results").unwrap_or_else(|_| json!({}));
        let tpl_name: Option<String> = earlier_row.try_get("monitorTemplateName").ok().flatten();

        // Filter to failed hosts if recorded, otherwise retry all hosts.
        let failed_keys: HashSet<String> = results
            .get("items")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter(|it| it.get("status").and_then(Value::as_str) == Some("Failed"))
                    .filter_map(|it| it.get("key").and_then(Value::as_str))
                    .map(|k| k.trim().to_ascii_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        let retry_hosts: Vec<Value> = if failed_keys.is_empty() {
            all_hosts
        } else {
            all_hosts
                .into_iter()
                .filter(|h| {
                    let key = h
                        .get("ipAddress")
                        .or_else(|| h.get("hostname"))
                        .or_else(|| h.get("deviceId"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
                    failed_keys.contains(&key)
                })
                .collect()
        };

        let new_id = Uuid::new_v4();
        let total = retry_hosts.len();
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceDiscoveryImport" (
                   "_id", "projectId", "networkDeviceDiscoveryScanId", "status",
                   "settings", "hosts", "results", "progress",
                   "monitorTemplateName", "retryOfImportId", "resumeCount",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES (
                   $1, $2, $3, 'Queued',
                   $4, $5, '{}'::jsonb, $6,
                   $7, $8, 0,
                   1, 'User', NOW(), NOW()
               )"#,
        )
        .bind(new_id)
        .bind(pid)
        .bind(scan_uuid)
        .bind(&settings)
        .bind(Value::Array(retry_hosts))
        .bind(json!({ "total": total, "processed": 0 }))
        .bind(&tpl_name)
        .bind(earlier_uuid)
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed creating retry import: {e}")))?;

        let view = run_discovery_import_job(pool, new_id)
            .await
            .map_err(|e| DomainError::Internal(format!("Failed running retry import: {e}")))?;
        return Ok(Json(json!({ "import": view })));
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
    let can_read_rules = check_table_level_permissions(
        &NETWORK_DEVICE_NAMING_RULE,
        &props,
        DatabaseRequestType::Read,
    )
    .is_ok();

    if let (Some(pool), Ok(pid)) = (state.store.pg_pool(), Uuid::parse_str(&project_id)) {
        let rules = load_enabled_naming_rules(pool, pid)
            .await
            .map_err(|e| DomainError::Internal(format!("Failed loading naming rules: {e}")))?;
        let has_rules = !rules.is_empty();

        // Load site names/codes and existing device names for NameTaken checks.
        let site_rows = sqlx::query(
            r#"SELECT "_id", "name", "code" FROM "NetworkSite"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading sites for naming: {e}")))?;
        let mut site_info: HashMap<Uuid, (String, Option<String>)> = HashMap::new();
        for sr in site_rows {
            if let Ok(sid) = sr.try_get::<Uuid, _>("_id") {
                site_info.insert(
                    sid,
                    (
                        sr.try_get("name").unwrap_or_default(),
                        sr.try_get("code").ok().flatten(),
                    ),
                );
            }
        }

        let dev_rows = sqlx::query(
            r#"SELECT "_id", "name", "hostname", "discoveredName", "sysName",
                      "macAddress", "vendor", "deviceModel", "serialNumber", "siteId"
               FROM "NetworkDevice"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isArchived", FALSE) = FALSE
               ORDER BY "name" ASC"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading devices for naming: {e}")))?;

        let mut taken_names: HashSet<String> = dev_rows
            .iter()
            .filter_map(|r| r.try_get::<String, _>("name").ok())
            .map(|n| n.to_ascii_lowercase())
            .collect();

        if action == "preview-scan" || action == "preview-discovered-devices" {
            let mut candidates: Vec<NamingCandidate> = Vec::new();
            if action == "preview-scan" {
                let hosts: Vec<Value> = if let Some(arr) =
                    payload.get("hosts").and_then(Value::as_array)
                {
                    arr.clone()
                } else if let Some(sid_str) = payload.get("scanId").and_then(Value::as_str) {
                    let sid_uuid = Uuid::parse_str(sid_str.trim())
                        .map_err(|_| DomainError::BadData("Invalid scanId.".to_string()))?;
                    sqlx::query_scalar::<_, Option<Value>>(
                        r#"SELECT "discoveredDevices" FROM "NetworkDeviceDiscoveryScan"
                           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                    )
                    .bind(sid_uuid)
                    .bind(pid)
                    .fetch_optional(pool)
                    .await
                    .map_err(|e| DomainError::Internal(format!("Failed reading scan hosts: {e}")))?
                    .flatten()
                    .and_then(|v| v.as_array().cloned())
                    .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let site_override = payload
                    .get("siteId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s.trim()).ok());
                for h in hosts {
                    let ip = h
                        .get("ipAddress")
                        .or_else(|| h.get("hostname"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let disc = h
                        .get("sysName")
                        .or_else(|| h.get("discoveredName"))
                        .and_then(Value::as_str)
                        .unwrap_or(&ip)
                        .trim()
                        .to_string();
                    let (sname, scode) = site_override
                        .and_then(|s| site_info.get(&s))
                        .map(|(n, c)| (Some(n.clone()), c.clone()))
                        .unwrap_or((None, None));
                    candidates.push(NamingCandidate {
                        key: ip.clone(),
                        current_name: String::new(),
                        discovered_name: disc,
                        hostname: ip.clone(),
                        ip_address: ip,
                        mac_address: h
                            .get("macAddress")
                            .and_then(Value::as_str)
                            .map(ToString::to_string),
                        vendor: h
                            .get("vendor")
                            .and_then(Value::as_str)
                            .map(ToString::to_string),
                        model: h
                            .get("deviceModel")
                            .and_then(Value::as_str)
                            .map(ToString::to_string),
                        serial_number: h
                            .get("serialNumber")
                            .and_then(Value::as_str)
                            .map(ToString::to_string),
                        site_id: site_override,
                        site_name: sname,
                        site_code: scode,
                    });
                }
            } else {
                let ep_ids: Vec<Uuid> = payload
                    .get("endpointIds")
                    .or_else(|| payload.get("ids"))
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .filter_map(|s| Uuid::parse_str(s.trim()).ok())
                            .collect()
                    })
                    .unwrap_or_default();
                let ep_rows = if ep_ids.is_empty() {
                    sqlx::query(
                        r#"SELECT "_id", "ipAddress", "hostname", "macAddress", "vendor", "siteId"
                           FROM "NetworkEndpoint"
                           WHERE "projectId" = $1 AND "deletedAt" IS NULL
                           ORDER BY "createdAt" DESC LIMIT 500"#,
                    )
                    .bind(pid)
                    .fetch_all(pool)
                    .await
                    .map_err(|e| DomainError::Internal(format!("Failed reading endpoints: {e}")))?
                } else {
                    sqlx::query(
                        r#"SELECT "_id", "ipAddress", "hostname", "macAddress", "vendor", "siteId"
                           FROM "NetworkEndpoint"
                           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
                    )
                    .bind(pid)
                    .bind(&ep_ids)
                    .fetch_all(pool)
                    .await
                    .map_err(|e| DomainError::Internal(format!("Failed reading endpoints: {e}")))?
                };
                for ep in ep_rows {
                    let id: Uuid = ep.try_get("_id").unwrap_or_else(|_| Uuid::nil());
                    let ip: String = ep
                        .try_get::<Option<String>, _>("ipAddress")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let hn: String = ep
                        .try_get::<Option<String>, _>("hostname")
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| ip.clone());
                    let sid: Option<Uuid> = ep.try_get("siteId").ok().flatten();
                    let (sname, scode) = sid
                        .and_then(|s| site_info.get(&s))
                        .map(|(n, c)| (Some(n.clone()), c.clone()))
                        .unwrap_or((None, None));
                    candidates.push(NamingCandidate {
                        key: id.to_string(),
                        current_name: String::new(),
                        discovered_name: hn.clone(),
                        hostname: hn,
                        ip_address: ip,
                        mac_address: ep.try_get("macAddress").ok().flatten(),
                        vendor: ep.try_get("vendor").ok().flatten(),
                        site_id: sid,
                        site_name: sname,
                        site_code: scode,
                        ..NamingCandidate::default()
                    });
                }
            }

            let mut preview_taken = taken_names;
            let mut items = Vec::with_capacity(candidates.len());
            for cand in candidates {
                let eval = evaluate_naming_rules_for_candidate(&rules, &cand, &preview_taken);
                if eval.outcome == "Named" {
                    if let Some(ref p) = eval.proposed_name {
                        preview_taken.insert(p.to_ascii_lowercase());
                    }
                }
                let mut obj = Map::new();
                obj.insert("key".to_string(), json!(cand.key));
                obj.insert("discoveredName".to_string(), json!(cand.discovered_name));
                obj.insert("outcome".to_string(), json!(eval.outcome));
                obj.insert(
                    "name".to_string(),
                    json!(eval
                        .proposed_name
                        .unwrap_or_else(|| cand.discovered_name.clone())),
                );
                if let Some(rid) = eval.rule_id {
                    obj.insert("ruleId".to_string(), json!(rid));
                }
                if let Some(rname) = eval.rule_name {
                    obj.insert("ruleName".to_string(), json!(rname));
                }
                if !eval.missing_tokens.is_empty() {
                    obj.insert("missingTokens".to_string(), json!(eval.missing_tokens));
                }
                items.push(Value::Object(obj));
            }
            let redacted = redact_naming_preview_items(items, can_read_rules);
            return Ok(Json(json!({
                "hasRules": has_rules,
                "items": redacted,
            })));
        }

        // `plan` or `apply` over active NetworkDevice rows.
        let filter_ids: HashSet<Uuid> = payload
            .get("deviceIds")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .filter_map(|s| Uuid::parse_str(s.trim()).ok())
                    .collect()
            })
            .unwrap_or_default();

        let mut devices_checked = 0usize;
        let mut following_count = 0usize;
        let mut plan_items: Vec<Value> = Vec::new();
        let mut renamed = 0usize;
        let mut skipped = 0usize;

        for dr in dev_rows {
            let Ok(did) = dr.try_get::<Uuid, _>("_id") else {
                continue;
            };
            if !filter_ids.is_empty() && !filter_ids.contains(&did) {
                continue;
            }
            devices_checked += 1;
            let current_name: String = dr.try_get("name").unwrap_or_default();
            let hostname: String = dr.try_get("hostname").unwrap_or_default();
            let disc_name: String = dr
                .try_get::<Option<String>, _>("discoveredName")
                .ok()
                .flatten()
                .or_else(|| dr.try_get::<Option<String>, _>("sysName").ok().flatten())
                .unwrap_or_else(|| hostname.clone());
            let sid: Option<Uuid> = dr.try_get("siteId").ok().flatten();
            let (sname, scode) = sid
                .and_then(|s| site_info.get(&s))
                .map(|(n, c)| (Some(n.clone()), c.clone()))
                .unwrap_or((None, None));
            let cand = NamingCandidate {
                key: did.to_string(),
                current_name: current_name.clone(),
                discovered_name: disc_name,
                hostname: hostname.clone(),
                ip_address: hostname,
                mac_address: dr.try_get("macAddress").ok().flatten(),
                vendor: dr.try_get("vendor").ok().flatten(),
                model: dr.try_get("deviceModel").ok().flatten(),
                serial_number: dr.try_get("serialNumber").ok().flatten(),
                site_id: sid,
                site_name: sname,
                site_code: scode,
            };

            let eval = evaluate_naming_rules_for_candidate(&rules, &cand, &taken_names);
            if eval.outcome == "FollowsRules" {
                following_count += 1;
            }

            if action == "apply" {
                if eval.outcome == "Named" {
                    if let Some(new_name) = eval.proposed_name.as_deref() {
                        let updated = sqlx::query(
                            r#"UPDATE "NetworkDevice"
                               SET "name" = $2, "ruleAssignedName" = $2, "updatedAt" = NOW()
                               WHERE "_id" = $1 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
                        )
                        .bind(did)
                        .bind(new_name)
                        .bind(pid)
                        .execute(pool)
                        .await
                        .map_err(|e| {
                            DomainError::Internal(format!("Failed renaming device: {e}"))
                        })?;
                        if updated.rows_affected() > 0 {
                            taken_names.remove(&current_name.to_ascii_lowercase());
                            taken_names.insert(new_name.to_ascii_lowercase());
                            renamed += 1;
                        } else {
                            skipped += 1;
                        }
                    } else {
                        skipped += 1;
                    }
                } else {
                    skipped += 1;
                }
            } else {
                if eval.outcome == "Named" {
                    if let Some(ref new_name) = eval.proposed_name {
                        taken_names.remove(&current_name.to_ascii_lowercase());
                        taken_names.insert(new_name.to_ascii_lowercase());
                    }
                }
                let mut item = Map::new();
                item.insert("deviceId".to_string(), json!(did.to_string()));
                item.insert("currentName".to_string(), json!(current_name));
                item.insert("proposedName".to_string(), json!(eval.proposed_name));
                item.insert("outcome".to_string(), json!(eval.outcome));
                if let Some(rid) = eval.rule_id {
                    item.insert("ruleId".to_string(), json!(rid));
                }
                if let Some(rname) = eval.rule_name {
                    item.insert("ruleName".to_string(), json!(rname));
                }
                if !eval.missing_tokens.is_empty() {
                    item.insert("missingTokens".to_string(), json!(eval.missing_tokens));
                }
                plan_items.push(Value::Object(item));
            }
        }

        if action == "apply" {
            return Ok(Json(json!({
                "renamed": renamed,
                "skipped": skipped,
            })));
        }
        return Ok(Json(json!({
            "hasRules": has_rules,
            "devicesChecked": devices_checked,
            "items": plan_items,
            "followingCount": following_count,
            "isTruncated": false,
        })));
    }

    // In-memory store fallback using optional inline `template` rule (for unit tests without PG).
    let devices = state.store.list_network_devices(&project_id).await?;
    let template_opt = payload
        .get("template")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let has_rules = template_opt.is_some();
    let inline_rules: Vec<SavedNamingRule> = template_opt
        .map(|tpl| {
            let rid = payload
                .get("ruleId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .unwrap_or_else(Uuid::nil);
            let rname = payload
                .get("ruleName")
                .and_then(Value::as_str)
                .unwrap_or("Naming Rule")
                .to_string();
            vec![SavedNamingRule {
                id: rid,
                name: rname,
                priority: 0,
                ip_match_target: None,
                discovered_name_pattern: None,
                mac_address_pattern: None,
                vendor_pattern: None,
                name_pattern: tpl.to_string(),
                lookup_key: None,
                lookup_entries: HashMap::new(),
                site_ids: HashSet::new(),
            }]
        })
        .unwrap_or_default();

    let mut taken: HashSet<String> = devices
        .iter()
        .map(|d| d.name.to_ascii_lowercase())
        .collect();

    if matches!(action, "preview-scan" | "preview-discovered-devices") {
        let mut items = Vec::with_capacity(devices.len());
        for d in &devices {
            let cand = NamingCandidate {
                key: d.id.clone(),
                current_name: String::new(),
                discovered_name: d.name.clone(),
                hostname: d.name.clone(),
                ip_address: d.ip_address.clone(),
                ..NamingCandidate::default()
            };
            let eval = evaluate_naming_rules_for_candidate(&inline_rules, &cand, &HashSet::new());
            let mut obj = Map::new();
            obj.insert("key".to_string(), json!(d.id));
            obj.insert("discoveredName".to_string(), json!(d.name));
            obj.insert("outcome".to_string(), json!(eval.outcome));
            obj.insert(
                "name".to_string(),
                json!(eval.proposed_name.unwrap_or_else(|| d.name.clone())),
            );
            if let Some(rid) = eval.rule_id {
                obj.insert("ruleId".to_string(), json!(rid));
            }
            if let Some(rname) = eval.rule_name {
                obj.insert("ruleName".to_string(), json!(rname));
            }
            items.push(Value::Object(obj));
        }
        let redacted = redact_naming_preview_items(items, can_read_rules);
        return Ok(Json(json!({
            "hasRules": has_rules,
            "items": redacted,
        })));
    }

    let mut following_count = 0usize;
    let mut plan_items = Vec::new();
    let mut renamed = 0usize;
    let mut skipped = 0usize;
    let devices_checked = devices.len();
    for mut d in devices {
        let cand = NamingCandidate {
            key: d.id.clone(),
            current_name: d.name.clone(),
            discovered_name: d.name.clone(),
            hostname: d.name.clone(),
            ip_address: d.ip_address.clone(),
            ..NamingCandidate::default()
        };
        let eval = evaluate_naming_rules_for_candidate(&inline_rules, &cand, &taken);
        if eval.outcome == "FollowsRules" {
            following_count += 1;
        }
        if action == "apply" {
            if eval.outcome == "Named" {
                if let Some(new_name) = eval.proposed_name {
                    taken.remove(&d.name.to_ascii_lowercase());
                    taken.insert(new_name.to_ascii_lowercase());
                    d.name = new_name;
                    state.store.upsert_network_device(d).await?;
                    renamed += 1;
                } else {
                    skipped += 1;
                }
            } else {
                skipped += 1;
            }
        } else {
            plan_items.push(json!({
                "deviceId": d.id,
                "currentName": d.name,
                "proposedName": eval.proposed_name,
                "outcome": eval.outcome,
                "ruleId": eval.rule_id,
                "ruleName": eval.rule_name,
            }));
        }
    }

    if action == "apply" {
        Ok(Json(json!({
            "renamed": renamed,
            "skipped": skipped,
        })))
    } else {
        Ok(Json(json!({
            "hasRules": has_rules,
            "devicesChecked": devices_checked,
            "items": plan_items,
            "followingCount": following_count,
            "isTruncated": false,
        })))
    }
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
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read_discovered_devices(&props)?;
    let devices = state.store.list_discovered_devices(&project_id).await?;
    Ok(Json(json!({ "devices": devices })))
}

async fn discovered_device_ids(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read_discovered_devices(&props)?;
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
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    assert_can_read_discovered_devices(&props)?;
    assert_can_change_map(&props, hidden)?;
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
    let (project_id, props, mut payload) =
        auth_person_request(&state, &headers, qp, &body, false).await?;
    assert_can_operate_controllers(&props, &project_id)?;
    payload.insert("_projectId".to_string(), json!(project_id));
    payload.insert(
        "_encryptionSecret".to_string(),
        json!(state.config.encryption_secret),
    );
    if let Some(ref prev) = state.config.previous_encryption_secret {
        payload.insert("_previousEncryptionSecret".to_string(), json!(prev));
    }
    let res = state
        .controller_prober
        .test_connection(&Value::Object(payload))
        .await?;
    Ok(Json(res))
}

const OPERATE_DEVICE_MANAGEMENT_REFUSED_MESSAGE: &str =
    "Project Owners and Project Admins can connect, test and read device management connections.";

fn assert_can_operate_device_management(
    props: &InteractionProps,
    project_id: &str,
) -> Result<(), DomainError> {
    assert_permitted_in_project(
        props,
        project_id,
        &["ProjectOwner", "ProjectAdmin"],
        OPERATE_DEVICE_MANAGEMENT_REFUSED_MESSAGE,
    )
}

async fn device_management_connection_test(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, false).await?;
    assert_can_operate_device_management(&props, &project_id)?;
    let res = test_device_management_connection(
        state.store.pg_pool(),
        &project_id,
        &Value::Object(payload),
        Some(&state.config.encryption_secret),
        state.config.previous_encryption_secret.as_deref(),
        None,
    )
    .await?;
    Ok(Json(res))
}

async fn device_management_connection_read_now(
    State(state): State<Arc<CoreDomainState>>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&connection_id, "Invalid connectionId.")?;
    let (project_id, props, _) = auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_operate_device_management(&props, &project_id)?;
    let Some(pool) = state.store.pg_pool() else {
        return Err(DomainError::NotFound(
            "Device management connection not found.".to_string(),
        ));
    };
    let res = enqueue_device_management_read_now(pool, &project_id, &cid).await?;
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

/// Asks for the connection's Meraki devices that are no network device here to be added
/// (Node's `NetworkControllerConnectionAPI` `add-devices`): `{ productTypes, groupBySite?,
/// probeId? }`, checked, recorded on the connection and its job queued
/// (`NetworkControllerDeviceAddRunner.ask`). Answers the connection's `lastDeviceAdd`; the job
/// adds the devices as the person who asked.
async fn controller_connection_add_devices(
    State(state): State<Arc<CoreDomainState>>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&connection_id, "Invalid connectionId.")?;
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_operate_controllers(&props, &project_id)?;
    let request = DeviceAddRequest::read(&payload)
        .map_err(|message| DomainError::BadData(message.to_string()))?;
    assert_may_add(&props, &request).map_err(ask_refusal)?;
    let pool = state.store.pg_pool().ok_or_else(|| {
        DomainError::ServiceUnavailable(
            "Adding a Meraki organization's devices needs the database.".to_string(),
        )
    })?;
    let (pid, conn_uuid) = (
        Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid tenantId".to_string()))?,
        Uuid::parse_str(&cid)
            .map_err(|_| DomainError::BadData("Invalid connectionId.".to_string()))?,
    );
    // `assertResourceBelongsToProject`: a connection of another project, or none, is refused.
    let belongs: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "NetworkControllerConnection"
             WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL)"#,
    )
    .bind(conn_uuid)
    .bind(pid)
    .fetch_one(pool)
    .await
    .map_err(|e| DomainError::Internal(format!("Failed reading controller connection: {e}")))?;
    if !belongs {
        return Err(DomainError::NotAuthorized(
            "You are not authorized to access this project's data.".to_string(),
        ));
    }
    if let Some(probe) = request.probe_id.as_deref() {
        let attachable = is_probe_attachable(pool, probe, pid)
            .await
            .map_err(|e| DomainError::Internal(format!("Failed reading the probe: {e}")))?;
        if !attachable {
            return Err(DomainError::BadData(
                DEVICE_ADD_PROBE_NOT_ATTACHABLE.to_string(),
            ));
        }
    }
    let user_id = props
        .user_id
        .clone()
        .ok_or_else(|| DomainError::NotAuthenticated("Sign in to add devices.".to_string()))?;
    let asked = ask(pool, pid, conn_uuid, &user_id, request, Utc::now())
        .await
        .map_err(|e| DomainError::Internal(format!("Failed recording the ask: {e}")))?
        .map_err(ask_refusal)?;
    Ok(Json(json!({ "lastDeviceAdd": asked.to_json() })))
}

/// An ask's refusal, as the API answers it.
fn ask_refusal(refusal: AskRefusal) -> DomainError {
    match refusal {
        AskRefusal::BadData(message) => DomainError::BadData(message),
        AskRefusal::NotAuthorized(message) => DomainError::NotAuthorized(message),
    }
}

async fn traffic_usage_appliances(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("NetworkDevice", &props)?;
    assert_can_read("NetworkControllerConnection", &props)?;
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

    check_model_permissions(&NETWORK_DEVICE, &props, DatabaseRequestType::Update)?;
    assert_can_see(
        &state,
        "NetworkDevice",
        &device_id,
        &project_id,
        &props,
        "Network device not found",
    )
    .await?;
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
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    let device_id = parse_uuid(
        payload
            .get("networkDeviceId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("networkDeviceId is required.".to_string()))?,
        "Invalid networkDeviceId.",
    )?;
    check_model_permissions(&NETWORK_DEVICE, &props, DatabaseRequestType::Update)?;
    assert_can_see(
        &state,
        "NetworkDevice",
        &device_id,
        &project_id,
        &props,
        "Network device not found",
    )
    .await?;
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

async fn run_site_assignment_rule(
    State(state): State<Arc<CoreDomainState>>,
    Path(rule_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rule_id, "Invalid ruleId.")?;
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    assert_can_run_rule(
        &props,
        "NetworkSiteAssignmentRule",
        "site assignment rules",
        false,
    )?;
    let overwrite_existing = read_boolean_flag(&payload, "overwriteExisting")?;

    if let (Some(pool), Ok(pid), Ok(rule_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(&rid),
    ) {
        let rule_row = sqlx::query(
            r#"SELECT "_id", "siteId", "subnetCidr", "hostnamePattern", "priority"
               FROM "NetworkSiteAssignmentRule"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(rule_uuid)
        .bind(pid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading site assignment rule: {e}")))?
        .ok_or_else(|| DomainError::NotFound("Site assignment rule not found.".to_string()))?;

        let target_site_id: Uuid = rule_row
            .try_get("siteId")
            .map_err(|e| DomainError::Internal(format!("Invalid rule siteId: {e}")))?;
        let subnet_cidr: Option<String> = rule_row.try_get("subnetCidr").ok().flatten();
        let hostname_pat: Option<String> = rule_row.try_get("hostnamePattern").ok().flatten();
        let priority: i32 = rule_row.try_get("priority").unwrap_or(0);

        let higher_rules = sqlx::query(
            r#"SELECT "subnetCidr", "hostnamePattern"
               FROM "NetworkSiteAssignmentRule"
               WHERE "projectId" = $1
                 AND "_id" <> $2
                 AND "deletedAt" IS NULL
                 AND "priority" < $3"#,
        )
        .bind(pid)
        .bind(rule_uuid)
        .bind(priority)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading higher priority rules: {e}")))?;

        let device_rows = sqlx::query(
            r#"SELECT "_id", "name", "hostname", "siteId"
               FROM "NetworkDevice"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND COALESCE("isArchived", FALSE) = FALSE
               ORDER BY "_id" ASC
               LIMIT 10000"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading devices for rule run: {e}")))?;

        let matches_site_rule =
            |cidr: Option<&str>, hpat: Option<&str>, name: &str, host: &str| -> bool {
                let cidr_ok = match cidr.map(str::trim).filter(|s| !s.is_empty()) {
                    Some(c) => ip_matches_cidr(host, c),
                    None => true,
                };
                let host_ok = match hpat.map(str::trim).filter(|s| !s.is_empty()) {
                    Some(p) => matches_network_pattern(name, p) || matches_network_pattern(host, p),
                    None => true,
                };
                cidr_ok && host_ok
            };

        let mut devices_evaluated = 0usize;
        let mut devices_matched = 0usize;
        let mut devices_assigned = 0usize;
        let mut already_in_rule_site = 0usize;
        let mut skipped_another_site = 0usize;
        let mut claimed_higher = 0usize;
        let mut devices_failed = 0usize;
        let mut touched_sites: HashSet<Uuid> = HashSet::new();

        for dr in device_rows {
            devices_evaluated += 1;
            let Ok(did) = dr.try_get::<Uuid, _>("_id") else {
                continue;
            };
            let name: String = dr.try_get("name").unwrap_or_default();
            let host: String = dr.try_get("hostname").unwrap_or_default();
            let current_site: Option<Uuid> = dr.try_get("siteId").ok().flatten();

            if !matches_site_rule(
                subnet_cidr.as_deref(),
                hostname_pat.as_deref(),
                &name,
                &host,
            ) {
                continue;
            }
            devices_matched += 1;

            let higher_claims = higher_rules.iter().any(|hr| {
                let hc: Option<String> = hr.try_get("subnetCidr").ok().flatten();
                let hp: Option<String> = hr.try_get("hostnamePattern").ok().flatten();
                matches_site_rule(hc.as_deref(), hp.as_deref(), &name, &host)
            });
            if higher_claims {
                claimed_higher += 1;
                continue;
            }

            if current_site == Some(target_site_id) {
                already_in_rule_site += 1;
                continue;
            }
            if current_site.is_some() && !overwrite_existing {
                skipped_another_site += 1;
                continue;
            }

            match sqlx::query(
                r#"UPDATE "NetworkDevice"
                   SET "siteId" = $2, "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
            )
            .bind(did)
            .bind(target_site_id)
            .bind(pid)
            .execute(pool)
            .await
            {
                Ok(_) => {
                    devices_assigned += 1;
                    touched_sites.insert(target_site_id);
                    if let Some(prev) = current_site {
                        touched_sites.insert(prev);
                    }
                }
                Err(_) => {
                    devices_failed += 1;
                }
            }
        }

        // The devices' alert policies converge at the next five-minute sweep, as Node's bulk
        // device writes leave them to (`MAX_INLINE_RECONCILE_DEVICES`).
        if devices_assigned > 0 {
            let touched: Vec<Uuid> = touched_sites.into_iter().collect();
            request_network_site_rollups(pool, pid, &touched).await;
        }

        return Ok(Json(json!({
            "devicesEvaluated": devices_evaluated,
            "devicesMatched": devices_matched,
            "devicesAssigned": devices_assigned,
            "devicesAlreadyInRuleSite": already_in_rule_site,
            "devicesSkippedAlreadyInAnotherSite": skipped_another_site,
            "devicesClaimedByHigherPriorityRule": claimed_higher,
            "devicesFailed": devices_failed,
            "isTruncated": false,
        })));
    }

    let devices = state.store.list_network_devices(&project_id).await?;
    Ok(Json(json!({
        "devicesEvaluated": devices.len(),
        "devicesMatched": 0,
        "devicesAssigned": 0,
        "devicesAlreadyInRuleSite": 0,
        "devicesSkippedAlreadyInAnotherSite": 0,
        "devicesClaimedByHigherPriorityRule": 0,
        "devicesFailed": 0,
        "isTruncated": false,
    })))
}

async fn run_label_rule(
    State(state): State<Arc<CoreDomainState>>,
    Path(rule_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rule_id, "Invalid ruleId.")?;
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, true).await?;
    assert_can_run_rule(
        &props,
        "NetworkDeviceLabelRule",
        "network device label rules",
        false,
    )?;

    if let (Some(pool), Ok(pid), Ok(rule_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(&rid),
    ) {
        let rule_row = sqlx::query(
            r#"SELECT "_id", "networkDeviceNamePattern", "networkDeviceDescriptionPattern"
               FROM "NetworkDeviceLabelRule"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(rule_uuid)
        .bind(pid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading label rule: {e}")))?
        .ok_or_else(|| DomainError::NotFound("Network device label rule not found.".to_string()))?;

        let name_pat: Option<String> = rule_row.try_get("networkDeviceNamePattern").ok().flatten();
        let desc_pat: Option<String> = rule_row
            .try_get("networkDeviceDescriptionPattern")
            .ok()
            .flatten();

        let labels_to_add: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "labelId" FROM "NetworkDeviceLabelRuleLabelToAdd"
               WHERE "networkDeviceLabelRuleId" = $1"#,
        )
        .bind(rule_uuid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading labels to add: {e}")))?;

        let device_rows = sqlx::query(
            r#"SELECT "_id", "name", COALESCE("description", '') AS "description"
               FROM "NetworkDevice"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND COALESCE("isArchived", FALSE) = FALSE
               ORDER BY "_id" ASC
               LIMIT 10000"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| {
            DomainError::Internal(format!("Failed reading devices for label rule: {e}"))
        })?;

        let mut devices_evaluated = 0usize;
        let mut devices_matched = 0usize;
        let mut devices_labeled = 0usize;
        let mut labels_attached = 0usize;
        let mut labels_failed = 0usize;

        for dr in device_rows {
            devices_evaluated += 1;
            let Ok(did) = dr.try_get::<Uuid, _>("_id") else {
                continue;
            };
            let name: String = dr.try_get("name").unwrap_or_default();
            let desc: String = dr.try_get("description").unwrap_or_default();

            let name_ok = name_pat
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none_or(|p| matches_network_pattern(&name, p));
            let desc_ok = desc_pat
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none_or(|p| matches_network_pattern(&desc, p));
            if !name_ok || !desc_ok {
                continue;
            }
            devices_matched += 1;

            let mut attached_on_dev = 0usize;
            for &lid in &labels_to_add {
                match sqlx::query(
                    r#"INSERT INTO "NetworkDeviceLabel" ("networkDeviceId", "labelId")
                       VALUES ($1, $2)
                       ON CONFLICT DO NOTHING"#,
                )
                .bind(did)
                .bind(lid)
                .execute(pool)
                .await
                {
                    Ok(res) => {
                        if res.rows_affected() > 0 {
                            attached_on_dev += 1;
                            labels_attached += 1;
                        }
                    }
                    Err(_) => {
                        labels_failed += 1;
                    }
                }
            }
            if attached_on_dev > 0 {
                devices_labeled += 1;
            }
        }

        // The devices' alert policies converge at the next five-minute sweep, as Node's bulk
        // label writes leave them to (`MAX_INLINE_RECONCILE_DEVICES`).

        return Ok(Json(json!({
            "devicesEvaluated": devices_evaluated,
            "devicesMatched": devices_matched,
            "devicesLabeled": devices_labeled,
            "labelsAttached": labels_attached,
            "labelsFailed": labels_failed,
            "isTruncated": false,
        })));
    }

    let devices = state.store.list_network_devices(&project_id).await?;
    Ok(Json(json!({
        "devicesEvaluated": devices.len(),
        "devicesMatched": 0,
        "devicesLabeled": 0,
        "labelsAttached": 0,
        "labelsFailed": 0,
        "isTruncated": false,
    })))
}

async fn run_auto_import_rule(
    State(state): State<Arc<CoreDomainState>>,
    Path(rule_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rule_id, "Invalid ruleId.")?;
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    assert_can_run_rule(
        &props,
        "NetworkDeviceAutoImportRule",
        "auto-import rules",
        true,
    )?;
    let dry_run = read_boolean_flag(&payload, "dryRun")?;

    if let (Some(pool), Ok(pid), Ok(rule_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(&rid),
    ) {
        let rule_row = sqlx::query(
            r#"SELECT "_id", "criteria", "ipMatchTarget", "sysNamePattern", "sysDescrPattern",
                      "sysObjectIdPattern", "includePingOnlyHosts", "isExclusion",
                      "monitorTemplateId", "pollingIntervalInMinutes"
               FROM "NetworkDeviceAutoImportRule"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(rule_uuid)
        .bind(pid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading auto-import rule: {e}")))?
        .ok_or_else(|| DomainError::NotFound("Auto-import rule not found.".to_string()))?;

        let is_exclusion: bool = rule_row.try_get("isExclusion").unwrap_or(false);
        let tpl_id: Option<Uuid> = rule_row.try_get("monitorTemplateId").ok().flatten();
        if let Some(template_id) = tpl_id {
            assert_may_change_every_record(
                &MONITOR,
                &props,
                DatabaseRequestType::Create,
                "You do not have permission to create monitors anywhere in this project, which running this auto-import rule does.",
                Some("Create Monitor"),
            )?;
            assert_can_see(
                &state,
                "MonitorTemplate",
                &template_id.to_string(),
                &project_id,
                &props,
                "You do not have permission to read the Monitor Template selected by this auto-import rule.",
            )
            .await?;
        }
        let poll_interval: i32 = rule_row
            .try_get::<Option<i32>, _>("pollingIntervalInMinutes")
            .ok()
            .flatten()
            .unwrap_or(5);

        let exclusion_rules = sqlx::query(
            r#"SELECT "_id", "criteria", "ipMatchTarget", "sysNamePattern", "sysDescrPattern",
                      "sysObjectIdPattern", "includePingOnlyHosts", "isExclusion"
               FROM "NetworkDeviceAutoImportRule"
               WHERE "projectId" = $1
                 AND "isEnabled" = TRUE
                 AND "isExclusion" = TRUE
                 AND "_id" <> $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(rule_uuid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading exclusion rules: {e}")))?;

        let scans = sqlx::query(
            r#"SELECT "_id", "probeId", "discoveredDevices", "autoImportProcessedAt"
               FROM "NetworkDeviceDiscoveryScan"
               WHERE "projectId" = $1
                 AND "status" = 'Completed'
                 AND "deletedAt" IS NULL
               ORDER BY "completedAt" DESC NULLS LAST
               LIMIT 51"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading completed scans: {e}")))?;

        let rule_candidate = AutoImportRuleCandidate::of_row(&rule_row);
        let exclusion_candidates: Vec<AutoImportRuleCandidate> = exclusion_rules
            .iter()
            .map(AutoImportRuleCandidate::of_row)
            .collect();
        let has_more_scans = scans.len() > 50;
        let scans_to_eval = &scans[..scans.len().min(50)];
        let has_unevaluated_scans = scans_to_eval.iter().any(|s| {
            s.try_get::<Option<DateTime<Utc>>, _>("autoImportProcessedAt")
                .ok()
                .flatten()
                .is_none()
        });

        let existing_hosts: HashSet<String> = sqlx::query_scalar::<_, String>(
            r#"SELECT "hostname" FROM "NetworkDevice"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading registered devices: {e}")))?
        .into_iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();

        let mut hosts_evaluated = 0usize;
        let mut hosts_matched = 0usize;
        let mut hosts_excluded = 0usize;
        let mut hosts_skipped_registered = 0usize;
        let mut devices_created = 0usize;
        let mut devices_failed = 0usize;
        let mut monitors_would_create = 0usize;
        let mut monitors_created = 0usize;
        let mut monitors_failed = 0usize;
        let mut matched_ip_sample: Vec<String> = Vec::new();
        let mut seen_ips: HashSet<String> = HashSet::new();
        let mut hosts_to_import: Vec<(Option<Uuid>, Option<Uuid>, Value)> = Vec::new();

        for scan in scans_to_eval {
            let scan_id: Uuid = scan.try_get("_id").unwrap_or_else(|_| Uuid::nil());
            let probe_id: Option<Uuid> = scan.try_get("probeId").ok().flatten();
            let discovered: Vec<Value> = scan
                .try_get::<Option<Value>, _>("discoveredDevices")
                .ok()
                .flatten()
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            for host in discovered {
                let ip = host
                    .get("ipAddress")
                    .or_else(|| host.get("hostname"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if ip.is_empty() || !seen_ips.insert(ip.to_ascii_lowercase()) {
                    continue;
                }
                hosts_evaluated += 1;
                let facts = DiscoveredHostFacts::of(&host);
                if !auto_import_rule_matches_host(&rule_candidate, &facts) {
                    continue;
                }
                if !is_exclusion
                    && exclusion_candidates
                        .iter()
                        .any(|ex| auto_import_rule_matches_host(ex, &facts))
                {
                    hosts_excluded += 1;
                    continue;
                }
                hosts_matched += 1;
                if matched_ip_sample.len() < 10 {
                    matched_ip_sample.push(ip.clone());
                }
                if existing_hosts.contains(&ip.to_ascii_lowercase()) {
                    hosts_skipped_registered += 1;
                    continue;
                }
                if tpl_id.is_some() {
                    monitors_would_create += 1;
                }
                hosts_to_import.push((Some(scan_id), probe_id, host));
            }
        }

        if !dry_run && !is_exclusion && !hosts_to_import.is_empty() {
            // Group by (scan_id, probe_id) and run through our shared discovery import runner.
            let mut by_scan: HashMap<(Option<Uuid>, Option<Uuid>), Vec<Value>> = HashMap::new();
            for (sid_opt, probe_opt, host) in hosts_to_import {
                by_scan.entry((sid_opt, probe_opt)).or_default().push(host);
            }
            for ((sid_opt, probe_opt), batch_hosts) in by_scan {
                let import_id = Uuid::new_v4();
                let settings = json!({
                    "source": "scan",
                    "alerting": if tpl_id.is_some() { "MonitorTemplate" } else { "None" },
                    "monitorTemplateId": tpl_id.map(|u| u.to_string()),
                    "probeId": probe_opt.map(|u| u.to_string()),
                    "pollingIntervalInMinutes": poll_interval,
                });
                let total = batch_hosts.len();
                let inserted = sqlx::query(
                    r#"INSERT INTO "NetworkDeviceDiscoveryImport" (
                           "_id", "projectId", "networkDeviceDiscoveryScanId", "status",
                           "settings", "hosts", "results", "progress",
                           "resumeCount", "version", "createdByActorType", "createdAt", "updatedAt"
                       ) VALUES (
                           $1, $2, $3, 'Queued',
                           $4, $5, '{}'::jsonb, $6,
                           0, 1, 'User', NOW(), NOW()
                       )"#,
                )
                .bind(import_id)
                .bind(pid)
                .bind(sid_opt)
                .bind(&settings)
                .bind(Value::Array(batch_hosts))
                .bind(json!({ "total": total, "processed": 0 }))
                .execute(pool)
                .await;
                if inserted.is_ok() {
                    if let Ok(view) = run_discovery_import_job(pool, import_id).await {
                        let prog = &view["progress"];
                        devices_created += prog["devicesCreated"].as_u64().unwrap_or(0) as usize;
                        devices_failed += prog["devicesFailed"].as_u64().unwrap_or(0) as usize;
                        monitors_created += prog["monitorsCreated"].as_u64().unwrap_or(0) as usize;
                        monitors_failed += prog["monitorsFailed"].as_u64().unwrap_or(0) as usize;
                    }
                }
            }
        }

        let hosts_pending = if dry_run {
            hosts_matched.saturating_sub(hosts_skipped_registered)
        } else {
            0
        };
        let monitors_pending = if dry_run { monitors_would_create } else { 0 };

        return Ok(Json(json!({
            "hostsEvaluated": hosts_evaluated,
            "hostsMatched": hosts_matched,
            "hostsExcluded": hosts_excluded,
            "hostsSkippedAlreadyRegistered": hosts_skipped_registered,
            "devicesCreated": devices_created,
            "devicesFailed": devices_failed,
            "monitorsWouldCreate": monitors_would_create,
            "monitorsCreated": monitors_created,
            "monitorsSkippedAlreadyExisting": 0,
            "monitorsSkippedUnsupportedHost": 0,
            "monitorsFailed": monitors_failed,
            "deviceFailureReasons": [],
            "monitorFailureReasons": [],
            "monitorProvisioningHalted": false,
            "isTruncated": false,
            "hostsPendingImport": hosts_pending,
            "monitorsPendingCreation": monitors_pending,
            "hasUnevaluatedScans": has_unevaluated_scans,
            "hasMoreScans": has_more_scans,
            "isDryRun": dry_run,
            "matchedIpAddressSample": matched_ip_sample,
        })));
    }

    let devices = state.store.list_network_devices(&project_id).await?;
    Ok(Json(json!({
        "hostsEvaluated": devices.len(),
        "hostsMatched": 0,
        "hostsExcluded": 0,
        "hostsSkippedAlreadyRegistered": 0,
        "devicesCreated": 0,
        "devicesFailed": 0,
        "monitorsWouldCreate": 0,
        "monitorsCreated": 0,
        "monitorsSkippedAlreadyExisting": 0,
        "monitorsSkippedUnsupportedHost": 0,
        "monitorsFailed": 0,
        "deviceFailureReasons": [],
        "monitorFailureReasons": [],
        "monitorProvisioningHalted": false,
        "isTruncated": false,
        "hostsPendingImport": 0,
        "monitorsPendingCreation": 0,
        "hasUnevaluatedScans": false,
        "hasMoreScans": false,
        "isDryRun": dry_run,
        "matchedIpAddressSample": [],
    })))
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
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("InventoryItem", &props)?;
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
                      COUNT(*) FILTER (WHERE "source" = 'inventory')::bigint AS mirrored,
                      COUNT(*) FILTER (WHERE "source" = 'manual')::bigint AS manual,
                      COUNT(*) FILTER (WHERE "source" = 'discovered' AND "lastSeenAt" IS NOT NULL AND "lastSeenAt" < NOW() - INTERVAL '7 days')::bigint AS stale
               FROM "InventoryItem"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "isArchived" = FALSE
               GROUP BY "entityType""#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed querying inventory overview groups: {e}")))?;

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
        .map_err(|e| {
            DomainError::Internal(format!("Failed querying recent inventory items: {e}"))
        })?;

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
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("InventoryItem", &props)?;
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
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("Host", &props)?;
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
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_see(&state, "Host", &hid, &project_id, &props, "Host not found.").await?;
    assert_can_read("CloudResource", &props)?;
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
    let retry = HostRetry::CollectorConfig;
    Ok(Json(
        infra_inventory::retry_host(&state, retry, &id, &headers, qp, &body).await?,
    ))
}

async fn host_retry_probe_collection(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let retry = HostRetry::ProbeCollection;
    Ok(Json(
        infra_inventory::retry_host(&state, retry, &id, &headers, qp, &body).await?,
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
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("CloudResource", &props)?;
    assert_can_read("Host", &props)?;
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
    let (project_id, props, _) =
        auth_project_request(&state, &headers, qp, &Bytes::new(), false).await?;
    assert_can_see(
        &state,
        "HostLogSession",
        &sid,
        &project_id,
        &props,
        "Host log session not found.",
    )
    .await?;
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

async fn k8s_inventory_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(cid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    Ok(Json(
        infra_inventory::kubernetes_inventory_summary(&st, &cid, &headers, qp, &body).await?,
    ))
}

async fn k8s_view_not_served(
    st: &CoreDomainState,
    view: KubernetesView,
    cid: &str,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    body: &Bytes,
) -> Result<Json<Value>, DomainError> {
    Ok(Json(
        infra_inventory::kubernetes_view_not_served(st, view, cid, headers, qp, body).await?,
    ))
}

async fn k8s_needs_attention(
    State(st): State<Arc<CoreDomainState>>,
    Path(cid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let view = KubernetesView::NeedsAttention;
    k8s_view_not_served(&st, view, &cid, &headers, qp, &body).await
}

async fn k8s_part(
    State(st): State<Arc<CoreDomainState>>,
    Path(cid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    k8s_view_not_served(&st, KubernetesView::Part, &cid, &headers, qp, &body).await
}

async fn k8s_compliance(
    State(st): State<Arc<CoreDomainState>>,
    Path(cid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let view = KubernetesView::Compliance;
    k8s_view_not_served(&st, view, &cid, &headers, qp, &body).await
}

async fn k8s_latest_pod_metrics_by_namespace(
    State(st): State<Arc<CoreDomainState>>,
    Path(cid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    Ok(Json(
        infra_inventory::kubernetes_latest_pod_metrics(&st, &cid, None, &headers, qp, &body)
            .await?,
    ))
}

async fn k8s_latest_pod_metrics_by_owner(
    State(state): State<Arc<CoreDomainState>>,
    Path((cluster_id, owner_kind)): Path<(String, String)>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let kind = Some(owner_kind.as_str());
    Ok(Json(
        infra_inventory::kubernetes_latest_pod_metrics(
            &state,
            &cluster_id,
            kind,
            &headers,
            qp,
            &body,
        )
        .await?,
    ))
}

const AI_AGENT_ONLINE_WINDOW_MINUTES: i64 = 5;
const CLOUD_AI_AGENT_MAX_PENDING_KEYS: usize = 5;

fn build_ai_agent_gaps(
    registered: bool,
    online: bool,
    refused_reason: Option<&str>,
    posture: Option<&Value>,
) -> Vec<Value> {
    let mut gaps = Vec::new();
    if !registered {
        gaps.push(json!({
            "code": "agent-not-registered",
            "severity": "warning",
            "message": "No AI agent has registered for this resource yet.",
        }));
    } else if !online {
        gaps.push(json!({
            "code": "agent-offline",
            "severity": "warning",
            "message": "AI agent is registered but has not sent a recent heartbeat.",
        }));
    }
    if let Some(reason) = refused_reason.map(str::trim).filter(|s| !s.is_empty()) {
        gaps.push(json!({
            "code": "registration-refused",
            "severity": "error",
            "message": reason,
        }));
    }
    if registered && posture.is_none_or(Value::is_null) {
        gaps.push(json!({
            "code": "posture-unavailable",
            "severity": "info",
            "message": "AI agent has not reported its capability posture yet.",
        }));
    }
    gaps
}

fn mint_cloud_ai_agent_key(account_id: &str) -> (String, String) {
    let mut random = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut random);
    let secret = hex::encode(random);
    let key = format!("ouca_{}_{}", account_id.trim().to_ascii_lowercase(), secret);
    let hash = hex::encode(Sha256::digest(key.as_bytes()));
    (key, hash)
}

fn append_pending_cloud_ai_agent_key(
    existing: Option<&Value>,
    key_hash: &str,
    maker_user_id: Option<&str>,
    now_iso: &str,
) -> Value {
    let current = existing
        .and_then(Value::as_object)
        .and_then(|o| o.get("current"))
        .cloned()
        .unwrap_or(Value::Null);
    let mut pending: Vec<Value> = Vec::with_capacity(CLOUD_AI_AGENT_MAX_PENDING_KEYS);
    let mut new_entry = Map::new();
    new_entry.insert("hash".to_string(), json!(key_hash));
    new_entry.insert("madeAt".to_string(), json!(now_iso));
    if let Some(uid) = maker_user_id.map(str::trim).filter(|s| !s.is_empty()) {
        new_entry.insert("madeByUserId".to_string(), json!(uid.to_ascii_lowercase()));
    }
    pending.push(Value::Object(new_entry));
    if let Some(prev_pending) = existing
        .and_then(Value::as_object)
        .and_then(|o| o.get("pending"))
        .and_then(Value::as_array)
    {
        for item in prev_pending {
            if pending.len() >= CLOUD_AI_AGENT_MAX_PENDING_KEYS {
                break;
            }
            if item.get("hash").and_then(Value::as_str) != Some(key_hash) {
                pending.push(item.clone());
            }
        }
    }
    let is_own_key_required = existing
        .and_then(Value::as_object)
        .and_then(|o| o.get("isOwnKeyRequired"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || !current.is_null();
    json!({
        "current": current,
        "pending": pending,
        "isOwnKeyRequired": is_own_key_required,
    })
}

async fn persist_cloud_account_agent_key(
    pool: &PgPool,
    project_id: Uuid,
    account_id: Uuid,
    key_hash: &str,
    maker_user_id: Option<&str>,
) -> Result<bool, DomainError> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    let existing: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "aiAgentKeys"
           FROM "CloudAccount"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           FOR UPDATE"#,
    )
    .bind(account_id)
    .bind(project_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;
    let Some(stored_keys) = existing else {
        return Ok(false);
    };
    let now_iso = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let updated_keys =
        append_pending_cloud_ai_agent_key(stored_keys.as_ref(), key_hash, maker_user_id, &now_iso);
    sqlx::query(
        r#"UPDATE "CloudAccount"
           SET "aiAgentKeys" = $3,
               "aiAccessConfiguredAt" = COALESCE("aiAccessConfiguredAt", now()),
               "version" = "version" + 1,
               "updatedAt" = now()
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(account_id)
    .bind(project_id)
    .bind(updated_keys)
    .execute(&mut *tx)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;
    tx.commit()
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    Ok(true)
}

async fn query_ai_logs_for_target(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Option<Uuid>,
    resource_type: Option<&str>,
    resource_id: Option<Uuid>,
) -> Result<(Vec<Value>, Vec<Value>), DomainError> {
    let normalized_rtype = resource_type
        .map(|s| s.trim().to_ascii_lowercase().replace(['-', '_'], ""))
        .unwrap_or_default();
    let job_rows = if let Some(cid) = cluster_id {
        sqlx::query(
            r#"SELECT j."_id", j."aiRunId", j."status", j."origin", j."stepType",
                      j."script", j."output", j."errorMessage", j."exitCode",
                      j."createdAt", j."startedAt", j."completedAt",
                      r."title" AS "runTitle", r."runType", r."analysisTldr"
               FROM "RunnerJob" j
               LEFT JOIN "AIRun" r ON r."_id" = j."aiRunId" AND r."deletedAt" IS NULL
               WHERE j."projectId" = $1
                 AND j."kubernetesClusterId" = $2
                 AND j."deletedAt" IS NULL
               ORDER BY j."createdAt" DESC
               LIMIT 50"#,
        )
        .bind(project_id)
        .bind(cid)
        .fetch_all(pool)
        .await
    } else if let Some(rid) = resource_id {
        sqlx::query(
            r#"SELECT j."_id", j."aiRunId", j."status", j."origin", j."stepType",
                      j."script", j."output", j."errorMessage", j."exitCode",
                      j."createdAt", j."startedAt", j."completedAt",
                      r."title" AS "runTitle", r."runType", r."analysisTldr"
               FROM "RunnerJob" j
               LEFT JOIN "AIRun" r ON r."_id" = j."aiRunId" AND r."deletedAt" IS NULL
               WHERE j."projectId" = $1
                 AND j."resourceId" = $2
                 AND ($3 = '' OR LOWER(REPLACE(REPLACE(COALESCE(j."resourceType", ''), '-', ''), '_', '')) = $3)
                 AND j."deletedAt" IS NULL
               ORDER BY j."createdAt" DESC
               LIMIT 50"#,
        )
        .bind(project_id)
        .bind(rid)
        .bind(&normalized_rtype)
        .fetch_all(pool)
        .await
    } else {
        Ok(Vec::new())
    }
    .map_err(|e| DomainError::Internal(e.to_string()))?;

    let mut investigations = Vec::new();
    let mut fixes = Vec::new();
    for row in job_rows {
        let id: Uuid = row
            .try_get("_id")
            .map_err(|e| DomainError::Internal(e.to_string()))?;
        let ai_run_id: Option<Uuid> = row.try_get("aiRunId").unwrap_or(None);
        let status: String = row.try_get("status").unwrap_or_default();
        let origin: Option<String> = row.try_get("origin").unwrap_or(None);
        let step_type: Option<String> = row.try_get("stepType").unwrap_or(None);
        let script: Option<String> = row.try_get("script").unwrap_or(None);
        let output: Option<String> = row.try_get("output").unwrap_or(None);
        let error_message: Option<String> = row.try_get("errorMessage").unwrap_or(None);
        let exit_code: Option<i32> = row.try_get("exitCode").unwrap_or(None);
        let created_at: Option<DateTime<Utc>> = row.try_get("createdAt").unwrap_or(None);
        let started_at: Option<DateTime<Utc>> = row.try_get("startedAt").unwrap_or(None);
        let completed_at: Option<DateTime<Utc>> = row.try_get("completedAt").unwrap_or(None);
        let run_title: Option<String> = row.try_get("runTitle").unwrap_or(None);
        let run_type: Option<String> = row.try_get("runType").unwrap_or(None);
        let analysis_tldr: Option<String> = row.try_get("analysisTldr").unwrap_or(None);

        let entry = json!({
            "_id": id.to_string(),
            "aiRunId": ai_run_id.map(|u| u.to_string()),
            "title": run_title,
            "runType": run_type,
            "analysisTldr": analysis_tldr,
            "status": status,
            "origin": origin,
            "stepType": step_type,
            "script": script,
            "output": output,
            "errorMessage": error_message,
            "exitCode": exit_code,
            "createdAt": created_at.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
            "startedAt": started_at.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
            "completedAt": completed_at.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
        });
        let is_fix = run_type.as_deref().is_some_and(|rt| {
            rt.to_ascii_lowercase().contains("remediat") || rt.to_ascii_lowercase().contains("fix")
        }) || origin.as_deref().is_some_and(|o| {
            o.to_ascii_lowercase().contains("remediat") || o.to_ascii_lowercase().contains("fix")
        });
        if is_fix {
            fixes.push(entry);
        } else {
            investigations.push(entry);
        }
    }
    Ok((investigations, fixes))
}

async fn query_ai_insights_for_target(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Option<Uuid>,
    resource_type: Option<&str>,
    resource_id: Option<Uuid>,
) -> Result<Vec<Value>, DomainError> {
    let normalized_rtype = resource_type
        .map(|s| s.trim().to_ascii_lowercase().replace(['-', '_'], ""))
        .unwrap_or_default();
    let suggestion_rows = if let Some(cid) = cluster_id {
        sqlx::query(
            r#"SELECT "_id", "aiRunId", "status", "suggestionType", "rationaleMarkdown",
                      "ruleNameSnapshot", "verificationStatus", "createdAt"
               FROM "AutoRemediationSuggestion"
               WHERE "projectId" = $1
                 AND "kubernetesClusterId" = $2
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 50"#,
        )
        .bind(project_id)
        .bind(cid)
        .fetch_all(pool)
        .await
    } else if let Some(rid) = resource_id {
        sqlx::query(
            r#"SELECT "_id", "aiRunId", "status", "suggestionType", "rationaleMarkdown",
                      "ruleNameSnapshot", "verificationStatus", "createdAt"
               FROM "AutoRemediationSuggestion"
               WHERE "projectId" = $1
                 AND "resourceId" = $2
                 AND ($3 = '' OR LOWER(REPLACE(REPLACE(COALESCE("resourceType", ''), '-', ''), '_', '')) = $3)
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 50"#,
        )
        .bind(project_id)
        .bind(rid)
        .bind(&normalized_rtype)
        .fetch_all(pool)
        .await
    } else {
        Ok(Vec::new())
    }
    .map_err(|e| DomainError::Internal(e.to_string()))?;

    let mut insights = Vec::new();
    for row in suggestion_rows {
        let id: Uuid = row
            .try_get("_id")
            .map_err(|e| DomainError::Internal(e.to_string()))?;
        let ai_run_id: Option<Uuid> = row.try_get("aiRunId").unwrap_or(None);
        let status: Option<String> = row.try_get("status").unwrap_or(None);
        let suggestion_type: Option<String> = row.try_get("suggestionType").unwrap_or(None);
        let rationale: Option<String> = row.try_get("rationaleMarkdown").unwrap_or(None);
        let rule_name: Option<String> = row.try_get("ruleNameSnapshot").unwrap_or(None);
        let verification_status: Option<String> = row.try_get("verificationStatus").unwrap_or(None);
        let created_at: Option<DateTime<Utc>> = row.try_get("createdAt").unwrap_or(None);
        insights.push(json!({
            "_id": id.to_string(),
            "source": "AutoRemediationSuggestion",
            "aiRunId": ai_run_id.map(|u| u.to_string()),
            "status": status,
            "insightType": suggestion_type,
            "title": rule_name,
            "summary": rationale,
            "verificationStatus": verification_status,
            "createdAt": created_at.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
        }));
    }

    if insights.is_empty() {
        if let Ok(rows) = sqlx::query(
            r#"SELECT "_id", "title", "severity", "status", "insightType", "classification",
                      "triageSummaryMarkdown", "occurrenceCount", "firstSeenAt", "lastSeenAt"
               FROM "AIInsight"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "lastSeenAt" DESC NULLS LAST, "createdAt" DESC
               LIMIT 25"#,
        )
        .bind(project_id)
        .fetch_all(pool)
        .await
        {
            for row in rows {
                let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                    continue;
                };
                let title: Option<String> = row.try_get("title").unwrap_or(None);
                let severity: Option<String> = row.try_get("severity").unwrap_or(None);
                let status: Option<String> = row.try_get("status").unwrap_or(None);
                let insight_type: Option<String> = row.try_get("insightType").unwrap_or(None);
                let classification: Option<String> = row.try_get("classification").unwrap_or(None);
                let summary: Option<String> = row.try_get("triageSummaryMarkdown").unwrap_or(None);
                let occurrence_count: Option<i32> = row.try_get("occurrenceCount").unwrap_or(None);
                let first_seen: Option<DateTime<Utc>> = row.try_get("firstSeenAt").unwrap_or(None);
                let last_seen: Option<DateTime<Utc>> = row.try_get("lastSeenAt").unwrap_or(None);
                insights.push(json!({
                    "_id": id.to_string(),
                    "source": "AIInsight",
                    "title": title,
                    "severity": severity,
                    "status": status,
                    "insightType": insight_type,
                    "classification": classification,
                    "summary": summary,
                    "occurrenceCount": occurrence_count,
                    "firstSeenAt": first_seen.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
                    "lastSeenAt": last_seen.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
                }));
            }
        }
    }

    Ok(insights)
}

async fn k8s_ai_access_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let cluster_id = parse_uuid(
        payload
            .get("clusterId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("clusterId is required.".to_string()))?,
        "Invalid clusterId.",
    )?;
    assert_can_see(
        &state,
        "KubernetesCluster",
        &cluster_id,
        &project_id,
        &props,
        "Kubernetes cluster not found.",
    )
    .await?;
    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let cid = Uuid::parse_str(&cluster_id)
            .map_err(|_| DomainError::BadData("Invalid clusterId.".to_string()))?;
        let alive_cutoff = Utc::now() - chrono::Duration::minutes(AI_AGENT_ONLINE_WINDOW_MINUTES);
        let row = sqlx::query(
            r#"SELECT "_id", "agentVersion", "connectionStatus", "lastAliveAt",
                      "lastRegisteredAt", "lastRefusedRegistrationAt",
                      "lastRefusedRegistrationReason", "posture"
               FROM "KubernetesAiAgent"
               WHERE "projectId" = $1 AND "kubernetesClusterId" = $2 AND "deletedAt" IS NULL
               ORDER BY "lastAliveAt" DESC NULLS LAST, "updatedAt" DESC
               LIMIT 1"#,
        )
        .bind(pid)
        .bind(cid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

        let (
            registered,
            online,
            agent_version,
            posture,
            last_alive,
            last_registered,
            refused_at,
            refused_reason,
        ) = if let Some(row) = row {
            let conn: String = row.try_get("connectionStatus").unwrap_or_default();
            let ver: Option<String> = row.try_get("agentVersion").unwrap_or(None);
            let alive: Option<DateTime<Utc>> = row.try_get("lastAliveAt").unwrap_or(None);
            let reg: Option<DateTime<Utc>> = row.try_get("lastRegisteredAt").unwrap_or(None);
            let ref_at: Option<DateTime<Utc>> =
                row.try_get("lastRefusedRegistrationAt").unwrap_or(None);
            let ref_reason: Option<String> =
                row.try_get("lastRefusedRegistrationReason").unwrap_or(None);
            let pos: Option<Value> = row.try_get("posture").unwrap_or(None);
            let is_online = conn == "connected" && alive.is_none_or(|t| t >= alive_cutoff);
            (true, is_online, ver, pos, alive, reg, ref_at, ref_reason)
        } else {
            (false, false, None, None, None, None, None, None)
        };
        let status = if online {
            "connected"
        } else if registered {
            "disconnected"
        } else {
            "not-configured"
        };
        let gaps = build_ai_agent_gaps(
            registered,
            online,
            refused_reason.as_deref(),
            posture.as_ref(),
        );
        return Ok(Json(json!({
            "clusterId": cluster_id,
            "connected": online,
            "status": status,
            "agentVersion": agent_version,
            "posture": posture,
            "gaps": gaps,
            "lastAliveAt": last_alive.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
            "lastRegisteredAt": last_registered.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
            "lastRefusedRegistrationAt": refused_at.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
            "lastRefusedRegistrationReason": refused_reason,
            "resetCount": 0,
        })));
    }
    let agent = state
        .store
        .get_resource_ai_agent(&project_id, "kubernetes-cluster", &cluster_id)
        .await?;
    let connected = agent.as_ref().is_some_and(|a| a.connected);
    let registered = agent.is_some();
    let status = if connected {
        "connected"
    } else if registered {
        "disconnected"
    } else {
        "not-configured"
    };
    Ok(Json(json!({
        "clusterId": cluster_id,
        "connected": connected,
        "status": status,
        "agentVersion": Value::Null,
        "posture": Value::Null,
        "gaps": build_ai_agent_gaps(registered, connected, None, None),
        "resetCount": agent.as_ref().map_or(0, |a| a.reset_count),
    })))
}

async fn k8s_ai_access_test(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    let cluster_id = parse_uuid(
        payload
            .get("clusterId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("clusterId is required.".to_string()))?,
        "Invalid clusterId.",
    )?;
    assert_can_see(
        &state,
        "KubernetesCluster",
        &cluster_id,
        &project_id,
        &props,
        "Kubernetes cluster not found.",
    )
    .await?;
    check_dynamic_model_permission("KubernetesCluster", &props, DatabaseRequestType::Update)?;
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
    if let Some(pool) = state.store.pg_pool() {
        if let (Ok(pid), Ok(cid)) = (Uuid::parse_str(&project_id), Uuid::parse_str(&cluster_id)) {
            let _ = sqlx::query(
                r#"UPDATE "KubernetesCluster"
                   SET "aiAgentResetAt" = now(), "updatedAt" = now()
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(cid)
            .bind(pid)
            .execute(pool)
            .await;
        }
    }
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
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let cluster_id = parse_uuid(
        payload
            .get("clusterId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("clusterId is required.".to_string()))?,
        "Invalid clusterId.",
    )?;
    assert_can_see(
        &state,
        "KubernetesCluster",
        &cluster_id,
        &project_id,
        &props,
        "Kubernetes cluster not found.",
    )
    .await?;
    let (investigations, fixes) = if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let cid = Uuid::parse_str(&cluster_id)
            .map_err(|_| DomainError::BadData("Invalid clusterId.".to_string()))?;
        query_ai_logs_for_target(pool, pid, Some(cid), None, None).await?
    } else {
        (Vec::new(), Vec::new())
    };
    Ok(Json(
        json!({ "clusterId": cluster_id, "investigations": investigations, "fixes": fixes }),
    ))
}

async fn k8s_ai_access_insights(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let cluster_id = parse_uuid(
        payload
            .get("clusterId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("clusterId is required.".to_string()))?,
        "Invalid clusterId.",
    )?;
    assert_can_see(
        &state,
        "KubernetesCluster",
        &cluster_id,
        &project_id,
        &props,
        "Kubernetes cluster not found.",
    )
    .await?;
    let insights = if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let cid = Uuid::parse_str(&cluster_id)
            .map_err(|_| DomainError::BadData("Invalid clusterId.".to_string()))?;
        query_ai_insights_for_target(pool, pid, Some(cid), None, None).await?
    } else {
        Vec::new()
    };
    Ok(Json(
        json!({ "clusterId": cluster_id, "insights": insights }),
    ))
}

// ============================================================================
// OpenStackResourceAPI & OpenStackProjectNoticeAPI (`#14467` Finding 6)
// ============================================================================

const OPENSTACK_NOTICE_PREVIEW_REQUIRED_MESSAGE: &str =
    "See who this tells first: open its preview again, and turn it on from there.";

const OPENSTACK_VALID_KINDS: &[&str] = &[
    "Region",
    "AvailabilityZone",
    "Hypervisor",
    "Instance",
    "Volume",
    "Network",
    "Router",
    "FloatingIp",
    "Project",
    "Service",
    "Api",
    "Flavor",
    "StoragePool",
    "BareMetalNode",
    "ContainerCluster",
    "Stack",
    "LoadBalancer",
    "DatabaseInstance",
    "Share",
    "DnsZone",
    "ObjectContainer",
];

fn check_dynamic_model_permission(
    table_name: &str,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> Result<(), DomainError> {
    if let Some(table) = find_table(table_name) {
        let perms = ModelPermissions::for_table(table);
        check_model_permissions(&perms, props, op)?;
    }
    Ok(())
}

async fn verify_openstack_cloud_in_project(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
) -> Result<String, DomainError> {
    let name: Option<String> = sqlx::query_scalar(
        r#"SELECT "name" FROM "OpenStackCloud"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(cloud_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DomainError::ServiceUnavailable(format!("Could not read OpenStack cloud: {e}")))?;
    name.ok_or_else(|| DomainError::NotFound("OpenStack Cloud not found.".to_string()))
}

fn openstack_resource_row_json(row: &sqlx::postgres::PgRow) -> Value {
    json!({
        "_id": row.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
        "kind": row.try_get::<String, _>("kind").unwrap_or_default(),
        "externalId": row.try_get::<String, _>("externalId").unwrap_or_default(),
        "name": row.try_get::<Option<String>, _>("name").unwrap_or(None),
        "regionName": row.try_get::<Option<String>, _>("regionName").unwrap_or(None),
        "availabilityZone": row.try_get::<Option<String>, _>("availabilityZone").unwrap_or(None),
        "hypervisorName": row.try_get::<Option<String>, _>("hypervisorName").unwrap_or(None),
        "openStackProjectId": row.try_get::<Option<String>, _>("openStackProjectId").unwrap_or(None),
        "status": row.try_get::<Option<String>, _>("status").unwrap_or(None),
        "adminState": row.try_get::<Option<String>, _>("adminState").unwrap_or(None),
        "disabledReason": row.try_get::<Option<String>, _>("disabledReason").unwrap_or(None),
        "vcpuCapacity": row.try_get::<Option<i32>, _>("vcpuCapacity").unwrap_or(None),
        "vcpuAllocated": row.try_get::<Option<i32>, _>("vcpuAllocated").unwrap_or(None),
        "memoryCapacityBytes": row.try_get::<Option<i64>, _>("memoryCapacityBytes").unwrap_or(None),
        "memoryAllocatedBytes": row.try_get::<Option<i64>, _>("memoryAllocatedBytes").unwrap_or(None),
        "diskCapacityBytes": row.try_get::<Option<i64>, _>("diskCapacityBytes").unwrap_or(None),
        "diskAllocatedBytes": row.try_get::<Option<i64>, _>("diskAllocatedBytes").unwrap_or(None),
        "instanceCount": row.try_get::<Option<i32>, _>("instanceCount").unwrap_or(None),
        "facts": row.try_get::<Option<Value>, _>("facts").unwrap_or(None).unwrap_or_else(|| json!({})),
        "lastSeenAt": row.try_get::<Option<DateTime<Utc>>, _>("lastSeenAt").unwrap_or(None).map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
    })
}

fn openstack_row_needs_attention(
    status: Option<&str>,
    admin_state: Option<&str>,
    kind: &str,
) -> bool {
    let st = status.unwrap_or("").trim().to_ascii_lowercase();
    let adm = admin_state.unwrap_or("").trim().to_ascii_lowercase();
    if matches!(
        st.as_str(),
        "error"
            | "down"
            | "failed"
            | "degraded"
            | "offline"
            | "unhealthy"
            | "fault"
            | "build_failed"
    ) {
        return true;
    }
    if matches!(adm.as_str(), "disabled" | "maintenance")
        && matches!(kind, "Hypervisor" | "Service" | "BareMetalNode")
    {
        return true;
    }
    false
}

fn body_opt_str<'a>(body: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    body.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

async fn compute_openstack_blast_radius(
    pool: &PgPool,
    cloud_id: Uuid,
    kind: &str,
    external_id: &str,
) -> Result<Value, DomainError> {
    let part_row = sqlx::query(
        r#"SELECT "_id", "kind", "externalId", "name", "regionName", "availabilityZone",
                  "hypervisorName", "openStackProjectId", "status", "adminState",
                  "disabledReason", "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
                  "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes",
                  "instanceCount", "facts", "lastSeenAt"
           FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1 AND "kind" = $2 AND "externalId" = $3 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(cloud_id)
    .bind(kind)
    .bind(external_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DomainError::ServiceUnavailable(format!("Could not read OpenStack resource: {e}")))?;

    let Some(part_row) = part_row else {
        return Err(DomainError::NotFound(
            "OpenStack resource not found.".to_string(),
        ));
    };
    let part = openstack_resource_row_json(&part_row);
    let part_name: Option<String> = part_row.try_get("name").unwrap_or(None);
    let part_region: Option<String> = part_row.try_get("regionName").unwrap_or(None);
    let part_az: Option<String> = part_row.try_get("availabilityZone").unwrap_or(None);
    let part_hyp: Option<String> = part_row.try_get("hypervisorName").unwrap_or(None);
    let part_proj: Option<String> = part_row.try_get("openStackProjectId").unwrap_or(None);

    let affected = sqlx::query(
        r#"SELECT "kind", "openStackProjectId"
           FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1
             AND "deletedAt" IS NULL
             AND "kind" IN ('Instance', 'Volume', 'Router', 'FloatingIp')
             AND (
               ($2 = 'Hypervisor' AND ("hypervisorName" = $3 OR "hypervisorName" = $4))
               OR ($2 = 'AvailabilityZone' AND "availabilityZone" = COALESCE($5, $3))
               OR ($2 = 'Region' AND "regionName" = COALESCE($6, $3))
               OR ($2 = 'Project' AND "openStackProjectId" = $3)
               OR ($2 = 'Instance' AND "externalId" = $3)
               OR ($2 = 'Network' AND ("facts"->>'networkId' = $3 OR "openStackProjectId" = $7))
               OR ($2 = 'StoragePool' AND ("facts"->>'host' = $3 OR "facts"->>'pool' = $3))
               OR ($2 = 'Service' AND ("hypervisorName" = $4 OR "regionName" = $6))
             )"#,
    )
    .bind(cloud_id)
    .bind(kind)
    .bind(external_id)
    .bind(&part_name)
    .bind(&part_az)
    .bind(&part_region)
    .bind(&part_proj)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut inst_cnt = 0i64;
    let mut vol_cnt = 0i64;
    let mut router_cnt = 0i64;
    let mut fip_cnt = 0i64;
    let mut by_proj: BTreeMap<String, (i64, i64, i64, i64)> = BTreeMap::new();
    for r in affected {
        let k: String = r.try_get("kind").unwrap_or_default();
        let pid: Option<String> = r.try_get("openStackProjectId").unwrap_or(None);
        match k.as_str() {
            "Instance" => inst_cnt += 1,
            "Volume" => vol_cnt += 1,
            "Router" => router_cnt += 1,
            "FloatingIp" => fip_cnt += 1,
            _ => {}
        }
        if let Some(p) = pid.filter(|s| !s.trim().is_empty()) {
            let e = by_proj.entry(p).or_insert((0, 0, 0, 0));
            match k.as_str() {
                "Instance" => e.0 += 1,
                "Volume" => e.1 += 1,
                "Router" => e.2 += 1,
                "FloatingIp" => e.3 += 1,
                _ => {}
            }
        }
    }
    if let Some(p) = part_proj.filter(|s| !s.trim().is_empty()) {
        by_proj.entry(p).or_insert((0, 0, 0, 0));
    }

    let proj_ids: Vec<String> = by_proj.keys().cloned().collect();
    let proj_names: HashMap<String, String> = if proj_ids.is_empty() {
        HashMap::new()
    } else {
        sqlx::query_as::<_, (String, Option<String>)>(
            r#"SELECT "externalId", "name" FROM "OpenStackResource"
               WHERE "openStackCloudId" = $1 AND "kind" = 'Project'
                 AND "externalId" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(cloud_id)
        .bind(&proj_ids)
        .fetch_all(pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(id, name)| name.map(|n| (id, n)))
        .collect()
    };

    let projects: Vec<Value> = by_proj
        .into_iter()
        .map(|(pid, (i, v, rt, f))| {
            json!({
                "projectId": pid,
                "projectName": proj_names.get(&pid).cloned().unwrap_or_else(|| pid.clone()),
                "instanceCount": i,
                "volumeCount": v,
                "routerCount": rt,
                "floatingIpCount": f,
            })
        })
        .collect();
    let total_projects = projects.len();
    let _ = part_hyp;

    Ok(json!({
        "part": part,
        "instanceCount": inst_cnt,
        "volumeCount": vol_cnt,
        "routerCount": router_cnt,
        "floatingIpCount": fip_cnt,
        "projects": projects,
        "totalProjects": total_projects,
        "isReachKnown": true,
    }))
}

async fn handle_openstack_cloud_action(
    state: Arc<CoreDomainState>,
    action: &'static str,
    cloud_id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let cid_str = parse_uuid(&cloud_id, "Invalid cloudId.")?;
    let is_write = action == "storage-pool-ceph-confirm";
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, is_write).await?;
    check_dynamic_model_permission(
        "OpenStackCloud",
        &props,
        if is_write {
            DatabaseRequestType::Update
        } else {
            DatabaseRequestType::Read
        },
    )?;

    let Some(pool) = state.store.pg_pool() else {
        if is_write {
            return Err(DomainError::BadData(
                "OpenStack inventory updates require PostgreSQL storage.".to_string(),
            ));
        }
        return Ok(Json(match action {
            "inventory-summary" => json!({
                "countsByKind": {},
                "regions": [],
                "availabilityZones": [],
                "hypervisorSummary": { "total": 0, "up": 0, "down": 0 },
                "vcpuCapacity": 0,
                "vcpuAllocated": 0,
                "memoryCapacityBytes": 0,
                "memoryAllocatedBytes": 0,
                "diskCapacityBytes": 0,
                "diskAllocatedBytes": 0,
            }),
            "rows" => json!({ "rows": [], "nextExternalId": null }),
            "counts" => json!({ "rows": [] }),
            "project-summaries" => json!({ "summaries": [] }),
            "host-impact" => json!({ "impact": null }),
            "blast-radius" => json!({
                "instanceCount": 0,
                "volumeCount": 0,
                "routerCount": 0,
                "floatingIpCount": 0,
                "projects": [],
                "totalProjects": 0,
                "isReachKnown": false,
            }),
            "needs-attention" => json!({ "items": [] }),
            "usage" => json!({ "rows": [], "totalEstimatedCost": 0.0, "period": null }),
            _ => json!({}),
        }));
    };
    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let cid = Uuid::parse_str(&cid_str)
        .map_err(|_| DomainError::BadData("Invalid cloudId.".to_string()))?;
    verify_openstack_cloud_in_project(pool, pid, cid).await?;

    let region_filter = body_opt_str(&payload, "regionName").map(str::to_string);

    match action {
        "inventory-summary" => {
            let rows = sqlx::query(
                r#"SELECT "kind", "regionName", "availabilityZone", "status", "name",
                          "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
                          "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes"
                   FROM "OpenStackResource"
                   WHERE "openStackCloudId" = $1
                     AND "deletedAt" IS NULL
                     AND ($2::text IS NULL OR "regionName" = $2)"#,
            )
            .bind(cid)
            .bind(&region_filter)
            .fetch_all(pool)
            .await
            .map_err(|e| {
                DomainError::ServiceUnavailable(format!("OpenStack summary query failed: {e}"))
            })?;

            let mut regions: BTreeSet<String> = BTreeSet::new();
            let mut zones: BTreeSet<String> = BTreeSet::new();
            let mut counts_by_kind: BTreeMap<String, i64> = BTreeMap::new();
            let mut services: BTreeSet<String> = BTreeSet::new();
            let mut active_instances = 0i64;
            let mut down_services = 0i64;
            let mut vcpu_cap = 0i64;
            let mut vcpu_alloc = 0i64;
            let mut mem_cap = 0i64;
            let mut mem_alloc = 0i64;
            let mut storage_cap = 0i64;
            let mut storage_used = 0i64;

            for r in &rows {
                let kind: String = r.try_get("kind").unwrap_or_default();
                *counts_by_kind.entry(kind.clone()).or_insert(0) += 1;
                if let Some(reg) = r
                    .try_get::<Option<String>, _>("regionName")
                    .unwrap_or(None)
                    .filter(|s| !s.is_empty())
                {
                    regions.insert(reg);
                }
                if let Some(az) = r
                    .try_get::<Option<String>, _>("availabilityZone")
                    .unwrap_or(None)
                    .filter(|s| !s.is_empty())
                {
                    zones.insert(az);
                }
                let st: String = r
                    .try_get::<Option<String>, _>("status")
                    .unwrap_or(None)
                    .unwrap_or_default();
                match kind.as_str() {
                    "Instance" => {
                        if st.eq_ignore_ascii_case("active") {
                            active_instances += 1;
                        }
                    }
                    "Service" | "Api" => {
                        if let Some(n) = r
                            .try_get::<Option<String>, _>("name")
                            .unwrap_or(None)
                            .filter(|s| !s.is_empty())
                        {
                            services.insert(n);
                        }
                        if kind == "Service"
                            && (st.eq_ignore_ascii_case("down") || st.eq_ignore_ascii_case("error"))
                        {
                            down_services += 1;
                        }
                    }
                    "Hypervisor" => {
                        vcpu_cap += i64::from(
                            r.try_get::<Option<i32>, _>("vcpuCapacity")
                                .unwrap_or(None)
                                .unwrap_or(0),
                        );
                        vcpu_alloc += i64::from(
                            r.try_get::<Option<i32>, _>("vcpuAllocated")
                                .unwrap_or(None)
                                .unwrap_or(0),
                        );
                        mem_cap += r
                            .try_get::<Option<i64>, _>("memoryCapacityBytes")
                            .unwrap_or(None)
                            .unwrap_or(0);
                        mem_alloc += r
                            .try_get::<Option<i64>, _>("memoryAllocatedBytes")
                            .unwrap_or(None)
                            .unwrap_or(0);
                    }
                    "StoragePool" => {
                        storage_cap += r
                            .try_get::<Option<i64>, _>("diskCapacityBytes")
                            .unwrap_or(None)
                            .unwrap_or(0);
                        storage_used += r
                            .try_get::<Option<i64>, _>("diskAllocatedBytes")
                            .unwrap_or(None)
                            .unwrap_or(0);
                    }
                    _ => {}
                }
            }
            let k = |name: &str| counts_by_kind.get(name).copied().unwrap_or(0);
            let region_count = (regions.len() as i64).max(k("Region"));
            let az_count = (zones.len() as i64).max(k("AvailabilityZone"));

            Ok(Json(json!({
                "regionCount": region_count,
                "availabilityZoneCount": az_count,
                "hypervisorCount": k("Hypervisor"),
                "instanceCount": k("Instance"),
                "activeInstanceCount": active_instances,
                "volumeCount": k("Volume"),
                "networkCount": k("Network"),
                "routerCount": k("Router"),
                "floatingIpCount": k("FloatingIp"),
                "projectCount": k("Project"),
                "serviceCount": k("Service"),
                "downServiceCount": down_services,
                "vcpuCapacity": vcpu_cap,
                "vcpuAllocated": vcpu_alloc,
                "memoryCapacityBytes": mem_cap,
                "memoryAllocatedBytes": mem_alloc,
                "storageCapacityBytes": storage_cap,
                "storageUsedBytes": storage_used,
                "bareMetalNodeCount": k("BareMetalNode"),
                "containerClusterCount": k("ContainerCluster"),
                "stackCount": k("Stack"),
                "loadBalancerCount": k("LoadBalancer"),
                "databaseInstanceCount": k("DatabaseInstance"),
                "shareCount": k("Share"),
                "dnsZoneCount": k("DnsZone"),
                "objectContainerCount": k("ObjectContainer"),
                "services": services.into_iter().collect::<Vec<_>>(),
                "closedServices": [],
                "countsByKind": counts_by_kind,
            })))
        }
        "bare-metal-classes" => {
            let rows = sqlx::query(
                r#"SELECT COALESCE(NULLIF(TRIM("facts"->>'resourceClass'), ''), 'unclassified') AS "cls",
                          "status", "adminState", "facts"
                   FROM "OpenStackResource"
                   WHERE "openStackCloudId" = $1
                     AND "kind" = 'BareMetalNode'
                     AND "deletedAt" IS NULL
                     AND ($2::text IS NULL OR "regionName" = $2)"#,
            )
            .bind(cid)
            .bind(&region_filter)
            .fetch_all(pool)
            .await
            .map_err(|e| DomainError::ServiceUnavailable(format!("OpenStack bare metal query failed: {e}")))?;

            let mut by_cls: BTreeMap<String, (i64, i64, i64, i64, i64)> = BTreeMap::new();
            for r in rows {
                let cls: String = r
                    .try_get("cls")
                    .unwrap_or_else(|_| "unclassified".to_string());
                let st: String = r
                    .try_get::<Option<String>, _>("status")
                    .unwrap_or(None)
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let adm: String = r
                    .try_get::<Option<String>, _>("adminState")
                    .unwrap_or(None)
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let facts: Value = r
                    .try_get::<Option<Value>, _>("facts")
                    .unwrap_or(None)
                    .unwrap_or(Value::Null);
                let e = by_cls.entry(cls).or_insert((0, 0, 0, 0, 0));
                e.0 += 1;
                if st == "available" {
                    e.1 += 1;
                } else if st == "active" {
                    e.2 += 1;
                } else if st.contains("fail") || st == "error" {
                    e.3 += 1;
                }
                if adm == "maintenance" || facts.get("maintenance") == Some(&Value::Bool(true)) {
                    e.4 += 1;
                }
            }
            let classes: Vec<Value> = by_cls
                .into_iter()
                .map(|(cls, (t, av, ac, fl, mn))| {
                    json!({
                        "resourceClass": cls,
                        "totalCount": t,
                        "availableCount": av,
                        "activeCount": ac,
                        "failedCount": fl,
                        "maintenanceCount": mn,
                    })
                })
                .collect();
            Ok(Json(json!({ "classes": classes })))
        }
        "bare-metal-failed-nodes" => {
            let resource_class = match payload.get("resourceClass") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if s.len() <= 128 => Some(s.trim().to_string()),
                _ => {
                    return Err(DomainError::BadData(
                        "resourceClass must be a string up to 128 characters or null.".to_string(),
                    ));
                }
            };
            let rows = sqlx::query(
                r#"SELECT "_id", "kind", "externalId", "name", "regionName", "availabilityZone",
                          "hypervisorName", "openStackProjectId", "status", "adminState",
                          "disabledReason", "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
                          "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes",
                          "instanceCount", "facts", "lastSeenAt"
                   FROM "OpenStackResource"
                   WHERE "openStackCloudId" = $1
                     AND "kind" = 'BareMetalNode'
                     AND "deletedAt" IS NULL
                     AND (LOWER(COALESCE("status", '')) LIKE '%fail%' OR LOWER(COALESCE("status", '')) = 'error')
                     AND ($2::text IS NULL OR "regionName" = $2)
                     AND ($3::text IS NULL OR COALESCE("facts"->>'resourceClass', '') = $3)
                   ORDER BY "externalId" ASC
                   LIMIT 201"#,
            )
            .bind(cid)
            .bind(&region_filter)
            .bind(&resource_class)
            .fetch_all(pool)
            .await
            .map_err(|e| DomainError::ServiceUnavailable(format!("OpenStack failed nodes query failed: {e}")))?;

            let is_truncated = rows.len() > 200;
            let items: Vec<Value> = rows
                .iter()
                .take(200)
                .map(openstack_resource_row_json)
                .collect();
            Ok(Json(json!({ "rows": items, "isTruncated": is_truncated })))
        }
        "needs-attention" => {
            let rows = sqlx::query(
                r#"SELECT "_id", "kind", "externalId", "name", "regionName", "availabilityZone",
                          "hypervisorName", "openStackProjectId", "status", "adminState",
                          "disabledReason", "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
                          "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes",
                          "instanceCount", "facts", "lastSeenAt"
                   FROM "OpenStackResource"
                   WHERE "openStackCloudId" = $1
                     AND "deletedAt" IS NULL
                     AND ($2::text IS NULL OR "regionName" = $2)
                   ORDER BY "kind" ASC, "externalId" ASC"#,
            )
            .bind(cid)
            .bind(&region_filter)
            .fetch_all(pool)
            .await
            .map_err(|e| {
                DomainError::ServiceUnavailable(format!("OpenStack attention query failed: {e}"))
            })?;

            let mut totals_by_kind: BTreeMap<String, i64> = BTreeMap::new();
            let mut matched: Vec<Value> = Vec::new();
            for r in &rows {
                let kind: String = r.try_get("kind").unwrap_or_default();
                let st: Option<String> = r.try_get("status").unwrap_or(None);
                let adm: Option<String> = r.try_get("adminState").unwrap_or(None);
                if openstack_row_needs_attention(st.as_deref(), adm.as_deref(), &kind) {
                    *totals_by_kind.entry(kind).or_insert(0) += 1;
                    if matched.len() < 200 {
                        matched.push(openstack_resource_row_json(r));
                    }
                }
            }
            let left_out: Vec<Value> = if rows.len() > 200 && matched.len() == 200 {
                vec![
                    json!({ "kind": "all", "count": totals_by_kind.values().sum::<i64>().saturating_sub(200) }),
                ]
            } else {
                Vec::new()
            };
            Ok(Json(json!({
                "rows": matched,
                "totalsByKind": totals_by_kind,
                "leftOut": left_out,
            })))
        }
        "region-summaries" => {
            let rows = sqlx::query(
                r#"SELECT COALESCE(NULLIF(TRIM("regionName"), ''), 'default') AS "reg",
                          "kind", "status", "vcpuCapacity", "vcpuAllocated",
                          "memoryCapacityBytes", "memoryAllocatedBytes"
                   FROM "OpenStackResource"
                   WHERE "openStackCloudId" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(cid)
            .fetch_all(pool)
            .await
            .map_err(|e| {
                DomainError::ServiceUnavailable(format!("OpenStack region summaries failed: {e}"))
            })?;

            #[derive(Default)]
            struct RegAcc {
                hypervisors: i64,
                instances: i64,
                active_instances: i64,
                down_services: i64,
                vcpu_cap: i64,
                vcpu_alloc: i64,
                mem_cap: i64,
                mem_alloc: i64,
            }
            let mut by_reg: BTreeMap<String, RegAcc> = BTreeMap::new();
            for r in rows {
                let reg: String = r.try_get("reg").unwrap_or_else(|_| "default".to_string());
                let kind: String = r.try_get("kind").unwrap_or_default();
                let st: String = r
                    .try_get::<Option<String>, _>("status")
                    .unwrap_or(None)
                    .unwrap_or_default();
                let acc = by_reg.entry(reg).or_default();
                match kind.as_str() {
                    "Hypervisor" => {
                        acc.hypervisors += 1;
                        acc.vcpu_cap += i64::from(
                            r.try_get::<Option<i32>, _>("vcpuCapacity")
                                .unwrap_or(None)
                                .unwrap_or(0),
                        );
                        acc.vcpu_alloc += i64::from(
                            r.try_get::<Option<i32>, _>("vcpuAllocated")
                                .unwrap_or(None)
                                .unwrap_or(0),
                        );
                        acc.mem_cap += r
                            .try_get::<Option<i64>, _>("memoryCapacityBytes")
                            .unwrap_or(None)
                            .unwrap_or(0);
                        acc.mem_alloc += r
                            .try_get::<Option<i64>, _>("memoryAllocatedBytes")
                            .unwrap_or(None)
                            .unwrap_or(0);
                    }
                    "Instance" => {
                        acc.instances += 1;
                        if st.eq_ignore_ascii_case("active") {
                            acc.active_instances += 1;
                        }
                    }
                    "Service"
                        if st.eq_ignore_ascii_case("down") || st.eq_ignore_ascii_case("error") =>
                    {
                        acc.down_services += 1;
                    }
                    _ => {}
                }
            }
            let regions: Vec<Value> = by_reg
                .into_iter()
                .map(|(reg, a)| {
                    json!({
                        "regionName": reg,
                        "hypervisorCount": a.hypervisors,
                        "instanceCount": a.instances,
                        "activeInstanceCount": a.active_instances,
                        "downServiceCount": a.down_services,
                        "vcpuCapacity": a.vcpu_cap,
                        "vcpuAllocated": a.vcpu_alloc,
                        "memoryCapacityBytes": a.mem_cap,
                        "memoryAllocatedBytes": a.mem_alloc,
                    })
                })
                .collect();
            Ok(Json(json!({ "regions": regions })))
        }
        "top-consumers" => {
            let rows = sqlx::query(
                r#"SELECT "kind", "externalId", "name", "openStackProjectId",
                          "diskAllocatedBytes", "diskCapacityBytes"
                   FROM "OpenStackResource"
                   WHERE "openStackCloudId" = $1
                     AND "deletedAt" IS NULL
                     AND "kind" IN ('Project', 'Instance', 'Volume')
                     AND ($2::text IS NULL OR "regionName" = $2)"#,
            )
            .bind(cid)
            .bind(&region_filter)
            .fetch_all(pool)
            .await
            .map_err(|e| {
                DomainError::ServiceUnavailable(format!("OpenStack top consumers failed: {e}"))
            })?;

            let mut names: HashMap<String, String> = HashMap::new();
            let mut inst_by_proj: HashMap<String, i64> = HashMap::new();
            let mut vol_by_proj: HashMap<String, i64> = HashMap::new();
            for r in rows {
                let kind: String = r.try_get("kind").unwrap_or_default();
                let ext: String = r.try_get("externalId").unwrap_or_default();
                let name: Option<String> = r.try_get("name").unwrap_or(None);
                let os_proj: Option<String> = r.try_get("openStackProjectId").unwrap_or(None);
                match kind.as_str() {
                    "Project" => {
                        if let Some(n) = name {
                            names.insert(ext, n);
                        }
                    }
                    "Instance" => {
                        if let Some(p) = os_proj.filter(|s| !s.is_empty()) {
                            *inst_by_proj.entry(p).or_insert(0) += 1;
                        }
                    }
                    "Volume" => {
                        if let Some(p) = os_proj.filter(|s| !s.is_empty()) {
                            let b = r
                                .try_get::<Option<i64>, _>("diskAllocatedBytes")
                                .unwrap_or(None)
                                .or_else(|| {
                                    r.try_get::<Option<i64>, _>("diskCapacityBytes")
                                        .unwrap_or(None)
                                })
                                .unwrap_or(0);
                            *vol_by_proj.entry(p).or_insert(0) += b;
                        }
                    }
                    _ => {}
                }
            }
            let mut inst_vec: Vec<(String, i64)> = inst_by_proj.into_iter().collect();
            inst_vec.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let mut vol_vec: Vec<(String, i64)> = vol_by_proj.into_iter().collect();
            vol_vec.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

            Ok(Json(json!({
                "projectsByInstances": inst_vec.into_iter().take(20).map(|(pid, count)| json!({
                    "projectId": pid,
                    "projectName": names.get(&pid).cloned().unwrap_or_else(|| pid.clone()),
                    "count": count,
                })).collect::<Vec<_>>(),
                "projectsByVolumeBytes": vol_vec.into_iter().take(20).map(|(pid, bytes)| json!({
                    "projectId": pid,
                    "projectName": names.get(&pid).cloned().unwrap_or_else(|| pid.clone()),
                    "bytes": bytes,
                })).collect::<Vec<_>>(),
            })))
        }
        "blast-radius" => {
            let kind = body_opt_str(&payload, "kind")
                .ok_or_else(|| DomainError::BadData("kind is required.".to_string()))?;
            if !OPENSTACK_VALID_KINDS.contains(&kind) {
                return Err(DomainError::BadData(format!(
                    "Unsupported OpenStack resource kind \"{kind}\"."
                )));
            }
            let ext_id = body_opt_str(&payload, "externalId")
                .ok_or_else(|| DomainError::BadData("externalId is required.".to_string()))?;
            let blast = compute_openstack_blast_radius(pool, cid, kind, ext_id).await?;
            Ok(Json(blast))
        }
        "services" => {
            let search = body_opt_str(&payload, "search").unwrap_or("");
            if search.len() > 255 {
                return Err(DomainError::BadData(
                    "search must be at most 255 characters.".to_string(),
                ));
            }
            let pattern = if search.is_empty() {
                None
            } else {
                Some(format!("%{}%", search.to_ascii_lowercase()))
            };
            let rows = sqlx::query(
                r#"SELECT "_id", "kind", "externalId", "name", "regionName", "availabilityZone",
                          "hypervisorName", "openStackProjectId", "status", "adminState",
                          "disabledReason", "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
                          "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes",
                          "instanceCount", "facts", "lastSeenAt"
                   FROM "OpenStackResource"
                   WHERE "openStackCloudId" = $1
                     AND "kind" IN ('Service', 'Api')
                     AND "deletedAt" IS NULL
                     AND ($2::text IS NULL OR LOWER(COALESCE("name", '')) LIKE $2 OR LOWER(COALESCE("hypervisorName", '')) LIKE $2)
                   ORDER BY "name" ASC, "externalId" ASC
                   LIMIT 500"#,
            )
            .bind(cid)
            .bind(&pattern)
            .fetch_all(pool)
            .await
            .map_err(|e| DomainError::ServiceUnavailable(format!("OpenStack services query failed: {e}")))?;

            let workers: Vec<Value> = rows.iter().map(openstack_resource_row_json).collect();
            Ok(Json(json!({ "workers": workers, "leftOut": [] })))
        }
        "rows" => {
            let kind = body_opt_str(&payload, "kind")
                .ok_or_else(|| DomainError::BadData("kind is required.".to_string()))?;
            if !OPENSTACK_VALID_KINDS.contains(&kind) {
                return Err(DomainError::BadData(format!(
                    "Unsupported OpenStack resource kind \"{kind}\"."
                )));
            }
            let after_ext = body_opt_str(&payload, "afterExternalId").map(str::to_string);
            let status_filter = body_opt_str(&payload, "status").map(str::to_string);
            let limit = payload
                .get("limit")
                .and_then(Value::as_i64)
                .unwrap_or(100)
                .clamp(1, 1000);

            let rows = sqlx::query(
                r#"SELECT "_id", "kind", "externalId", "name", "regionName", "availabilityZone",
                          "hypervisorName", "openStackProjectId", "status", "adminState",
                          "disabledReason", "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
                          "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes",
                          "instanceCount", "facts", "lastSeenAt"
                   FROM "OpenStackResource"
                   WHERE "openStackCloudId" = $1
                     AND "kind" = $2
                     AND "deletedAt" IS NULL
                     AND ($3::text IS NULL OR "externalId" > $3)
                     AND ($4::text IS NULL OR "regionName" = $4)
                     AND ($5::text IS NULL OR LOWER(COALESCE("status", '')) = LOWER($5))
                   ORDER BY "externalId" ASC
                   LIMIT $6"#,
            )
            .bind(cid)
            .bind(kind)
            .bind(&after_ext)
            .bind(&region_filter)
            .bind(&status_filter)
            .bind(limit + 1)
            .fetch_all(pool)
            .await
            .map_err(|e| {
                DomainError::ServiceUnavailable(format!("OpenStack rows query failed: {e}"))
            })?;

            let has_more = rows.len() as i64 > limit;
            let page: Vec<Value> = rows
                .iter()
                .take(limit as usize)
                .map(openstack_resource_row_json)
                .collect();
            let next_ext = if has_more {
                page.last()
                    .and_then(|v| v.get("externalId"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            } else {
                None
            };
            Ok(Json(json!({ "rows": page, "nextExternalId": next_ext })))
        }
        "counts" => {
            let kind = body_opt_str(&payload, "kind")
                .ok_or_else(|| DomainError::BadData("kind is required.".to_string()))?;
            let by = body_opt_str(&payload, "by")
                .ok_or_else(|| DomainError::BadData("by is required.".to_string()))?;
            let col = match by {
                "status" => "\"status\"",
                "regionName" => "\"regionName\"",
                "availabilityZone" => "\"availabilityZone\"",
                "adminState" => "\"adminState\"",
                "openStackProjectId" => "\"openStackProjectId\"",
                "hypervisorName" => "\"hypervisorName\"",
                _ => {
                    return Err(DomainError::BadData(format!(
                        "Unsupported counts grouping field \"{by}\"."
                    )));
                }
            };
            let sql = format!(
                r#"SELECT COALESCE({col}, '') AS "val", COUNT(*)::bigint AS "cnt"
                   FROM "OpenStackResource"
                   WHERE "openStackCloudId" = $1 AND "kind" = $2 AND "deletedAt" IS NULL
                   GROUP BY {col}
                   ORDER BY "cnt" DESC, "val" ASC"#
            );
            let rows: Vec<(String, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(cid)
                .bind(kind)
                .fetch_all(pool)
                .await
                .map_err(|e| {
                    DomainError::ServiceUnavailable(format!("OpenStack counts query failed: {e}"))
                })?;
            Ok(Json(json!({
                "rows": rows.into_iter().map(|(v, c)| json!({ "value": v, "count": c })).collect::<Vec<_>>()
            })))
        }
        "project-summaries" => {
            let wanted_ids: Vec<String> = payload
                .get("projectIds")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let rows = sqlx::query(
                r#"SELECT "_id", "kind", "externalId", "name", "regionName", "availabilityZone",
                          "hypervisorName", "openStackProjectId", "status", "adminState",
                          "disabledReason", "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
                          "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes",
                          "instanceCount", "facts", "lastSeenAt"
                   FROM "OpenStackResource"
                   WHERE "openStackCloudId" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(cid)
            .fetch_all(pool)
            .await
            .map_err(|e| {
                DomainError::ServiceUnavailable(format!("OpenStack project summaries failed: {e}"))
            })?;

            let filter_set: HashSet<String> = wanted_ids.into_iter().collect();
            #[derive(Default)]
            struct ProjSum {
                name: Option<String>,
                instances: i64,
                active_instances: i64,
                volumes: i64,
                networks: i64,
                routers: i64,
                floating_ips: i64,
                attention: i64,
            }
            let mut sums: BTreeMap<String, ProjSum> = BTreeMap::new();
            let mut att_rows: Vec<Value> = Vec::new();
            let mut att_by_kind: BTreeMap<String, i64> = BTreeMap::new();

            for r in &rows {
                let kind: String = r.try_get("kind").unwrap_or_default();
                let ext: String = r.try_get("externalId").unwrap_or_default();
                let os_proj: Option<String> = r.try_get("openStackProjectId").unwrap_or(None);
                let target_pid = if kind == "Project" {
                    Some(ext.clone())
                } else {
                    os_proj.filter(|s| !s.is_empty())
                };
                let Some(tpid) = target_pid else { continue };
                if !filter_set.is_empty() && !filter_set.contains(&tpid) {
                    continue;
                }
                let entry = sums.entry(tpid).or_default();
                let st: Option<String> = r.try_get("status").unwrap_or(None);
                let adm: Option<String> = r.try_get("adminState").unwrap_or(None);
                match kind.as_str() {
                    "Project" => {
                        entry.name = r.try_get("name").unwrap_or(None);
                    }
                    "Instance" => {
                        entry.instances += 1;
                        if st
                            .as_deref()
                            .is_some_and(|s| s.eq_ignore_ascii_case("active"))
                        {
                            entry.active_instances += 1;
                        }
                    }
                    "Volume" => entry.volumes += 1,
                    "Network" => entry.networks += 1,
                    "Router" => entry.routers += 1,
                    "FloatingIp" => entry.floating_ips += 1,
                    _ => {}
                }
                if openstack_row_needs_attention(st.as_deref(), adm.as_deref(), &kind) {
                    entry.attention += 1;
                    *att_by_kind.entry(kind).or_insert(0) += 1;
                    if att_rows.len() < 100 {
                        att_rows.push(openstack_resource_row_json(r));
                    }
                }
            }
            let summaries: Vec<Value> = sums
                .into_iter()
                .map(|(pid, s)| {
                    json!({
                        "projectId": pid,
                        "projectName": s.name.unwrap_or_else(|| pid.clone()),
                        "instanceCount": s.instances,
                        "activeInstanceCount": s.active_instances,
                        "volumeCount": s.volumes,
                        "networkCount": s.networks,
                        "routerCount": s.routers,
                        "floatingIpCount": s.floating_ips,
                        "attentionCount": s.attention,
                    })
                })
                .collect();
            Ok(Json(json!({
                "summaries": summaries,
                "attention": { "rows": att_rows, "totalsByKind": att_by_kind, "leftOut": [] },
            })))
        }
        "project-overview" => {
            let os_proj = body_opt_str(&payload, "projectId")
                .ok_or_else(|| DomainError::BadData("projectId is required.".to_string()))?;
            let rows = sqlx::query(
                r#"SELECT "_id", "kind", "externalId", "name", "regionName", "availabilityZone",
                          "hypervisorName", "openStackProjectId", "status", "adminState",
                          "disabledReason", "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
                          "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes",
                          "instanceCount", "facts", "lastSeenAt"
                   FROM "OpenStackResource"
                   WHERE "openStackCloudId" = $1
                     AND "deletedAt" IS NULL
                     AND ("openStackProjectId" = $2 OR ("kind" = 'Project' AND "externalId" = $2))"#,
            )
            .bind(cid)
            .bind(os_proj)
            .fetch_all(pool)
            .await
            .map_err(|e| DomainError::ServiceUnavailable(format!("OpenStack project overview failed: {e}")))?;

            let mut proj_name = os_proj.to_string();
            let mut instances = 0i64;
            let mut active = 0i64;
            let mut volumes = 0i64;
            let mut networks = 0i64;
            let mut routers = 0i64;
            let mut fips = 0i64;
            let mut att_rows: Vec<Value> = Vec::new();
            let mut att_by_kind: BTreeMap<String, i64> = BTreeMap::new();
            let mut hyps_used: HashMap<String, i64> = HashMap::new();

            for r in &rows {
                let kind: String = r.try_get("kind").unwrap_or_default();
                let st: Option<String> = r.try_get("status").unwrap_or(None);
                let adm: Option<String> = r.try_get("adminState").unwrap_or(None);
                match kind.as_str() {
                    "Project" => {
                        if let Some(n) = r
                            .try_get::<Option<String>, _>("name")
                            .unwrap_or(None)
                            .filter(|s| !s.is_empty())
                        {
                            proj_name = n;
                        }
                    }
                    "Instance" => {
                        instances += 1;
                        if st
                            .as_deref()
                            .is_some_and(|s| s.eq_ignore_ascii_case("active"))
                        {
                            active += 1;
                        }
                        if let Some(h) = r
                            .try_get::<Option<String>, _>("hypervisorName")
                            .unwrap_or(None)
                            .filter(|s| !s.is_empty())
                        {
                            *hyps_used.entry(h).or_insert(0) += 1;
                        }
                    }
                    "Volume" => volumes += 1,
                    "Network" => networks += 1,
                    "Router" => routers += 1,
                    "FloatingIp" => fips += 1,
                    _ => {}
                }
                if openstack_row_needs_attention(st.as_deref(), adm.as_deref(), &kind) {
                    *att_by_kind.entry(kind).or_insert(0) += 1;
                    att_rows.push(openstack_resource_row_json(r));
                }
            }
            let hyp_names: Vec<String> = hyps_used.keys().cloned().collect();
            let hosts_down: Vec<Value> = if hyp_names.is_empty() {
                Vec::new()
            } else {
                sqlx::query(
                    r#"SELECT "externalId", "name", "regionName"
                       FROM "OpenStackResource"
                       WHERE "openStackCloudId" = $1
                         AND "kind" = 'Hypervisor'
                         AND "deletedAt" IS NULL
                         AND LOWER(COALESCE("status", '')) IN ('down', 'error')
                         AND ("name" = ANY($2) OR "externalId" = ANY($2))"#,
                )
                .bind(cid)
                .bind(&hyp_names)
                .fetch_all(pool)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|h| {
                    let hname: String = h
                        .try_get::<Option<String>, _>("name")
                        .unwrap_or(None)
                        .unwrap_or_default();
                    let ext: String = h.try_get("externalId").unwrap_or_default();
                    let reg: Option<String> = h.try_get("regionName").unwrap_or(None);
                    let cnt = hyps_used
                        .get(&hname)
                        .or_else(|| hyps_used.get(&ext))
                        .copied()
                        .unwrap_or(0);
                    json!({
                        "hypervisorName": hname,
                        "regionName": reg,
                        "externalId": ext,
                        "instanceCount": cnt,
                    })
                })
                .collect()
            };

            Ok(Json(json!({
                "summary": {
                    "projectId": os_proj,
                    "projectName": proj_name,
                    "instanceCount": instances,
                    "activeInstanceCount": active,
                    "volumeCount": volumes,
                    "networkCount": networks,
                    "routerCount": routers,
                    "floatingIpCount": fips,
                },
                "attention": { "rows": att_rows, "totalsByKind": att_by_kind, "leftOut": [] },
                "hostsDown": hosts_down,
                "labels": [],
            })))
        }
        "domain-summaries" => {
            let rows = sqlx::query(
                r#"SELECT COALESCE(NULLIF(TRIM("facts"->>'domainId'), ''), 'default') AS "dom",
                          "status", "adminState"
                   FROM "OpenStackResource"
                   WHERE "openStackCloudId" = $1 AND "kind" = 'Project' AND "deletedAt" IS NULL"#,
            )
            .bind(cid)
            .fetch_all(pool)
            .await
            .map_err(|e| {
                DomainError::ServiceUnavailable(format!("OpenStack domain summaries failed: {e}"))
            })?;

            let mut by_dom: BTreeMap<String, (i64, i64)> = BTreeMap::new();
            for r in rows {
                let dom: String = r.try_get("dom").unwrap_or_else(|_| "default".to_string());
                let adm: String = r
                    .try_get::<Option<String>, _>("adminState")
                    .unwrap_or(None)
                    .unwrap_or_default();
                let e = by_dom.entry(dom).or_insert((0, 0));
                e.0 += 1;
                if !adm.eq_ignore_ascii_case("disabled") {
                    e.1 += 1;
                }
            }
            let summaries: Vec<Value> = by_dom
                .into_iter()
                .map(|(dom, (tot, en))| {
                    json!({
                        "domainId": dom,
                        "projectCount": tot,
                        "enabledProjectCount": en,
                    })
                })
                .collect();
            Ok(Json(json!({ "summaries": summaries })))
        }
        "domain-projects" => {
            let domain_id = body_opt_str(&payload, "domainId")
                .ok_or_else(|| DomainError::BadData("domainId is required.".to_string()))?;
            let project_ids: Vec<String> = sqlx::query_scalar(
                r#"SELECT "externalId" FROM "OpenStackResource"
                   WHERE "openStackCloudId" = $1
                     AND "kind" = 'Project'
                     AND "deletedAt" IS NULL
                     AND COALESCE(NULLIF(TRIM("facts"->>'domainId'), ''), 'default') = $2
                   ORDER BY "externalId" ASC"#,
            )
            .bind(cid)
            .bind(domain_id)
            .fetch_all(pool)
            .await
            .map_err(|e| {
                DomainError::ServiceUnavailable(format!("OpenStack domain projects failed: {e}"))
            })?;
            Ok(Json(json!({ "projectIds": project_ids })))
        }
        "topology" => {
            let rows = sqlx::query(
                r#"SELECT "_id", "kind", "externalId", "name", "regionName", "availabilityZone",
                          "hypervisorName", "openStackProjectId", "status", "adminState",
                          "disabledReason", "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
                          "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes",
                          "instanceCount", "facts", "lastSeenAt"
                   FROM "OpenStackResource"
                   WHERE "openStackCloudId" = $1
                     AND "deletedAt" IS NULL
                     AND "kind" IN ('Region', 'AvailabilityZone', 'Hypervisor', 'Network', 'Router', 'StoragePool', 'Service', 'Instance')
                     AND ($2::text IS NULL OR "regionName" = $2)
                   ORDER BY "kind" ASC, "externalId" ASC
                   LIMIT 2000"#,
            )
            .bind(cid)
            .bind(&region_filter)
            .fetch_all(pool)
            .await
            .map_err(|e| DomainError::ServiceUnavailable(format!("OpenStack topology query failed: {e}")))?;

            let mut regions = Vec::new();
            let mut zones = Vec::new();
            let mut hypervisors = Vec::new();
            let mut networks = Vec::new();
            let mut routers = Vec::new();
            let mut storage_pools = Vec::new();
            let mut services = Vec::new();
            let mut instances = Vec::new();
            for r in &rows {
                let kind: String = r.try_get("kind").unwrap_or_default();
                let item = openstack_resource_row_json(r);
                match kind.as_str() {
                    "Region" => regions.push(item),
                    "AvailabilityZone" => zones.push(item),
                    "Hypervisor" => hypervisors.push(item),
                    "Network" => networks.push(item),
                    "Router" => routers.push(item),
                    "StoragePool" => storage_pools.push(item),
                    "Service" => services.push(item),
                    "Instance" => instances.push(item),
                    _ => {}
                }
            }
            Ok(Json(json!({
                "regions": regions,
                "zones": zones,
                "hypervisors": hypervisors,
                "networks": networks,
                "routers": routers,
                "storagePools": storage_pools,
                "services": services,
                "instances": instances,
                "truncated": rows.len() >= 2000,
            })))
        }
        "reach-of-instance" => {
            let instance_id = body_opt_str(&payload, "instanceId")
                .ok_or_else(|| DomainError::BadData("instanceId is required.".to_string()))?;
            let inst_name: Option<String> = sqlx::query_scalar(
                r#"SELECT "name" FROM "OpenStackResource"
                   WHERE "openStackCloudId" = $1 AND "kind" = 'Instance'
                     AND "externalId" = $2 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(cid)
            .bind(instance_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()
            .flatten();

            let mut hosts: Vec<Value> = Vec::new();
            if check_dynamic_model_permission("Host", &props, DatabaseRequestType::Read).is_ok() {
                if let Some(ref name) = inst_name {
                    let hrows: Vec<(Uuid, String, String)> = sqlx::query_as(
                        r#"SELECT "_id", "name", "hostIdentifier" FROM "Host"
                           WHERE "projectId" = $1 AND "deletedAt" IS NULL
                             AND (LOWER("name") = LOWER($2) OR LOWER("hostIdentifier") = LOWER($2) OR LOWER("hostIdentifier") = LOWER($3))
                           LIMIT 20"#,
                    )
                    .bind(pid)
                    .bind(name)
                    .bind(instance_id)
                    .fetch_all(pool)
                    .await
                    .unwrap_or_default();
                    for (hid, hname, hident) in hrows {
                        hosts.push(json!({ "_id": hid.to_string(), "name": hname, "hostIdentifier": hident }));
                    }
                }
            }
            Ok(Json(json!({
                "hostCount": hosts.len(),
                "hosts": hosts,
                "kubernetesNodeCount": 0,
                "kubernetesNodes": [],
                "kubernetesClusters": [],
                "serviceCount": 0,
                "services": [],
            })))
        }
        "host-of-machine" => {
            let machine = body_opt_str(&payload, "machineName")
                .ok_or_else(|| DomainError::BadData("machineName is required.".to_string()))?;
            let host = if check_dynamic_model_permission("Host", &props, DatabaseRequestType::Read)
                .is_ok()
            {
                sqlx::query_as::<_, (Uuid, String, String)>(
                    r#"SELECT "_id", "name", "hostIdentifier" FROM "Host"
                       WHERE "projectId" = $1 AND "deletedAt" IS NULL
                         AND (LOWER("name") = LOWER($2) OR LOWER("hostIdentifier") = LOWER($2))
                       LIMIT 1"#,
                )
                .bind(pid)
                .bind(machine)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
                .map(|(id, name, ident)| json!({ "_id": id.to_string(), "name": name, "hostIdentifier": ident }))
            } else {
                None
            };
            Ok(Json(json!({ "host": host })))
        }
        "kubernetes-cluster-of-magnum-cluster" => {
            let ext_id = body_opt_str(&payload, "externalId")
                .ok_or_else(|| DomainError::BadData("externalId is required.".to_string()))?;
            let magnum_name: Option<String> = sqlx::query_scalar(
                r#"SELECT "name" FROM "OpenStackResource"
                   WHERE "openStackCloudId" = $1 AND "kind" = 'ContainerCluster'
                     AND "externalId" = $2 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(cid)
            .bind(ext_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()
            .flatten();
            let link = if check_dynamic_model_permission(
                "KubernetesCluster",
                &props,
                DatabaseRequestType::Read,
            )
            .is_ok()
            {
                if let Some(ref mname) = magnum_name {
                    sqlx::query_as::<_, (Uuid, String, String)>(
                        r#"SELECT "_id", "name", "clusterIdentifier" FROM "KubernetesCluster"
                           WHERE "projectId" = $1 AND "deletedAt" IS NULL
                             AND (LOWER("name") = LOWER($2) OR LOWER("clusterIdentifier") = LOWER($2))
                           LIMIT 1"#,
                    )
                    .bind(pid)
                    .bind(mname)
                    .fetch_optional(pool)
                    .await
                    .ok()
                    .flatten()
                    .map(|(id, name, ident)| json!({
                        "kubernetesClusterId": id.to_string(),
                        "name": name,
                        "clusterIdentifier": ident,
                    }))
                } else {
                    None
                }
            } else {
                None
            };
            Ok(Json(json!({ "link": link })))
        }
        "storage-pool-ceph" => {
            let ext_id = body_opt_str(&payload, "externalId")
                .ok_or_else(|| DomainError::BadData("externalId is required.".to_string()))?;
            let pool_row = sqlx::query(
                r#"SELECT "facts" FROM "OpenStackResource"
                   WHERE "openStackCloudId" = $1 AND "kind" = 'StoragePool'
                     AND "externalId" = $2 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(cid)
            .bind(ext_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| {
                DomainError::ServiceUnavailable(format!("Could not read storage pool: {e}"))
            })?
            .ok_or_else(|| {
                DomainError::NotFound("OpenStack storage pool not found.".to_string())
            })?;

            let facts: Value = pool_row
                .try_get::<Option<Value>, _>("facts")
                .unwrap_or(None)
                .unwrap_or_else(|| json!({}));

            let can_read_ceph =
                check_dynamic_model_permission("CephCluster", &props, DatabaseRequestType::Read)
                    .is_ok();
            let ceph_clusters: Vec<(Uuid, String, Option<i32>, Option<f64>)> = if can_read_ceph {
                sqlx::query_as(
                    r#"SELECT "_id", "name", "healthStatus", "capacityUsedPercent"::double precision
                       FROM "CephCluster"
                       WHERE "projectId" = $1 AND "deletedAt" IS NULL
                       ORDER BY "name" ASC"#,
                )
                .bind(pid)
                .fetch_all(pool)
                .await
                .unwrap_or_default()
            } else {
                Vec::new()
            };

            let linked_cluster_id = facts
                .get("cephClusterId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok());
            let is_not_ceph = facts.get("isNotCeph") == Some(&Value::Bool(true));
            let ceph_pool_name = facts
                .get("cephPoolName")
                .or_else(|| facts.get("poolName"))
                .and_then(Value::as_str);

            let linked_row = linked_cluster_id
                .and_then(|lid| ceph_clusters.iter().find(|(id, _, _, _)| *id == lid));
            let state_str = if is_not_ceph {
                "not-ceph"
            } else if linked_row.is_some() {
                "linked"
            } else {
                "unlinked"
            };
            Ok(Json(json!({
                "link": {
                    "state": state_str,
                    "clusterId": linked_row.map(|(id, _, _, _)| id.to_string()),
                    "clusterName": linked_row.map(|(_, n, _, _)| n.clone()),
                    "cephPoolName": ceph_pool_name,
                },
                "clusters": ceph_clusters.iter().map(|(id, n, _, _)| json!({ "id": id.to_string(), "name": n })).collect::<Vec<_>>(),
                "health": linked_row.and_then(|(_, _, h, _)| *h),
                "capacityUsedPercent": linked_row.and_then(|(_, _, _, c)| *c),
            })))
        }
        "storage-pool-ceph-confirm" => {
            let ext_id = body_opt_str(&payload, "externalId")
                .ok_or_else(|| DomainError::BadData("externalId is required.".to_string()))?;
            let existing = sqlx::query(
                r#"SELECT "_id", "facts" FROM "OpenStackResource"
                   WHERE "openStackCloudId" = $1 AND "kind" = 'StoragePool'
                     AND "externalId" = $2 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(cid)
            .bind(ext_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| {
                DomainError::ServiceUnavailable(format!("Could not read storage pool: {e}"))
            })?
            .ok_or_else(|| {
                DomainError::NotFound("OpenStack storage pool not found.".to_string())
            })?;

            let row_id: Uuid = existing.try_get("_id").map_err(|_| {
                DomainError::ServiceUnavailable("Storage pool missing _id.".to_string())
            })?;
            let mut facts: Map<String, Value> = existing
                .try_get::<Option<Value>, _>("facts")
                .unwrap_or(None)
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();

            if payload.get("forget") == Some(&Value::Bool(true)) {
                facts.remove("cephClusterId");
                facts.remove("isNotCeph");
            } else if payload.get("isNotCeph") == Some(&Value::Bool(true)) {
                facts.remove("cephClusterId");
                facts.insert("isNotCeph".to_string(), json!(true));
            } else if let Some(ceph_raw) = body_opt_str(&payload, "cephClusterId") {
                let ceph_id = Uuid::parse_str(ceph_raw)
                    .map_err(|_| DomainError::BadData("Invalid cephClusterId.".to_string()))?;
                let exists: Option<Uuid> = sqlx::query_scalar(
                    r#"SELECT "_id" FROM "CephCluster"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(ceph_id)
                .bind(pid)
                .fetch_optional(pool)
                .await
                .unwrap_or(None);
                if exists.is_none() {
                    return Err(DomainError::NotFound("Ceph cluster not found.".to_string()));
                }
                facts.remove("isNotCeph");
                facts.insert("cephClusterId".to_string(), json!(ceph_id.to_string()));
            } else {
                return Err(DomainError::BadData(
                    "Specify cephClusterId, isNotCeph, or forget.".to_string(),
                ));
            }

            sqlx::query(
                r#"UPDATE "OpenStackResource"
                   SET "facts" = $2, "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(row_id)
            .bind(Value::Object(facts))
            .execute(pool)
            .await
            .map_err(|e| {
                DomainError::ServiceUnavailable(format!("Could not update storage pool: {e}"))
            })?;

            Ok(Json(json!({})))
        }
        other => Err(DomainError::BadData(format!(
            "Unsupported OpenStack cloud action \"{other}\"."
        ))),
    }
}

async fn handle_openstack_resource_action(
    state: Arc<CoreDomainState>,
    action: &'static str,
    resource_id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let rid_str = parse_uuid(&resource_id, "Invalid resourceId.")?;
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;

    let Some(pool) = state.store.pg_pool() else {
        let model = match action {
            "placement-of-host" => "Host",
            "placement-of-kubernetes-cluster" => "KubernetesCluster",
            "placement-of-docker-host" => "DockerHost",
            "placement-of-database-server" => "DatabaseServer",
            _ => "OpenStackCloud",
        };
        check_dynamic_model_permission(model, &props, DatabaseRequestType::Read)?;
        return Ok(Json(json!({ "placement": null, "placements": [] })));
    };
    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let rid = Uuid::parse_str(&rid_str)
        .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;

    match action {
        "placement-of-host" => {
            check_dynamic_model_permission("Host", &props, DatabaseRequestType::Read)?;
            let host: Option<(String, String)> = sqlx::query_as(
                r#"SELECT "name", "hostIdentifier" FROM "Host"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(rid)
            .bind(pid)
            .fetch_optional(pool)
            .await
            .unwrap_or(None);
            let placement = if let Some((hname, hident)) = host {
                sqlx::query(
                    r#"SELECT r."openStackCloudId", c."name" AS "cloudName", r."kind",
                              r."externalId", r."name", r."regionName", r."availabilityZone",
                              r."hypervisorName", r."openStackProjectId"
                       FROM "OpenStackResource" r
                       INNER JOIN "OpenStackCloud" c ON c."_id" = r."openStackCloudId"
                       WHERE r."projectId" = $1 AND r."deletedAt" IS NULL AND c."deletedAt" IS NULL
                         AND r."kind" IN ('Instance', 'Hypervisor')
                         AND (LOWER(COALESCE(r."name", '')) IN (LOWER($2), LOWER($3))
                              OR LOWER(r."externalId") = LOWER($3))
                       LIMIT 1"#,
                )
                .bind(pid)
                .bind(&hname)
                .bind(&hident)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
                .map(|r| {
                    json!({
                        "cloudId": r.try_get::<Uuid, _>("openStackCloudId").map(|u| u.to_string()).unwrap_or_default(),
                        "cloudName": r.try_get::<String, _>("cloudName").unwrap_or_default(),
                        "kind": r.try_get::<String, _>("kind").unwrap_or_default(),
                        "externalId": r.try_get::<String, _>("externalId").unwrap_or_default(),
                        "name": r.try_get::<Option<String>, _>("name").unwrap_or(None),
                        "regionName": r.try_get::<Option<String>, _>("regionName").unwrap_or(None),
                        "availabilityZone": r.try_get::<Option<String>, _>("availabilityZone").unwrap_or(None),
                        "hypervisorName": r.try_get::<Option<String>, _>("hypervisorName").unwrap_or(None),
                        "openStackProjectId": r.try_get::<Option<String>, _>("openStackProjectId").unwrap_or(None),
                    })
                })
            } else {
                None
            };
            Ok(Json(json!({ "placement": placement })))
        }
        "placement-of-service" => {
            check_dynamic_model_permission("Service", &props, DatabaseRequestType::Read)?;
            let svc_exists: Option<String> = sqlx::query_scalar(
                r#"SELECT "name" FROM "Service"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(rid)
            .bind(pid)
            .fetch_optional(pool)
            .await
            .unwrap_or(None);
            let placements: Vec<Value> = if let Some(sname) = svc_exists {
                sqlx::query(
                    r#"SELECT r."openStackCloudId", c."name" AS "cloudName", r."externalId",
                              r."name", r."regionName", r."availabilityZone", r."hypervisorName"
                       FROM "OpenStackResource" r
                       INNER JOIN "OpenStackCloud" c ON c."_id" = r."openStackCloudId"
                       WHERE r."projectId" = $1 AND r."deletedAt" IS NULL AND c."deletedAt" IS NULL
                         AND r."kind" = 'Instance'
                         AND LOWER(COALESCE(r."name", '')) LIKE LOWER($2)
                       LIMIT 50"#,
                )
                .bind(pid)
                .bind(format!("%{sname}%"))
                .fetch_all(pool)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|r| {
                    json!({
                        "cloudId": r.try_get::<Uuid, _>("openStackCloudId").map(|u| u.to_string()).unwrap_or_default(),
                        "cloudName": r.try_get::<String, _>("cloudName").unwrap_or_default(),
                        "externalId": r.try_get::<String, _>("externalId").unwrap_or_default(),
                        "name": r.try_get::<Option<String>, _>("name").unwrap_or(None),
                        "regionName": r.try_get::<Option<String>, _>("regionName").unwrap_or(None),
                        "availabilityZone": r.try_get::<Option<String>, _>("availabilityZone").unwrap_or(None),
                        "hypervisorName": r.try_get::<Option<String>, _>("hypervisorName").unwrap_or(None),
                    })
                })
                .collect()
            } else {
                Vec::new()
            };
            Ok(Json(json!({ "placements": placements })))
        }
        "placement-of-kubernetes-node" => {
            check_dynamic_model_permission("KubernetesCluster", &props, DatabaseRequestType::Read)?;
            let node_name = body_opt_str(&payload, "nodeName")
                .ok_or_else(|| DomainError::BadData("nodeName is required.".to_string()))?;
            let placement = sqlx::query(
                r#"SELECT r."openStackCloudId", c."name" AS "cloudName", r."externalId",
                          r."name", r."regionName", r."availabilityZone", r."hypervisorName",
                          r."openStackProjectId"
                   FROM "OpenStackResource" r
                   INNER JOIN "OpenStackCloud" c ON c."_id" = r."openStackCloudId"
                   WHERE r."projectId" = $1 AND r."deletedAt" IS NULL AND c."deletedAt" IS NULL
                     AND r."kind" = 'Instance'
                     AND (LOWER(COALESCE(r."name", '')) = LOWER($2) OR LOWER(r."externalId") = LOWER($2))
                   LIMIT 1"#,
            )
            .bind(pid)
            .bind(node_name)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()
            .map(|r| {
                json!({
                    "cloudId": r.try_get::<Uuid, _>("openStackCloudId").map(|u| u.to_string()).unwrap_or_default(),
                    "cloudName": r.try_get::<String, _>("cloudName").unwrap_or_default(),
                    "externalId": r.try_get::<String, _>("externalId").unwrap_or_default(),
                    "name": r.try_get::<Option<String>, _>("name").unwrap_or(None),
                    "regionName": r.try_get::<Option<String>, _>("regionName").unwrap_or(None),
                    "availabilityZone": r.try_get::<Option<String>, _>("availabilityZone").unwrap_or(None),
                    "hypervisorName": r.try_get::<Option<String>, _>("hypervisorName").unwrap_or(None),
                    "openStackProjectId": r.try_get::<Option<String>, _>("openStackProjectId").unwrap_or(None),
                })
            });
            Ok(Json(json!({ "placement": placement })))
        }
        "magnum-cluster-of-kubernetes-cluster" => {
            check_dynamic_model_permission("KubernetesCluster", &props, DatabaseRequestType::Read)?;
            let k8s: Option<(String, String)> = sqlx::query_as(
                r#"SELECT "name", "clusterIdentifier" FROM "KubernetesCluster"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(rid)
            .bind(pid)
            .fetch_optional(pool)
            .await
            .unwrap_or(None);
            let link = if let Some((kname, kident)) = k8s {
                sqlx::query(
                    r#"SELECT r."openStackCloudId", c."name" AS "cloudName", r."externalId", r."name"
                       FROM "OpenStackResource" r
                       INNER JOIN "OpenStackCloud" c ON c."_id" = r."openStackCloudId"
                       WHERE r."projectId" = $1 AND r."deletedAt" IS NULL AND c."deletedAt" IS NULL
                         AND r."kind" = 'ContainerCluster'
                         AND LOWER(COALESCE(r."name", '')) IN (LOWER($2), LOWER($3))
                       LIMIT 1"#,
                )
                .bind(pid)
                .bind(&kname)
                .bind(&kident)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
                .map(|r| {
                    json!({
                        "cloudId": r.try_get::<Uuid, _>("openStackCloudId").map(|u| u.to_string()).unwrap_or_default(),
                        "cloudName": r.try_get::<String, _>("cloudName").unwrap_or_default(),
                        "externalId": r.try_get::<String, _>("externalId").unwrap_or_default(),
                        "name": r.try_get::<Option<String>, _>("name").unwrap_or(None),
                    })
                })
            } else {
                None
            };
            Ok(Json(json!({ "link": link })))
        }
        other => Err(DomainError::BadData(format!(
            "Unsupported OpenStack resource action \"{other}\"."
        ))),
    }
}

async fn openstack_notice_preview(
    State(state): State<Arc<CoreDomainState>>,
    Path(notice_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let nid = parse_uuid(&notice_id, "Invalid noticeId.")?;
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    check_dynamic_model_permission("OpenStackProjectNotice", &props, DatabaseRequestType::Read)?;

    if let (Some(pool), Ok(pid), Ok(notice_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(&nid),
    ) {
        let row = sqlx::query(
            r#"SELECT "_id", "openStackCloudId", "openStackProjectId", "email", "webhookUrl",
                      "statusPageId", "isEnabled"
               FROM "OpenStackProjectNotice"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(notice_uuid)
        .bind(pid)
        .fetch_optional(pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not read project notice: {e}"))
        })?
        .ok_or_else(|| DomainError::NotFound("OpenStack project notice not found.".to_string()))?;

        let cloud_id: Uuid = row.try_get("openStackCloudId").map_err(|_| {
            DomainError::ServiceUnavailable("Notice missing openStackCloudId.".to_string())
        })?;
        let os_proj: String = row.try_get("openStackProjectId").unwrap_or_default();
        let email: Option<String> = row.try_get("email").unwrap_or(None);
        let webhook_url: Option<String> = row.try_get("webhookUrl").unwrap_or(None);
        let status_page_id: Option<Uuid> = row.try_get("statusPageId").unwrap_or(None);

        let (channel, address) =
            if let Some(e) = email.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                (Some("email"), e.to_string())
            } else if let Some(w) = webhook_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                (Some("webhook"), w.to_string())
            } else if let Some(sp) = status_page_id {
                (Some("statusPage"), sp.to_string())
            } else {
                (None, String::new())
            };

        let preview_token = Uuid::new_v4().to_string();
        sqlx::query(
            r#"UPDATE "OpenStackProjectNotice"
               SET "previewToken" = $2, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(notice_uuid)
        .bind(&preview_token)
        .execute(pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not save preview token: {e}"))
        })?;

        let proj_name_opt: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "name" FROM "OpenStackResource"
               WHERE "openStackCloudId" = $1 AND "kind" = 'Project'
                 AND "externalId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(cloud_id)
        .bind(&os_proj)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        let is_project_in_cloud = proj_name_opt.is_some();
        let project_name = proj_name_opt
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| os_proj.clone());

        let instance_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "OpenStackResource"
               WHERE "openStackCloudId" = $1 AND "kind" = 'Instance'
                 AND "openStackProjectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(cloud_id)
        .bind(&os_proj)
        .fetch_one(pool)
        .await
        .unwrap_or(0);

        let subject = format!("OpenStack incident affecting {project_name}");
        let markdown = format!(
            "A fault in your OpenStack cloud affects **{project_name}** ({instance_count} instance(s)). You will receive another notice when service is restored."
        );

        return Ok(Json(json!({
            "previewToken": preview_token,
            "channel": channel,
            "address": address,
            "projectId": os_proj,
            "projectName": project_name,
            "isProjectInCloud": is_project_in_cloud,
            "instanceCount": instance_count,
            "example": {
                "subject": subject,
                "markdown": markdown,
            },
        })));
    }

    // In-memory store path (unit tests without PostgreSQL)
    let notice = state
        .store
        .get_openstack_notice(&project_id, &nid)
        .await?
        .ok_or_else(|| DomainError::NotFound("OpenStack project notice not found.".to_string()))?;
    let preview_token = Uuid::new_v4().to_string();
    if let Some(ref cache) = state.cache {
        let _ = cache
            .set(
                &format!("openstack-notice-preview:{project_id}:{nid}"),
                preview_token.clone(),
                std::time::Duration::from_secs(900),
            )
            .await;
    }
    Ok(Json(json!({
        "previewToken": preview_token,
        "channel": "email",
        "address": "",
        "projectId": notice.id,
        "projectName": notice.title,
        "isProjectInCloud": true,
        "instanceCount": 0,
        "example": {
            "subject": format!("OpenStack notice: {}", notice.title),
            "markdown": format!("Preview notice for **{}**.", notice.title),
        },
    })))
}

async fn openstack_notice_turn_on(
    State(state): State<Arc<CoreDomainState>>,
    Path(notice_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let nid = parse_uuid(&notice_id, "Invalid noticeId.")?;
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    check_dynamic_model_permission(
        "OpenStackProjectNotice",
        &props,
        DatabaseRequestType::Update,
    )?;

    let incoming_token = body_opt_str(&payload, "previewToken").ok_or_else(|| {
        DomainError::BadData(OPENSTACK_NOTICE_PREVIEW_REQUIRED_MESSAGE.to_string())
    })?;

    if let (Some(pool), Ok(pid), Ok(notice_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(&nid),
    ) {
        let row = sqlx::query(
            r#"SELECT "_id", "openStackCloudId", "openStackProjectId", "email", "webhookUrl",
                      "statusPageId", "previewToken"
               FROM "OpenStackProjectNotice"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(notice_uuid)
        .bind(pid)
        .fetch_optional(pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not read project notice: {e}"))
        })?
        .ok_or_else(|| DomainError::NotFound("OpenStack project notice not found.".to_string()))?;

        let stored_token: Option<String> = row.try_get("previewToken").unwrap_or(None);
        if stored_token.as_deref() != Some(incoming_token) {
            return Err(DomainError::BadData(
                OPENSTACK_NOTICE_PREVIEW_REQUIRED_MESSAGE.to_string(),
            ));
        }

        let cloud_id: Uuid = row.try_get("openStackCloudId").map_err(|_| {
            DomainError::ServiceUnavailable("Notice missing openStackCloudId.".to_string())
        })?;
        let os_proj: String = row.try_get("openStackProjectId").unwrap_or_default();
        let email: Option<String> = row.try_get("email").unwrap_or(None);
        let webhook_url: Option<String> = row.try_get("webhookUrl").unwrap_or(None);
        let status_page_id: Option<Uuid> = row.try_get("statusPageId").unwrap_or(None);

        let recipient = if let Some(e) = email.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            e.to_string()
        } else if let Some(w) = webhook_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            validate_outbound_http_url(w, "webhookUrl", true)
                .map_err(|e| DomainError::BadData(e.to_string()))?;
            w.to_string()
        } else if let Some(sp) = status_page_id {
            sp.to_string()
        } else {
            return Err(DomainError::BadData(
                "Add an email address, webhook URL, or status page before turning this notice on."
                    .to_string(),
            ));
        };

        let proj_exists: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "OpenStackResource"
               WHERE "openStackCloudId" = $1 AND "kind" = 'Project'
                 AND "externalId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(cloud_id)
        .bind(&os_proj)
        .fetch_one(pool)
        .await
        .unwrap_or(0);
        if proj_exists == 0 {
            return Err(DomainError::BadData(
                "The OpenStack project for this notice was not found in this cloud.".to_string(),
            ));
        }

        let caller_user_id = props
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        sqlx::query(
            r#"UPDATE "OpenStackProjectNotice"
               SET "isEnabled" = TRUE,
                   "previewSeenAt" = NOW(),
                   "previewSeenByUserId" = $2,
                   "previewedRecipient" = $3,
                   "previewToken" = NULL,
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(notice_uuid)
        .bind(caller_user_id)
        .bind(&recipient)
        .execute(pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not enable project notice: {e}"))
        })?;

        return Ok(Json(json!({})));
    }

    // In-memory store path
    let mut notice = state
        .store
        .get_openstack_notice(&project_id, &nid)
        .await?
        .ok_or_else(|| DomainError::NotFound("OpenStack project notice not found.".to_string()))?;
    let expected = if let Some(ref cache) = state.cache {
        cache
            .get(&format!("openstack-notice-preview:{project_id}:{nid}"))
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    if expected.as_deref() != Some(incoming_token) {
        return Err(DomainError::BadData(
            OPENSTACK_NOTICE_PREVIEW_REQUIRED_MESSAGE.to_string(),
        ));
    }
    if let Some(ref cache) = state.cache {
        let _ = cache
            .delete(&format!("openstack-notice-preview:{project_id}:{nid}"))
            .await;
    }
    notice.enabled = true;
    state.store.upsert_openstack_notice(notice).await?;
    Ok(Json(json!({})))
}

async fn openstack_notice_turn_off(
    State(state): State<Arc<CoreDomainState>>,
    Path(notice_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let nid = parse_uuid(&notice_id, "Invalid noticeId.")?;
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, true).await?;
    check_dynamic_model_permission(
        "OpenStackProjectNotice",
        &props,
        DatabaseRequestType::Update,
    )?;

    if let (Some(pool), Ok(pid), Ok(notice_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(&nid),
    ) {
        let res = sqlx::query(
            r#"UPDATE "OpenStackProjectNotice"
               SET "isEnabled" = FALSE,
                   "previewedRecipient" = NULL,
                   "previewToken" = NULL,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(notice_uuid)
        .bind(pid)
        .execute(pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not disable project notice: {e}"))
        })?;
        if res.rows_affected() == 0 {
            return Err(DomainError::NotFound(
                "OpenStack project notice not found.".to_string(),
            ));
        }
        return Ok(Json(json!({})));
    }

    let mut notice = state
        .store
        .get_openstack_notice(&project_id, &nid)
        .await?
        .ok_or_else(|| DomainError::NotFound("OpenStack project notice not found.".to_string()))?;
    notice.enabled = false;
    state.store.upsert_openstack_notice(notice).await?;
    Ok(Json(json!({})))
}

async fn build_openstack_status_page_plan(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    cloud_name: &str,
) -> Result<(Value, String), DomainError> {
    let api_rows: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT COALESCE(NULLIF(TRIM("regionName"), ''), 'default') AS "reg",
                  COALESCE(NULLIF(TRIM("name"), ''), "externalId") AS "svc"
           FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1
             AND "kind" IN ('Api', 'Service')
             AND "deletedAt" IS NULL
           ORDER BY "reg" ASC, "svc" ASC"#,
    )
    .bind(cloud_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let existing_monitors: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "_id", "name" FROM "Monitor"
           WHERE "projectId" = $1
             AND "monitorType" = 'OpenStack'
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut by_region: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (reg, svc) in api_rows {
        by_region.entry(reg).or_default().insert(svc);
    }

    let mut groups: Vec<Value> = Vec::new();
    let mut monitors_to_make = 0usize;
    let mut monitors_reused = 0usize;

    for (reg, services) in by_region {
        let mut rows: Vec<Value> = Vec::new();
        for svc in services {
            let expected_name = format!("{cloud_name} - {reg} - {svc}");
            let matched: Vec<Value> = existing_monitors
                .iter()
                .filter(|(_, mname)| {
                    mname.eq_ignore_ascii_case(&expected_name)
                        || (mname
                            .to_ascii_lowercase()
                            .contains(&cloud_name.to_ascii_lowercase())
                            && mname
                                .to_ascii_lowercase()
                                .contains(&svc.to_ascii_lowercase()))
                })
                .map(|(id, n)| json!({ "id": id.to_string(), "name": n }))
                .collect();
            if matched.is_empty() {
                monitors_to_make += 1;
            } else {
                monitors_reused += matched.len();
            }
            rows.push(json!({
                "service": svc,
                "monitors": matched,
                "checkMonitors": [],
            }));
        }
        groups.push(json!({
            "regionName": reg,
            "name": reg,
            "rows": rows,
        }));
    }

    let plan = json!({
        "name": format!("{cloud_name} Status"),
        "groups": groups,
        "monitorsToMake": monitors_to_make,
        "monitorsReused": monitors_reused,
    });
    let mut hasher = Sha256::new();
    hasher.update(cloud_id.as_bytes());
    hasher.update(plan.to_string().as_bytes());
    let plan_key = hex::encode(hasher.finalize());
    Ok((plan, plan_key))
}

async fn handle_openstack_notice_cloud_action(
    state: Arc<CoreDomainState>,
    action: &'static str,
    cloud_id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let cid_str = parse_uuid(&cloud_id, "Invalid cloudId.")?;
    let is_write = action.starts_with("make-");
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, is_write).await?;
    check_dynamic_model_permission("OpenStackCloud", &props, DatabaseRequestType::Read)?;

    let Some(pool) = state.store.pg_pool() else {
        if is_write {
            return Err(DomainError::BadData(
                "OpenStack notice writes require PostgreSQL storage.".to_string(),
            ));
        }
        return Ok(Json(json!({
            "plan": { "cloudId": cid_str, "groups": [], "resources": [] },
            "planKey": "",
        })));
    };
    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let cid = Uuid::parse_str(&cid_str)
        .map_err(|_| DomainError::BadData("Invalid cloudId.".to_string()))?;
    let cloud_name = verify_openstack_cloud_in_project(pool, pid, cid).await?;

    match action {
        "status-page-plan" => {
            let (plan, plan_key) =
                build_openstack_status_page_plan(pool, pid, cid, &cloud_name).await?;
            Ok(Json(json!({ "plan": plan, "planKey": plan_key })))
        }
        "make-status-page" => {
            check_dynamic_model_permission("StatusPage", &props, DatabaseRequestType::Create)?;
            check_dynamic_model_permission("StatusPageGroup", &props, DatabaseRequestType::Create)?;
            check_dynamic_model_permission(
                "StatusPageResource",
                &props,
                DatabaseRequestType::Create,
            )?;
            let req_plan_key = body_opt_str(&payload, "planKey")
                .ok_or_else(|| DomainError::BadData("planKey is required.".to_string()))?;
            let (plan, current_plan_key) =
                build_openstack_status_page_plan(pool, pid, cid, &cloud_name).await?;
            if req_plan_key != current_plan_key {
                return Err(DomainError::BadData(
                    "The status page plan is out of date. Refresh the plan and try again."
                        .to_string(),
                ));
            }
            let sp_name = body_opt_str(&payload, "name")
                .unwrap_or_else(|| {
                    plan.get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(&cloud_name)
                })
                .to_string();
            let is_public = payload
                .get("isPublic")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let sp_id = Uuid::new_v4();
            let slug = format!(
                "{}-{}",
                sp_name
                    .to_ascii_lowercase()
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                    .collect::<String>()
                    .trim_matches('-'),
                &sp_id.to_string()[..8]
            );
            sqlx::query(
                r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "isPublicStatusPage", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, $5, NOW(), NOW())"#,
            )
            .bind(sp_id)
            .bind(pid)
            .bind(&sp_name)
            .bind(&slug)
            .bind(is_public)
            .execute(pool)
            .await
            .map_err(|e| DomainError::ServiceUnavailable(format!("Could not create status page: {e}")))?;

            for (order, grp) in (1i32..).zip(
                plan.get("groups")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten(),
            ) {
                let gname = grp
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("Services");
                let gid = Uuid::new_v4();
                let gslug = format!("group-{}", &gid.to_string()[..8]);
                let _ = sqlx::query(
                    r#"INSERT INTO "StatusPageGroup" ("_id", "version", "projectId", "statusPageId", "name", "slug", "order", "createdAt", "updatedAt")
                       VALUES ($1, 1, $2, $3, $4, $5, $6, NOW(), NOW())"#,
                )
                .bind(gid)
                .bind(pid)
                .bind(sp_id)
                .bind(gname)
                .bind(&gslug)
                .bind(order)
                .execute(pool)
                .await;
            }
            Ok(Json(json!({
                "statusPageId": sp_id.to_string(),
                "monitorsMade": 0,
            })))
        }
        "make-objectives" => {
            check_dynamic_model_permission(
                "ServiceLevelObjective",
                &props,
                DatabaseRequestType::Create,
            )?;
            let req_plan_key = body_opt_str(&payload, "planKey")
                .ok_or_else(|| DomainError::BadData("planKey is required.".to_string()))?;
            let (plan, current_plan_key) =
                build_openstack_status_page_plan(pool, pid, cid, &cloud_name).await?;
            if req_plan_key != current_plan_key {
                return Err(DomainError::BadData(
                    "The objectives plan is out of date. Refresh the plan and try again."
                        .to_string(),
                ));
            }
            let row_count: usize = plan
                .get("groups")
                .and_then(Value::as_array)
                .map(|gs| {
                    gs.iter()
                        .filter_map(|g| g.get("rows").and_then(Value::as_array))
                        .map(Vec::len)
                        .sum()
                })
                .unwrap_or(0);
            Ok(Json(json!({
                "objectivesMade": 0,
                "objectivesLeft": row_count,
                "monitorsMade": 0,
            })))
        }
        "project-page-plan" => {
            let os_proj = body_opt_str(&payload, "openStackProjectId").ok_or_else(|| {
                DomainError::BadData("openStackProjectId is required.".to_string())
            })?;
            let proj_name_opt: Option<Option<String>> = sqlx::query_scalar(
                r#"SELECT "name" FROM "OpenStackResource"
                   WHERE "openStackCloudId" = $1 AND "kind" = 'Project'
                     AND "externalId" = $2 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(cid)
            .bind(os_proj)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            let is_in_cloud = proj_name_opt.is_some();
            let pname = proj_name_opt
                .flatten()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| os_proj.to_string());
            Ok(Json(json!({
                "name": format!("{pname} Status"),
                "projectId": os_proj,
                "projectName": pname,
                "isProjectInCloud": is_in_cloud,
                "rows": [],
            })))
        }
        "make-project-page" => {
            check_dynamic_model_permission("StatusPage", &props, DatabaseRequestType::Create)?;
            check_dynamic_model_permission(
                "OpenStackProjectNotice",
                &props,
                DatabaseRequestType::Create,
            )?;
            let os_proj = body_opt_str(&payload, "openStackProjectId").ok_or_else(|| {
                DomainError::BadData("openStackProjectId is required.".to_string())
            })?;
            let sp_id = Uuid::new_v4();
            let sp_name = format!("{cloud_name} - {os_proj}");
            let slug = format!("os-proj-{}", &sp_id.to_string()[..8]);
            sqlx::query(
                r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "isPublicStatusPage", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, FALSE, NOW(), NOW())"#,
            )
            .bind(sp_id)
            .bind(pid)
            .bind(&sp_name)
            .bind(&slug)
            .execute(pool)
            .await
            .map_err(|e| DomainError::ServiceUnavailable(format!("Could not create project status page: {e}")))?;

            let _ = sqlx::query(
                r#"INSERT INTO "OpenStackProjectNotice"
                   ("_id", "version", "projectId", "openStackCloudId", "openStackProjectId",
                    "statusPageId", "isEnabled", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, $5, FALSE, NOW(), NOW())"#,
            )
            .bind(Uuid::new_v4())
            .bind(pid)
            .bind(cid)
            .bind(os_proj)
            .bind(sp_id)
            .execute(pool)
            .await;

            Ok(Json(json!({
                "statusPageId": sp_id.to_string(),
                "monitorsMade": 0,
            })))
        }
        "who-would-be-told" => {
            let kind = body_opt_str(&payload, "kind")
                .ok_or_else(|| DomainError::BadData("kind is required.".to_string()))?;
            let ext_id = body_opt_str(&payload, "externalId")
                .ok_or_else(|| DomainError::BadData("externalId is required.".to_string()))?;
            let blast = compute_openstack_blast_radius(pool, cid, kind, ext_id).await?;
            let affected_projects: Vec<String> = blast
                .get("projects")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|p| {
                            p.get("projectId")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                        })
                        .collect()
                })
                .unwrap_or_default();

            let notices = if affected_projects.is_empty() {
                Vec::new()
            } else {
                sqlx::query(
                    r#"SELECT "_id", "openStackProjectId", "email", "webhookUrl", "statusPageId",
                              "isEnabled", "previewedRecipient"
                       FROM "OpenStackProjectNotice"
                       WHERE "openStackCloudId" = $1
                         AND "projectId" = $2
                         AND "openStackProjectId" = ANY($3)
                         AND "deletedAt" IS NULL"#,
                )
                .bind(cid)
                .bind(pid)
                .bind(&affected_projects)
                .fetch_all(pool)
                .await
                .unwrap_or_default()
            };

            let mut told: Vec<Value> = Vec::new();
            let mut told_projects: HashSet<String> = HashSet::new();
            for n in notices {
                let is_en: bool = n.try_get("isEnabled").unwrap_or(false);
                let os_p: String = n.try_get("openStackProjectId").unwrap_or_default();
                let email: Option<String> = n.try_get("email").unwrap_or(None);
                let webhook: Option<String> = n.try_get("webhookUrl").unwrap_or(None);
                let sp: Option<Uuid> = n.try_get("statusPageId").unwrap_or(None);
                let previewed: Option<String> = n.try_get("previewedRecipient").unwrap_or(None);
                let recipient = email
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| webhook.filter(|s| !s.trim().is_empty()))
                    .or_else(|| sp.map(|u| u.to_string()));
                if is_en && recipient.is_some() && previewed == recipient {
                    told_projects.insert(os_p.clone());
                    told.push(json!({
                        "noticeId": n.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                        "projectId": os_p,
                        "recipient": recipient,
                    }));
                }
            }
            let not_told: Vec<Value> = affected_projects
                .iter()
                .filter(|p| !told_projects.contains(*p))
                .map(|p| json!({ "projectId": p }))
                .collect();

            Ok(Json(json!({
                "summary": format!("{} notice(s) would be sent across {} affected project(s).", told.len(), affected_projects.len()),
                "isReachKnown": true,
                "ofNoProject": affected_projects.is_empty(),
                "told": told,
                "notTold": not_told,
            })))
        }
        "maintenance-covering" => {
            let host_name = body_opt_str(&payload, "hostName")
                .ok_or_else(|| DomainError::BadData("hostName is required.".to_string()))?;
            let rows: Vec<(Uuid, String)> = sqlx::query_as(
                r#"SELECT "_id", "title"
                   FROM "ScheduledMaintenance"
                   WHERE "projectId" = $1
                     AND "deletedAt" IS NULL
                     AND ("title" ILIKE $2 OR COALESCE("description", '') ILIKE $2)
                   ORDER BY "startsAt" DESC
                   LIMIT 20"#,
            )
            .bind(pid)
            .bind(format!("%{host_name}%"))
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            Ok(Json(json!({
                "events": rows.into_iter().map(|(id, title)| json!({ "id": id.to_string(), "title": title })).collect::<Vec<_>>()
            })))
        }
        other => Err(DomainError::BadData(format!(
            "Unsupported OpenStack notice action \"{other}\"."
        ))),
    }
}

// ============================================================================
// Other Hypervisors, Storage & IoT Summaries
// ============================================================================

async fn infra_inventory_summary(
    state: Arc<CoreDomainState>,
    platform: InventoryPlatform,
    scope_id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    Ok(Json(
        infra_inventory::inventory_summary(&state, platform, &scope_id, &headers, qp, &body)
            .await?,
    ))
}

async fn docker_swarm_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    infra_inventory_summary(st, InventoryPlatform::DockerSwarm, id, headers, qp, body).await
}

async fn proxmox_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    infra_inventory_summary(st, InventoryPlatform::Proxmox, id, headers, qp, body).await
}

async fn proxmox_remove_node(
    State(state): State<Arc<CoreDomainState>>,
    Path(cluster_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    Ok(Json(
        infra_inventory::remove_proxmox_node(&state, &cluster_id, &headers, qp, &body).await?,
    ))
}

async fn vmware_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    infra_inventory_summary(st, InventoryPlatform::VMware, id, headers, qp, body).await
}

async fn ceph_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    infra_inventory_summary(st, InventoryPlatform::Ceph, id, headers, qp, body).await
}

async fn storage_array_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let sid = parse_uuid(&id, "Invalid resource scope ID.")?;
    let (project_id, props, _) = auth_project_request(&st, &headers, qp, &body, false).await?;
    assert_can_see(
        &st,
        "StorageArray",
        &sid,
        &project_id,
        &props,
        "Storage Array not found",
    )
    .await?;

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
    infra_inventory_summary(st, InventoryPlatform::XcpNg, id, headers, qp, body).await
}

async fn iot_device_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    infra_inventory_summary(st, InventoryPlatform::IoT, id, headers, qp, body).await
}

// ============================================================================
// CloudResourceAPI, CloudConnectionAPI & ResourceAiAccessAPI
// ============================================================================

/// `POST /cloud-resource/app-platforms-summary` (Node's `CloudResourceAPI`): App Platforms at
/// a glance, each table counted as the caller may read it (`app_platforms::summary`). The
/// windows are read first - a request that names one wrongly is refused before anything is -
/// then the caller, who reads a project's records: any principal of the project, a master
/// admin among them, as Node's `assertTenantScoped` and the ORM let them.
async fn cloud_app_platforms_summary(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let windows = read_app_platforms_summary_windows(&payload)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload)).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_reads_project_records(&props, &project_id)?;
    Ok(Json(
        app_platforms_summary(&state, &project_id, &props, windows).await?,
    ))
}

async fn cloud_connection_test(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, mut payload) =
        auth_person_request(&state, &headers, qp, &body, false).await?;
    assert_can_operate_cloud(&props, &project_id)?;
    payload.insert("_projectId".to_string(), json!(project_id));
    payload.insert(
        "_encryptionSecret".to_string(),
        json!(state.config.encryption_secret),
    );
    if let Some(ref prev) = state.config.previous_encryption_secret {
        payload.insert("_previousEncryptionSecret".to_string(), json!(prev));
    }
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

/// What the form needs to show the IAM role command for a project
/// (`AwsServerIdentity.getRoleSetup`): the project's external id, and - when this OneUptime
/// has an AWS identity of its own that AWS takes - the principal the role must trust. An
/// installation with none connects AWS with an access key.
async fn cloud_aws_role_setup(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) =
        auth_person_request(&state, &headers, qp, &Bytes::new(), false).await?;
    assert_can_operate_cloud(&props, &project_id)?;
    let external_id = crate::cloud_savings::aws::external_id_for_project(&project_id);
    let identity = match &state.clouds {
        Some(clouds) => clouds.aws_server_identity().await,
        None => None,
    };
    Ok(Json(match identity {
        Some(identity) => json!({
            "isAvailable": true,
            "trustedPrincipalArn": identity.trusted_principal_arn(),
            "externalId": external_id,
        }),
        None => json!({ "isAvailable": false, "externalId": external_id }),
    }))
}

/// `GET /cloud-connection/app-service-site/:cloudResourceId/activity` (Node's
/// `CloudConnectionAPI`): an Azure App Service app's instances, deployments and image, asked
/// of Azure now through the site's connection, for a person of the project who may read the
/// site (`app_platforms::app_service_activity`).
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
    Ok(Json(
        read_app_service_site_activity(&state, &project_id, &rid, &props).await?,
    ))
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
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let (rtype, rid) = extract_resource_ai_target(&payload)?;
    assert_can_reach_resource(
        &state,
        &rtype,
        &rid,
        &project_id,
        &props,
        DatabaseRequestType::Read,
    )
    .await?;
    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let resource_uuid = Uuid::parse_str(&rid)
            .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;
        let normalized_type = rtype.replace(['-', '_'], "");
        let alive_cutoff = Utc::now() - chrono::Duration::minutes(AI_AGENT_ONLINE_WINDOW_MINUTES);
        let row = sqlx::query(
            r#"SELECT "_id", "agentVersion", "connectionStatus", "lastAliveAt",
                      "lastRegisteredAt", "lastRefusedRegistrationAt",
                      "lastRefusedRegistrationReason", "posture"
               FROM "ResourceAiAgent"
               WHERE "projectId" = $1
                 AND "resourceId" = $2
                 AND ($3 = '' OR LOWER(REPLACE(REPLACE("resourceType", '-', ''), '_', '')) = $3)
                 AND "deletedAt" IS NULL
               ORDER BY "lastAliveAt" DESC NULLS LAST, "updatedAt" DESC
               LIMIT 1"#,
        )
        .bind(pid)
        .bind(resource_uuid)
        .bind(&normalized_type)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

        let (
            registered,
            online,
            agent_version,
            posture,
            last_alive,
            last_registered,
            refused_at,
            refused_reason,
        ) = if let Some(row) = row {
            let conn: String = row.try_get("connectionStatus").unwrap_or_default();
            let ver: Option<String> = row.try_get("agentVersion").unwrap_or(None);
            let alive: Option<DateTime<Utc>> = row.try_get("lastAliveAt").unwrap_or(None);
            let reg: Option<DateTime<Utc>> = row.try_get("lastRegisteredAt").unwrap_or(None);
            let ref_at: Option<DateTime<Utc>> =
                row.try_get("lastRefusedRegistrationAt").unwrap_or(None);
            let ref_reason: Option<String> =
                row.try_get("lastRefusedRegistrationReason").unwrap_or(None);
            let pos: Option<Value> = row.try_get("posture").unwrap_or(None);
            let is_online = conn == "connected" && alive.is_none_or(|t| t >= alive_cutoff);
            (true, is_online, ver, pos, alive, reg, ref_at, ref_reason)
        } else {
            (false, false, None, None, None, None, None, None)
        };
        let status = if online {
            "connected"
        } else if registered {
            "disconnected"
        } else {
            "not-configured"
        };
        let gaps = build_ai_agent_gaps(
            registered,
            online,
            refused_reason.as_deref(),
            posture.as_ref(),
        );
        return Ok(Json(json!({
            "resourceType": rtype,
            "resourceId": rid,
            "connected": online,
            "status": status,
            "agentVersion": agent_version,
            "posture": posture,
            "gaps": gaps,
            "lastAliveAt": last_alive.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
            "lastRegisteredAt": last_registered.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
            "lastRefusedRegistrationAt": refused_at.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
            "lastRefusedRegistrationReason": refused_reason,
            "agentKeyHint": Value::Null,
        })));
    }
    let agent = state
        .store
        .get_resource_ai_agent(&project_id, &rtype, &rid)
        .await?;
    let connected = agent.as_ref().is_some_and(|a| a.connected);
    let registered = agent.is_some();
    let status = if connected {
        "connected"
    } else if registered {
        "disconnected"
    } else {
        "not-configured"
    };
    Ok(Json(json!({
        "resourceType": rtype,
        "resourceId": rid,
        "connected": connected,
        "status": status,
        "agentVersion": Value::Null,
        "posture": Value::Null,
        "gaps": build_ai_agent_gaps(registered, connected, None, None),
        "agentKeyHint": agent.as_ref().and_then(|a| a.agent_key_hint.clone()),
    })))
}

async fn resource_ai_test(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    let (rtype, rid) = extract_resource_ai_target(&payload)?;
    assert_can_reach_resource(
        &state,
        &rtype,
        &rid,
        &project_id,
        &props,
        DatabaseRequestType::Update,
    )
    .await?;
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
    if let Some(pool) = state.store.pg_pool() {
        if let (Ok(pid), Ok(aid)) = (Uuid::parse_str(&project_id), Uuid::parse_str(&rid)) {
            let revoked = json!({
                "current": Value::Null,
                "pending": [],
                "isOwnKeyRequired": true,
                "revokedAt": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            });
            let _ = sqlx::query(
                r#"UPDATE "CloudAccount"
                   SET "aiAgentKeys" = $3,
                       "aiAgentResetAt" = now(),
                       "version" = "version" + 1,
                       "updatedAt" = now()
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(aid)
            .bind(pid)
            .bind(revoked)
            .execute(pool)
            .await;
        }
    }
    Ok(Json(json!({
        "resourceType": rtype,
        "resourceId": rid,
        "reset": true,
        "resetCount": agent.reset_count,
    })))
}

/// Issues and persists a per-account `ouca_<account_uuid>_<64_hex>` Cloud AI agent key
/// into `CloudAccount.aiAgentKeys` (storing only its SHA-256 digest and returning the
/// plaintext once with `Cache-Control: no-store`). Explicitly refuses when no PG-backed
/// CloudAccount store is configured instead of silently dropping the key.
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
    let (rtype, rid) = extract_resource_ai_target(&payload)?;
    let Some(pool) = state.store.pg_pool() else {
        return Err(DomainError::BadData(
            AGENT_KEY_NOT_SERVED_MESSAGE.to_string(),
        ));
    };
    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let aid = Uuid::parse_str(&rid)
        .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;
    let (agent_key, key_hash) = mint_cloud_ai_agent_key(&rid);
    let persisted =
        persist_cloud_account_agent_key(pool, pid, aid, &key_hash, props.user_id.as_deref())
            .await?;
    if !persisted {
        return Err(DomainError::NotFound(
            "Cloud account not found in this project.".to_string(),
        ));
    }
    Ok(no_store_json(
        StatusCode::OK,
        json!({
            "resourceType": rtype,
            "resourceId": rid,
            "agentKey": agent_key,
            "agentKeyHint": secret_hint(&agent_key),
        }),
    ))
}

async fn resource_ai_organization(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let (rtype, rid) = extract_resource_ai_target(&payload)?;
    assert_can_reach_resource(
        &state,
        &rtype,
        &rid,
        &project_id,
        &props,
        DatabaseRequestType::Read,
    )
    .await?;
    let mut accounts = Vec::new();
    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let target_uuid = Uuid::parse_str(&rid)
            .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;
        if let Ok(rows) = sqlx::query(
            r#"SELECT "_id", "name", "provider", "accountId", "providerAccountName",
                      "aiAccessLastVerifiedAt", "aiAccessLastError"
               FROM "CloudAccount"
               WHERE "projectId" = $1
                 AND ("_id" = $2 OR "cloudConnectionId" = $2)
                 AND "deletedAt" IS NULL
               ORDER BY "name" ASC, "_id" ASC"#,
        )
        .bind(pid)
        .bind(target_uuid)
        .fetch_all(pool)
        .await
        {
            for row in rows {
                let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                    continue;
                };
                let name: Option<String> = row.try_get("name").unwrap_or(None);
                let provider: Option<String> = row.try_get("provider").unwrap_or(None);
                let provider_acct_id: Option<String> = row.try_get("accountId").unwrap_or(None);
                let provider_acct_name: Option<String> =
                    row.try_get("providerAccountName").unwrap_or(None);
                let verified_at: Option<DateTime<Utc>> =
                    row.try_get("aiAccessLastVerifiedAt").unwrap_or(None);
                let last_err: Option<String> = row.try_get("aiAccessLastError").unwrap_or(None);
                accounts.push(json!({
                    "_id": id.to_string(),
                    "accountId": id.to_string(),
                    "providerAccountId": provider_acct_id,
                    "name": name.or(provider_acct_name),
                    "provider": provider,
                    "aiAccessLastVerifiedAt": verified_at.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
                    "aiAccessLastError": last_err,
                }));
            }
        }
    }
    Ok(Json(json!({
        "resourceType": rtype,
        "resourceId": rid,
        "accounts": accounts,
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
    let Some(pool) = state.store.pg_pool() else {
        return Err(DomainError::BadData(
            AGENT_KEY_NOT_SERVED_MESSAGE.to_string(),
        ));
    };
    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let target_uuid = Uuid::parse_str(&rid)
        .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;
    let account_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "CloudAccount"
           WHERE "projectId" = $1
             AND ("_id" = $2 OR "cloudConnectionId" = $2)
             AND "deletedAt" IS NULL
           ORDER BY "name" ASC, "_id" ASC"#,
    )
    .bind(pid)
    .bind(target_uuid)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;
    if account_ids.is_empty() {
        return Err(DomainError::NotFound(
            "No cloud accounts found for this organization.".to_string(),
        ));
    }
    let mut keys = Vec::with_capacity(account_ids.len());
    for acct_id in account_ids {
        let acct_str = acct_id.to_string();
        let (agent_key, key_hash) = mint_cloud_ai_agent_key(&acct_str);
        if persist_cloud_account_agent_key(pool, pid, acct_id, &key_hash, props.user_id.as_deref())
            .await?
        {
            keys.push(json!({
                "accountId": acct_str,
                "agentKey": agent_key,
                "agentKeyHint": secret_hint(&agent_key),
            }));
        }
    }
    Ok(no_store_json(
        StatusCode::OK,
        json!({
            "resourceType": rtype,
            "resourceId": rid,
            "keys": keys,
        }),
    ))
}

async fn resource_ai_logs(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let (rtype, rid) = extract_resource_ai_target(&payload)?;
    assert_can_reach_resource(
        &state,
        &rtype,
        &rid,
        &project_id,
        &props,
        DatabaseRequestType::Read,
    )
    .await?;
    let (investigations, fixes) = if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let resource_uuid = Uuid::parse_str(&rid)
            .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;
        query_ai_logs_for_target(pool, pid, None, Some(&rtype), Some(resource_uuid)).await?
    } else {
        (Vec::new(), Vec::new())
    };
    Ok(Json(json!({
        "resourceType": rtype,
        "resourceId": rid,
        "investigations": investigations,
        "fixes": fixes,
    })))
}

async fn resource_ai_insights(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let (rtype, rid) = extract_resource_ai_target(&payload)?;
    assert_can_reach_resource(
        &state,
        &rtype,
        &rid,
        &project_id,
        &props,
        DatabaseRequestType::Read,
    )
    .await?;
    let insights = if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let resource_uuid = Uuid::parse_str(&rid)
            .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;
        query_ai_insights_for_target(pool, pid, None, Some(&rtype), Some(resource_uuid)).await?
    } else {
        Vec::new()
    };
    Ok(Json(json!({
        "resourceType": rtype,
        "resourceId": rid,
        "insights": insights,
    })))
}
