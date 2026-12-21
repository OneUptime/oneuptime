//! Wave 2 (`#13740`) — Network Devices, Sites, Discovery, Naming, Controllers, Traffic & Rules;
//! Inventory overview; `HostAPI` & `HostLogSessionAPI`; `KubernetesResourceAPI` &
//! `KubernetesClusterAiAccessAPI`; `OpenStackResourceAPI` & `OpenStackProjectNoticeAPI`;
//! Docker Swarm, Proxmox, VMware, Ceph, Storage Array, XCP-ng & IoT Device inventory summaries;
//! `CloudResourceAPI`, `CloudConnectionAPI`, and `ResourceAiAccessAPI`.

mod cloud;
mod devices_and_sites;
mod discovery_and_rules;
mod hosts_and_k8s;
mod openstack_cloud;
mod openstack_notices;
mod openstack_projects;

use hosts_and_k8s::*;
use openstack_cloud::*;
use openstack_projects::*;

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
use crate::infra_inventory::{self, HostRetry, InventoryPlatform};
use crate::live_clients::{enqueue_device_management_read_now, test_device_management_connection};
use crate::network_controller_device_add::{
    ask, assert_may_add, is_probe_attachable, AskRefusal, DeviceAddRequest,
    DEVICE_ADD_PROBE_NOT_ATTACHABLE,
};
use crate::network_import::model::ImportSource;
use crate::network_import::routes::{assert_can_run_rule, NetworkWork};
use crate::network_parity::{
    has_appliance_reported_in_7d, host_log_file_name, ip_matches_cidr, matches_network_pattern,
    parse_delete_empty_site_ids, query_host_log_session_lines_from_clickhouse,
    query_usage_appliances_from_clickhouse, rank_and_filter_usage_appliances,
    refile_appliance_traffic_in_clickhouse, request_network_site_rollups,
    validate_appliance_serial, TrafficUsageApplianceRow, DELETE_EMPTY_SITES_REFUSED_MESSAGE,
    NETWORK_SITE_DELETE_PERMISSIONS,
};
use crate::openstack_notice_writer::decide as decide_openstack_notices;
use crate::openstack_notices::{NoticeAddress, NoticeChannel};
use crate::openstack_reach::{
    blast_radius as openstack_blast_radius, maintenance_reach as openstack_maintenance_reach,
    ReachPart,
};
use crate::shown_image_access::{build_pg_service, enrich_props_for_project};
use crate::state::{
    ConnectionTestContext, CoreDomainState, NetworkDiscoveryImportRecord, ResourceAiAgentRecord,
};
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
use ou_db_ch::ClickHouseError;
use ou_db_pg::metadata::find_table;
use ou_db_pg::table_permission::{
    assert_may_change_every_record, check_model_permissions, check_table_level_permissions,
    ModelPermissions, CLOUD_CONNECTION, CLOUD_RESOURCE, MONITOR, NETWORK_DEVICE,
    NETWORK_DEVICE_DISCOVERY_SCAN, NETWORK_DEVICE_NAMING_RULE, NETWORK_ENDPOINT,
};
use ou_db_pg::{DatabaseRequestType, InteractionProps};
use ou_kubernetes::js_builtins::serialize_number;
use ou_model_hooks::resource_rules::apply_rules_to_discovered_resource;
use ou_openstack::blast_radius::{describe_blast_radius, SomeHoldings};
use ou_openstack::maintenance_part::read_maintenance_parts;
use ou_openstack::project_notice::{
    count_not_told, notice_channel, NotToldReason, NoticeChannel as OpenStackNoticeChannel,
};
use rand::RngCore;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::postgres::PgRow;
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
    Router::new()
        .merge(devices_and_sites::routes())
        .merge(discovery_and_rules::routes())
        .merge(hosts_and_k8s::routes())
        .merge(openstack_cloud::routes())
        .merge(openstack_notices::routes())
        .merge(cloud::routes())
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

/// The id a path names, once [`parse_uuid`] read it.
fn id_of_path(id: &str) -> Result<Uuid, DomainError> {
    Uuid::parse_str(id).map_err(|_| DomainError::BadData("Invalid ID.".to_string()))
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

pub(crate) fn assert_can_see_imports(props: &InteractionProps) -> Result<(), DomainError> {
    let read = DatabaseRequestType::Read;
    refused_as(
        check_table_level_permissions(&NETWORK_DEVICE_DISCOVERY_SCAN, props, read),
        SEE_IMPORTS_REFUSED_MESSAGE,
    )
}

pub(crate) fn assert_can_read_discovered_devices(
    props: &InteractionProps,
) -> Result<(), DomainError> {
    let read = DatabaseRequestType::Read;
    refused_as(
        check_table_level_permissions(&NETWORK_ENDPOINT, props, read),
        SEE_DISCOVERED_DEVICES_REFUSED_MESSAGE,
    )
}

pub(crate) fn assert_can_read_devices(props: &InteractionProps) -> Result<(), DomainError> {
    let read = DatabaseRequestType::Read;
    refused_as(
        check_table_level_permissions(&NETWORK_DEVICE, props, read),
        READ_DEVICES_REFUSED_MESSAGE,
    )
}

pub(crate) fn assert_can_create_devices(props: &InteractionProps) -> Result<(), DomainError> {
    let create = DatabaseRequestType::Create;
    refused_as(
        check_model_permissions(&NETWORK_DEVICE, props, create),
        CREATE_DEVICES_REFUSED_MESSAGE,
    )
}

pub(crate) fn assert_can_create_monitors(props: &InteractionProps) -> Result<(), DomainError> {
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
/// read of it with the caller's props has it (`caller_sees`).
async fn assert_can_see(
    state: &CoreDomainState,
    table_name: &str,
    id: &str,
    project_id: &str,
    props: &InteractionProps,
    not_found: &str,
) -> Result<(), DomainError> {
    if caller_sees(state, table_name, id, project_id, props).await? {
        Ok(())
    } else {
        Err(DomainError::NotFound(not_found.to_string()))
    }
}

/// Whether the caller sees the record `id` of `table_name`, as Node's read of it with the
/// caller's props finds it: refused without permission to read the table, and not found where
/// its labels and owners keep it from them. A store with no Postgres asks for the table alone.
async fn caller_sees(
    state: &CoreDomainState,
    table_name: &str,
    id: &str,
    project_id: &str,
    props: &InteractionProps,
) -> Result<bool, DomainError> {
    assert_can_read(table_name, props)?;
    let (Some(pool), Some(table)) = (state.store.pg_pool(), find_table(table_name)) else {
        return Ok(true);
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
    Ok(!found.rows.is_empty())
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
