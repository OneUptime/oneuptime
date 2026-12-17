//! The references Node's services check themselves: each relation and list a service names in
//! `getRelationsCheckedByService` / `getListsCheckedByService`, which the project check that
//! `PgService` runs leaves to it, and the service's own check of them, in its words.
//!
//! The project check refuses a write naming a record of no project or another, and a person
//! who is not a member. A service takes a reference over where its own rule differs: the person
//! a team member invites is not a member yet, a probe a monitor uses may be a global one, a
//! collector's probe may be the instance's own only on a self-hosted install, an episode a
//! person adds to is read as they may read it, an incident's lists are refused in its words.
//!
//! [`TAKEOVERS`] declares what each service takes over, on which writes (a Jest guard holds it
//! to Node's services). [`check_create`] and [`check_update`] run each service's own check of
//! those references, after the project check, as each Node service runs it after
//! `super.onBeforeCreate` / `super.onBeforeUpdate`: the reference's rule, whenever the write
//! names it. What else the service's hooks decide around it - a reference that is required,
//! the collection method a probe serves, the saved row an update leaves alone - is its own
//! crate's to port.

use async_trait::async_trait;
use ou_db_pg::query::validate_uuid;
use ou_db_pg::record_privacy::{
    self as privacy, private_parent_write_reason, PrivateRecordKind, PRIVATE_WRITE_REASON,
};
use ou_db_pg::relation_id::{is_present, read, read_consistent};
use ou_db_pg::table_permission::{
    check_table_level_block_permissions, check_table_level_permissions, MONITOR,
};
use ou_db_pg::{
    find_relation, find_table, resolve_reference_id, resolve_reference_ids,
    validate_references_belong_to_project, CreateBy, DatabaseRequestType, DbError, HookContext,
    HookRegistryError, InteractionProps, ModelHooks, OnCreate, OnUpdate, PgHookRegistry, PgRow,
    PgService, ProjectReferenceWrite, ProjectScopedReference, ReferenceWriteKind, UpdateBy,
};
use ou_schema_ir::PgTableDescriptor;
use ou_wire::LIMIT_PER_PROJECT;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// On which writes a service checks the references it names itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TakenOverOn {
    /// Every write.
    EveryWrite,
    /// Creates; an update gets the project check.
    Creates,
    /// A person's creates; OneUptime's own (root) creates and every update get the project
    /// check.
    PersonCreates,
}

/// What a Node service takes over from the project check (`getRelationsCheckedByService`,
/// `getListsCheckedByService`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Takeover {
    /// The service's table.
    pub table: &'static str,
    /// The relations it checks itself.
    pub relations: &'static [&'static str],
    /// The lists it checks itself.
    pub lists: &'static [&'static str],
    /// On which writes.
    pub on: TakenOverOn,
}

impl Takeover {
    const fn new(
        table: &'static str,
        relations: &'static [&'static str],
        lists: &'static [&'static str],
        on: TakenOverOn,
    ) -> Self {
        Self {
            table,
            relations,
            lists,
            on,
        }
    }

    /// Whether the service checks its references itself on `write`.
    pub fn applies_to(&self, write: ProjectReferenceWrite<'_>) -> bool {
        match self.on {
            TakenOverOn::EveryWrite => true,
            TakenOverOn::Creates => write.kind == ReferenceWriteKind::Create,
            TakenOverOn::PersonCreates => {
                write.kind == ReferenceWriteKind::Create && !write.props.is_root
            }
        }
    }
}

/// An alert's lists, then those of the records it is about (`getAffectedResourceColumns`).
const ALERT_LISTS: [&str; 23] = [
    "labels",
    "onCallDutyPolicies",
    "serviceLevelObjectives",
    "hosts",
    "networkDevices",
    "kubernetesClusters",
    "kubernetesResources",
    "kubernetesContainers",
    "dockerHosts",
    "podmanHosts",
    "proxmoxClusters",
    "openStackClouds",
    "vmwareVCenters",
    "xcpNgPools",
    "iotFleets",
    "dockerSwarmClusters",
    "cephClusters",
    "storageArrays",
    "databaseServers",
    "cloudResources",
    "dockerResources",
    "podmanResources",
    "services",
];

const INCIDENT_LISTS: [&str; 25] = [
    "monitors",
    "labels",
    "onCallDutyPolicies",
    "statusPages",
    "serviceLevelObjectives",
    "hosts",
    "networkDevices",
    "kubernetesClusters",
    "kubernetesResources",
    "kubernetesContainers",
    "dockerHosts",
    "podmanHosts",
    "proxmoxClusters",
    "openStackClouds",
    "vmwareVCenters",
    "xcpNgPools",
    "iotFleets",
    "dockerSwarmClusters",
    "cephClusters",
    "storageArrays",
    "databaseServers",
    "cloudResources",
    "dockerResources",
    "podmanResources",
    "services",
];

const INCIDENT_TEMPLATE_LISTS: [&str; 9] = [
    "monitors",
    "labels",
    "onCallDutyPolicies",
    "statusPages",
    "hosts",
    "kubernetesClusters",
    "dockerHosts",
    "podmanHosts",
    "services",
];

const MONITOR_LISTS: [&str; 17] = [
    "dependsOnMonitors",
    "suppressAlertsWhenParentMonitorStatuses",
    "hosts",
    "kubernetesClusters",
    "dockerHosts",
    "podmanHosts",
    "proxmoxClusters",
    "openStackClouds",
    "vmwareVCenters",
    "xcpNgPools",
    "iotFleets",
    "dockerSwarmClusters",
    "cephClusters",
    "storageArrays",
    "databaseServers",
    "cloudResources",
    "services",
];

const SCHEDULED_MAINTENANCE_LISTS: [&str; 19] = [
    "monitors",
    "labels",
    "statusPages",
    "hosts",
    "kubernetesClusters",
    "dockerHosts",
    "podmanHosts",
    "proxmoxClusters",
    "openStackClouds",
    "vmwareVCenters",
    "xcpNgPools",
    "iotFleets",
    "networkSites",
    "dockerSwarmClusters",
    "cephClusters",
    "storageArrays",
    "databaseServers",
    "cloudResources",
    "services",
];

/// `SLO_RECORD_OUTPUT_CHECKED_RELATIONS`.
const SLO_RULE_RELATIONS: [&str; 3] =
    ["serviceLevelObjective", "alertSeverity", "incidentSeverity"];

/// `SLO_RECORD_OUTPUT_RELATION_COLUMNS`: the lists a burn rate rule or a policy tier copies onto
/// what it opens, then its owner users.
const SLO_RULE_LISTS: [&str; 8] = [
    "onCallDutyPolicies",
    "incidentOnCallDutyPolicies",
    "alertLabels",
    "incidentLabels",
    "alertOwnerTeams",
    "incidentOwnerTeams",
    "alertOwnerUsers",
    "incidentOwnerUsers",
];

const PROBE: [&str; 1] = ["probe"];
const COLLECTION_PROBE: [&str; 1] = ["collectionProbe"];

/// Every Node service that checks some of its references itself, by table.
pub const TAKEOVERS: [Takeover; 42] = [
    Takeover::new(
        "Alert",
        &[
            "alertSeverity",
            "monitorStatusWhenThisAlertWasCreated",
            "monitor",
        ],
        &ALERT_LISTS,
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "AlertEpisode",
        &["alertSeverity"],
        &[],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "AlertEpisodeMember",
        &["alertEpisode", "alert"],
        &[],
        TakenOverOn::PersonCreates,
    ),
    Takeover::new(
        "DatabaseServerEndpoint",
        &["databaseServer"],
        &[],
        TakenOverOn::PersonCreates,
    ),
    Takeover::new("Host", &COLLECTION_PROBE, &[], TakenOverOn::EveryWrite),
    Takeover::new(
        "HostConnectionTest",
        &["probe", "host"],
        &[],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "Incident",
        &["incidentSeverity", "changeMonitorStatusTo"],
        &INCIDENT_LISTS,
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "IncidentAlert",
        &["incident", "alert"],
        &[],
        TakenOverOn::Creates,
    ),
    Takeover::new(
        "IncidentEpisode",
        &["incidentSeverity"],
        &[],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "IncidentEpisodeMember",
        &["incidentEpisode", "incident"],
        &[],
        TakenOverOn::PersonCreates,
    ),
    Takeover::new(
        "IncidentTemplate",
        &[
            "initialIncidentState",
            "incidentSeverity",
            "changeMonitorStatusTo",
        ],
        &INCIDENT_TEMPLATE_LISTS,
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "KubernetesCluster",
        &["aiAccessRunner"],
        &[],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "Monitor",
        &["monitorTemplate"],
        &MONITOR_LISTS,
        TakenOverOn::EveryWrite,
    ),
    Takeover::new("MonitorProbe", &PROBE, &[], TakenOverOn::Creates),
    Takeover::new(
        "MonitorSecret",
        &[],
        &["monitors", "labels"],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new("NetworkDevice", &PROBE, &[], TakenOverOn::EveryWrite),
    Takeover::new(
        "NetworkDeviceAutoImportRule",
        &["monitorTemplate", "oidTemplate"],
        &[],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new("NetworkSite", &PROBE, &[], TakenOverOn::EveryWrite),
    Takeover::new(
        "NetworkSiteAssignmentRule",
        &["site"],
        &[],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "OpenStackCloud",
        &COLLECTION_PROBE,
        &[],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "OpenStackCloudCheck",
        &["probe", "openStackCloud"],
        &[],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "OpenStackCloudConnectionTest",
        &["probe", "openStackCloud"],
        &[],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "PacketCapture",
        &["probe", "networkDevice"],
        &[],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new("ProjectOIDC", &[], &["teams"], TakenOverOn::EveryWrite),
    Takeover::new("ProjectSSO", &[], &["teams"], TakenOverOn::EveryWrite),
    Takeover::new(
        "ScheduledMaintenance",
        &["changeMonitorStatusTo"],
        &SCHEDULED_MAINTENANCE_LISTS,
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "ScheduledMaintenanceTemplate",
        &["changeMonitorStatusTo"],
        &SCHEDULED_MAINTENANCE_LISTS,
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "ServiceLevelObjectiveBurnRateRule",
        &SLO_RULE_RELATIONS,
        &SLO_RULE_LISTS,
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "ServiceLevelObjectiveErrorBudgetPolicyTier",
        &SLO_RULE_RELATIONS,
        &SLO_RULE_LISTS,
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "ServiceLevelObjectiveMonitorRule",
        &["serviceLevelObjective"],
        &[],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "StatusPageMonitorGroupRule",
        &["statusPage", "statusPageGroup"],
        &[],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "StatusPageMonitorRule",
        &["statusPage", "statusPageGroup"],
        &[],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "StorageArrayConnection",
        &COLLECTION_PROBE,
        &[],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "StorageArrayConnectionTest",
        &["probe", "storageArrayConnection"],
        &[],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "TeamComplianceSetting",
        &[],
        &["incidentSeverities", "alertSeverities"],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new("TeamMember", &["user"], &[], TakenOverOn::EveryWrite),
    Takeover::new(
        "TelemetryIngestionTeamLabelBudget",
        &["team", "label"],
        &[],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "VMwareHealthRuleOverride",
        &["vmwareVCenter"],
        &[],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "VMwareVCenter",
        &COLLECTION_PROBE,
        &[],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "VMwareVCenterConnectionTest",
        &["probe", "vmwareVCenter"],
        &[],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "XcpNgConnection",
        &COLLECTION_PROBE,
        &[],
        TakenOverOn::EveryWrite,
    ),
    Takeover::new(
        "XcpNgConnectionTest",
        &["probe", "xcpNgConnection"],
        &[],
        TakenOverOn::EveryWrite,
    ),
];

/// What the service of `table` takes over, if it takes any reference over.
pub fn takeover(table: &str) -> Option<&'static Takeover> {
    TAKEOVERS.iter().find(|takeover| takeover.table == table)
}

// ---------------------------------------------------------------------------------------------
// The services' words.
// ---------------------------------------------------------------------------------------------

/// `ProbeService.isProbeAttachableToProject`'s refusal (MonitorProbe, NetworkDevice,
/// NetworkSite).
pub const PROBE_NOT_ATTACHABLE_MESSAGE: &str =
    "Probe not found or it does not belong to this project.";
/// A collector's refusal of another project's probe (`getProbeRefusal`).
pub const PROBE_OF_ANOTHER_PROJECT_MESSAGE: &str =
    "This probe belongs to another project. Pick one of this project's probes.";
/// PacketCaptureService's `PROBE_NOT_FOUND_MESSAGE`.
pub const PACKET_CAPTURE_PROBE_NOT_FOUND_MESSAGE: &str = "Probe not found.";
/// PacketCaptureService's `GLOBAL_PROBE_MESSAGE`.
pub const PACKET_CAPTURE_GLOBAL_PROBE_MESSAGE: &str = "Packet captures run only on your project's own probes. A global probe carries other projects' traffic, so it never captures.";
const PACKET_CAPTURE_DEVICE_NOT_FOUND_MESSAGE: &str = "Network Device not found.";
const VMWARE_HEALTH_RULE_OVERRIDE_VCENTER_ERROR: &str = "That vCenter is not in this project, or you may not read it. Choose one of the project's vCenters.";
const NETWORK_SITE_NOT_IN_PROJECT_MESSAGE: &str = "This network site assignment rule's site is not in this project. Please pick a site from this project and try again.";
const TEAM_NOT_IN_PROJECT_MESSAGE: &str =
    "That team is not in this project. Choose one of the project's teams.";
const LABEL_NOT_IN_PROJECT_MESSAGE: &str =
    "That label is not in this project. Choose one of the project's labels.";
const MONITOR_TEMPLATE_NOT_FOUND_MESSAGE: &str = "Monitor template not found.";
const OID_TEMPLATE_NOT_FOUND_MESSAGE: &str = "OID Collection Template not found.";
const RUNNER_NOT_IN_PROJECT_MESSAGE: &str =
    "Runner not found or it does not belong to this project.";
const RUNNER_PROJECT_UNRESOLVED_MESSAGE: &str = "The project of this Kubernetes cluster could not be resolved, so its AI access Runner cannot be checked.";
const DATABASE_NOT_EDITABLE_MESSAGE: &str = "Database not found, or you do not have permission to edit it. Adding an endpoint to a database needs permission to edit that database.";
const SSO_TEAMS_NOT_REFERENCES_MESSAGE: &str = "Teams must be given by their IDs.";
const SSO_TEAMS_WITHOUT_PROJECT_MESSAGE: &str =
    "Teams can only be picked for a provider that belongs to a project.";
const SSO_TEAMS_NOT_IN_PROJECT_MESSAGE: &str =
    "One or more of the teams you picked are not in this project.";

/// The words a collector's probe rule refuses in (each collector's `assertProbeCanCollect` and
/// `getProbeRefusal`).
#[derive(Debug, Clone, Copy)]
struct Collector {
    /// No probe has the id.
    missing: &'static str,
    /// A shared probe, on an install that bills its projects (OneUptime's hosted service).
    shared: &'static str,
}

const HOST_COLLECTOR: Collector = Collector {
    missing: "The selected probe does not exist.",
    shared: "Pick a custom probe of your own. Shared OneUptime Cloud probes never receive host credentials \u{2014} add a custom probe in your network and select it here.",
};
const OPENSTACK_COLLECTOR: Collector = Collector {
    missing: "Probe not found. Pick one of this project's probes.",
    shared: "Pick a probe of your own. Shared probes never receive OpenStack credentials: add a probe in the cloud's network and pick it here.",
};
const STORAGE_ARRAY_COLLECTOR: Collector = Collector {
    missing: "Probe not found. Pick one of this project's probes.",
    shared: "Pick a probe of your own. Shared probes never receive storage passwords - add a probe in the storage network and pick it here.",
};
const VMWARE_COLLECTOR: Collector = Collector {
    missing: "Probe not found. Pick one of this project's probes.",
    shared: "Pick a probe of your own. Shared probes never receive vCenter passwords - add a probe in vCenter's network and pick it here.",
};
const XCP_NG_COLLECTOR: Collector = Collector {
    missing: "Probe not found. Pick one of this project's probes.",
    shared: "Pick a probe of your own. Shared probes never receive XCP-ng secrets - add a probe in the network of your Xen Orchestra or pool and pick it here.",
};

// ---------------------------------------------------------------------------------------------
// Reading what a write names, and the records it names.
// ---------------------------------------------------------------------------------------------

/// An id as Node compares it: trimmed, in lower case.
fn normalize(id: &str) -> String {
    id.trim().to_lowercase()
}

/// `ObjectID.isValidUUID`.
fn is_uuid(id: &str) -> bool {
    id.len() == 36
        && id.char_indices().all(|(index, character)| match index {
            8 | 13 | 18 | 23 => character == '-',
            _ => character.is_ascii_hexdigit(),
        })
}

/// `ObjectID.validateUUID`'s refusal, with the value as `refusedValue` shows it: 80 UTF-16 units
/// at most, never half a character, then a mark.
fn invalid_id_format(id: &str) -> DbError {
    let mut shown = String::new();
    let mut units = 0;
    for character in id.chars() {
        units += character.len_utf16();
        if units > 80 {
            shown.push('\u{2026}');
            break;
        }
        shown.push(character);
    }
    DbError::BadData(format!(
        "Invalid ID format: \"{shown}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\")."
    ))
}

/// The tenant of `props`, if any.
fn tenant(props: &InteractionProps) -> Option<String> {
    props.tenant_id.clone().filter(|tenant| !tenant.is_empty())
}

/// The project a create is made in: the request's, else the one it names.
fn create_project(create_by: &CreateBy) -> Option<String> {
    tenant(&create_by.props).or_else(|| create_by.data.get("projectId").and_then(read))
}

/// Node's `DatabaseService.getProjectWriteIsHeldTo`: the project a caller who writes only their
/// project's rows writes in.
fn project_write_is_held_to(props: &InteractionProps) -> Option<String> {
    tenant(props)
        .filter(|_| !props.is_multi_tenant_request && !props.is_root && !props.is_master_admin)
}

/// Node's `DatabaseService.getProjectToCheckRowIn`.
fn project_to_check_row_in(props: &InteractionProps, row: &PgRow) -> Option<String> {
    project_write_is_held_to(props)
        .or_else(|| row_text(row, "projectId").map(ToString::to_string))
        .or_else(|| tenant(props))
}

fn row_text<'a>(row: &'a PgRow, column: &str) -> Option<&'a str> {
    row.get(column).and_then(Value::as_str)
}

/// The keys a relation is written under: its id column, then the relation.
fn relation_keys(table: &PgTableDescriptor, relation: &'static str) -> Vec<&'static str> {
    let id_column = find_relation(table, relation).and_then(|relation| relation.join_column);
    id_column.into_iter().chain([relation]).collect()
}

/// The table a relation or a list of `table` names.
fn target_of(table: &PgTableDescriptor, property: &str) -> Result<&'static str, DbError> {
    find_relation(table, property)
        .map(|relation| relation.target_table)
        .ok_or_else(|| {
            DbError::Database(format!("{} has no relation {property}.", table.table_name))
        })
}

pub(crate) fn table_named(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    find_table(name)
        .ok_or_else(|| DbError::Database(format!("{name} is not a table OneUptime has.")))
}

/// The record a write names under the keys of `relation`, refusing two names that disagree
/// (`RelationIdUtil.readConsistent`).
fn named(
    table: &PgTableDescriptor,
    data: &PgRow,
    relation: &'static str,
    title: &str,
) -> Result<Option<String>, DbError> {
    read_consistent(data, &relation_keys(table, relation), title)
}

/// The ids an update adds to the list `column` entry by entry.
fn added_to(update_by: &UpdateBy, column: &str) -> Vec<String> {
    update_by
        .list_changes
        .as_ref()
        .and_then(|changes| changes.get(column))
        .map(|change| change.add.iter().map(ToString::to_string).collect())
        .unwrap_or_default()
}

/// The ids a list names in `data`, with those `added` to it.
fn list_ids(data: &PgRow, column: &str, added: &[String]) -> Vec<String> {
    let mut ids = data
        .get(column)
        .map(resolve_reference_ids)
        .unwrap_or_default();
    ids.extend(added.iter().cloned());
    ids
}

/// OneUptime's own props for a lookup, with no table's hooks, as Node's plain lookups make it.
fn lookup_props() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

/// The rows of `target` `query` names, read with `columns` as `props` reads them.
async fn find_rows(
    service: &PgService,
    target: &str,
    query: Value,
    columns: &[&str],
    props: &InteractionProps,
    limit: u32,
) -> Result<Vec<PgRow>, DbError> {
    let target = table_named(target)?;
    let query = query.as_object().cloned().unwrap_or_default();
    let select: Map<String, Value> = columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect();
    let found = service
        .find_by(target, query, Some(&select), None, 0, limit, props, false)
        .await?;
    Ok(found.rows)
}

/// The first row of `target` `query` names.
async fn find_one(
    service: &PgService,
    target: &str,
    query: Value,
    columns: &[&str],
    props: &InteractionProps,
) -> Result<Option<PgRow>, DbError> {
    let rows = find_rows(service, target, query, columns, props, 1).await?;
    Ok(rows.into_iter().next())
}

/// Node's `CallerVisibleRead.find`: the record as the caller may read it, none when the
/// permission layer refuses it.
async fn find_as_caller(
    service: &PgService,
    target: &str,
    id: &str,
    props: &InteractionProps,
) -> Result<Option<PgRow>, DbError> {
    let query = json!({ "_id": id });
    match find_one(service, target, query, &["_id", "projectId"], props).await {
        Ok(row) => Ok(row),
        Err(
            DbError::NotAuthorized(_)
            | DbError::Forbidden(_)
            | DbError::NotFound(_)
            | DbError::BadData(_),
        ) => Ok(None),
        Err(other) => Err(other),
    }
}

/// Whether the record `id` of `target` is one of `project`'s.
async fn is_in_project(
    service: &PgService,
    target: &str,
    id: &str,
    project: &str,
) -> Result<bool, DbError> {
    let query = json!({ "_id": id, "projectId": project });
    let found = find_one(service, target, query, &["_id"], &lookup_props()).await?;
    Ok(found.is_some())
}

/// The rows an update writes, with their project, `columns` and the ids of each of `lists`;
/// the update is held to them (`findRowsAndHoldUpdateToThem`).
async fn rows_of_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
    columns: &[&str],
    lists: &[&str],
) -> Result<Vec<PgRow>, DbError> {
    let mut select = Map::new();
    for column in ["_id", "projectId"].iter().chain(columns) {
        select.insert((*column).to_string(), Value::Bool(true));
    }
    for list in lists {
        select.insert((*list).to_string(), json!({ "_id": true }));
    }
    ctx.service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await
}

/// The projects of `rows`, each once, in their order.
fn distinct_projects(rows: &[PgRow]) -> Vec<String> {
    let mut seen = HashSet::new();
    rows.iter()
        .filter_map(|row| row_text(row, "projectId"))
        .filter(|project| seen.insert(normalize(project)))
        .map(ToString::to_string)
        .collect()
}

/// Node's `getProjectsToCheckRowsIn`: the request's project for a teammate, each row's
/// otherwise.
fn projects_of(rows: &[PgRow], props: &InteractionProps) -> Vec<String> {
    project_write_is_held_to(props).map_or_else(|| distinct_projects(rows), |project| vec![project])
}

/// Node's `findProjectsToCheckUpdateIn`: the request's project for a teammate, the project of
/// each row the update writes for OneUptime and a master admin, the update held to those rows.
async fn projects_to_check_update_in(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<Vec<String>, DbError> {
    if let Some(project) = project_write_is_held_to(&update_by.props) {
        return Ok(vec![project]);
    }
    let rows = rows_of_update(ctx, update_by, &[], &[]).await?;
    Ok(distinct_projects(&rows))
}

/// Node's `getHeldRelationIds` for one project: the ids of each list every row of the project
/// holds.
fn held_ids(
    rows: &[PgRow],
    project: &str,
    lists: &[&'static str],
) -> HashMap<&'static str, HashSet<String>> {
    let project = normalize(project);
    let in_project: Vec<&PgRow> = rows
        .iter()
        .filter(|row| row_text(row, "projectId").map(normalize) == Some(project.clone()))
        .collect();
    let mut held = HashMap::new();
    for list in lists {
        let mut in_list: Option<HashSet<String>> = None;
        for row in &in_project {
            let ids: HashSet<String> = row
                .get(*list)
                .map(resolve_reference_ids)
                .unwrap_or_default()
                .iter()
                .map(|id| normalize(id))
                .collect();
            in_list = Some(match in_list {
                Some(so_far) => so_far.intersection(&ids).cloned().collect(),
                None => ids,
            });
        }
        held.insert(*list, in_list.unwrap_or_default());
    }
    held
}

// ---------------------------------------------------------------------------------------------
// The rules the services hold references to.
// ---------------------------------------------------------------------------------------------

/// A probe's project and whether it is a global one.
struct ProbeFacts {
    project: Option<String>,
    is_global: bool,
}

async fn read_probe(service: &PgService, id: &str) -> Result<Option<ProbeFacts>, DbError> {
    let query = json!({ "_id": id });
    let columns = ["_id", "projectId", "isGlobalProbe"];
    let probe = find_one(service, "Probe", query, &columns, &lookup_props()).await?;
    Ok(probe.map(|probe| ProbeFacts {
        project: row_text(&probe, "projectId").map(ToString::to_string),
        is_global: probe.get("isGlobalProbe") == Some(&Value::Bool(true)),
    }))
}

/// `ProbeService.isProbeAttachableToProject`: a global probe, or one of the project's own.
async fn check_attachable_probe(
    service: &PgService,
    probe: &str,
    project: &str,
) -> Result<(), DbError> {
    let global = json!({ "_id": probe, "isGlobalProbe": true });
    let own = json!({ "_id": probe, "isGlobalProbe": false, "projectId": project });
    for query in [global, own] {
        if find_one(service, "Probe", query, &["_id"], &lookup_props())
            .await?
            .is_some()
        {
            return Ok(());
        }
    }
    Err(DbError::BadData(PROBE_NOT_ATTACHABLE_MESSAGE.to_string()))
}

/// A collector's probe rule (`assertProbeCanCollect`): one of the project's own, or, on an
/// install that does not bill its projects, one of the instance's.
async fn check_collecting_probe(
    service: &PgService,
    probe: &str,
    project: &str,
    collector: Collector,
) -> Result<(), DbError> {
    let Some(probe) = read_probe(service, probe).await? else {
        return Err(DbError::BadData(collector.missing.to_string()));
    };
    if probe.is_global || probe.project.is_none() {
        if service.rbac().is_billing_enabled {
            return Err(DbError::BadData(collector.shared.to_string()));
        }
        return Ok(());
    }
    if probe.project.as_deref() != Some(project) {
        return Err(DbError::BadData(
            PROBE_OF_ANOTHER_PROJECT_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// A record of `target` refused in `refusal` unless it is one of the project's, read as
/// OneUptime.
async fn check_in_project(
    service: &PgService,
    target: &str,
    id: &str,
    project: &str,
    refusal: &str,
) -> Result<(), DbError> {
    if is_in_project(service, target, id, project).await? {
        return Ok(());
    }
    Err(DbError::BadData(refusal.to_string()))
}

/// A record of `target` refused in `refusal` unless the caller may read it and it is one of
/// the project's (`CallerVisibleRead`).
async fn check_readable_by_caller(
    service: &PgService,
    target: &str,
    id: &str,
    project: &str,
    props: &InteractionProps,
    refusal: &str,
) -> Result<(), DbError> {
    let record = find_as_caller(service, target, id, props).await?;
    let project = normalize(project);
    if record.is_some_and(|record| row_text(&record, "projectId").map(normalize) == Some(project)) {
        return Ok(());
    }
    Err(DbError::BadData(refusal.to_string()))
}

/// `getAffectedResourceRelations`: each list of the records an alert, an incident, a
/// maintenance event or a monitor is about, with what a refusal calls them.
const AFFECTED_MODELS: [(&str, &str); 21] = [
    ("hosts", "Host"),
    ("networkDevices", "Network Device"),
    ("kubernetesClusters", "Kubernetes Cluster"),
    ("kubernetesResources", "Kubernetes Resource"),
    ("kubernetesContainers", "Kubernetes Container"),
    ("dockerHosts", "Docker Host"),
    ("podmanHosts", "Podman Host"),
    ("proxmoxClusters", "Proxmox Cluster"),
    ("openStackClouds", "OpenStack Cloud"),
    ("vmwareVCenters", "VMware vCenter"),
    ("xcpNgPools", "XCP-ng Pool"),
    ("iotFleets", "IoT Fleet"),
    ("networkSites", "Network Site"),
    ("dockerSwarmClusters", "Docker Swarm Cluster"),
    ("cephClusters", "Ceph Cluster"),
    ("storageArrays", "Storage Array"),
    ("databaseServers", "Database"),
    ("cloudResources", "Cloud Resource"),
    ("dockerResources", "Docker Resource"),
    ("podmanResources", "Podman Resource"),
    ("services", "Service"),
];

/// The references of a service that checks them with `ProjectScopedReferenceValidator`, in its
/// own subject and names.
struct Scoped {
    subject: &'static str,
    /// Relations, with what a refusal calls their records.
    relations: &'static [(&'static str, &'static str)],
    /// Lists, with what a refusal calls their records.
    lists: &'static [(&'static str, &'static str)],
    /// Whether the table's affected-resource lists are checked too.
    affected: bool,
    /// The list of SLOs, checked by `SloRecordReferenceValidator`.
    slos: Option<&'static str>,
}

impl Scoped {
    /// Every list it checks: its own, then the affected-resource lists the table has.
    fn all_lists(&self, table: &PgTableDescriptor) -> Vec<(&'static str, &'static str)> {
        let affected = AFFECTED_MODELS
            .iter()
            .filter(|_| self.affected)
            .filter(|(column, _)| find_relation(table, column).is_some())
            .copied();
        self.lists.iter().copied().chain(affected).collect()
    }

    /// `getWrittenRelationReferences` of each relation: every name that holds an id, two names
    /// that disagree refused.
    fn relation_references(
        &self,
        table: &PgTableDescriptor,
        data: &PgRow,
    ) -> Result<Vec<ProjectScopedReference>, DbError> {
        let mut references = Vec::new();
        for (relation, model) in self.relations {
            let keys = relation_keys(table, relation);
            read_consistent(data, &keys, model)?;
            let target = target_of(table, relation)?;
            let ids = keys
                .iter()
                .filter_map(|key| data.get(*key))
                .filter_map(resolve_reference_id)
                .filter(|id| !id.trim().is_empty());
            references.extend(ids.map(|id| ProjectScopedReference::new(*model, id, target)));
        }
        Ok(references)
    }

    /// `getRelationReferences`: the records the lists name, but those every row of the project
    /// holds already.
    fn list_references(
        &self,
        table: &PgTableDescriptor,
        data: &PgRow,
        added: &(dyn Fn(&str) -> Vec<String> + Sync),
        held: &HashMap<&'static str, HashSet<String>>,
    ) -> Result<Vec<ProjectScopedReference>, DbError> {
        let mut references = Vec::new();
        for (column, model) in self.all_lists(table) {
            let target = target_of(table, column)?;
            let held = held.get(column);
            let ids = list_ids(data, column, &added(column));
            references.extend(
                ids.into_iter()
                    .filter(|id| !held.is_some_and(|held| held.contains(&normalize(id))))
                    .map(|id| ProjectScopedReference::new(model, id, target)),
            );
        }
        Ok(references)
    }

    async fn check_create(
        &self,
        ctx: HookContext<'_>,
        create_by: &CreateBy,
    ) -> Result<(), DbError> {
        let project = create_project(create_by);
        let mut references = self.relation_references(ctx.table, &create_by.data)?;
        let none = |_: &str| Vec::new();
        references.extend(self.list_references(
            ctx.table,
            &create_by.data,
            &none,
            &HashMap::new(),
        )?);
        validate_references_belong_to_project(
            ctx.service,
            project.as_deref(),
            &references,
            Some(self.subject),
        )
        .await?;
        if let Some(slos) = self.slos {
            let values: Vec<Value> = create_by.data.get(slos).cloned().into_iter().collect();
            check_slos(ctx.service, project.as_deref(), self.subject, &values).await?;
        }
        Ok(())
    }

    async fn check_update(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let relations = self.relation_references(ctx.table, &update_by.data)?;
        let lists: Vec<&'static str> = self
            .all_lists(ctx.table)
            .into_iter()
            .map(|(column, _)| column)
            .filter(|column| {
                !list_ids(&update_by.data, column, &added_to(update_by, column)).is_empty()
            })
            .collect();
        let slo_values: Vec<Value> = self
            .slos
            .map(|slos| {
                let added = added_to(update_by, slos).into_iter().map(Value::String);
                update_by
                    .data
                    .get(slos)
                    .cloned()
                    .into_iter()
                    .chain(added)
                    .collect()
            })
            .unwrap_or_default();
        let names_slos = !slo_ids(&slo_values).is_empty();
        if relations.is_empty() && lists.is_empty() && !names_slos {
            return Ok(());
        }
        let held_to = project_write_is_held_to(&update_by.props);
        let rows = if lists.is_empty() && held_to.is_some() {
            Vec::new()
        } else {
            rows_of_update(ctx, update_by, &[], &lists).await?
        };
        let projects = held_to.map_or_else(|| distinct_projects(&rows), |project| vec![project]);
        let added = |column: &str| added_to(update_by, column);
        for project in &projects {
            if names_slos {
                check_slos(ctx.service, Some(project), self.subject, &slo_values).await?;
            }
            let held = held_ids(&rows, project, &lists);
            let mut references = relations.clone();
            references.extend(self.list_references(ctx.table, &update_by.data, &added, &held)?);
            if references.is_empty() {
                continue;
            }
            validate_references_belong_to_project(
                ctx.service,
                Some(project),
                &references,
                Some(self.subject),
            )
            .await?;
        }
        Ok(())
    }
}

/// `SloRecordReferenceValidator.getReferencedIds`: the ids the values name, each once.
fn slo_ids(values: &[Value]) -> Vec<String> {
    let mut seen = HashSet::new();
    values
        .iter()
        .flat_map(|value| match value {
            Value::Array(entries) => entries.clone(),
            Value::Null => Vec::new(),
            other => vec![other.clone()],
        })
        .filter_map(|entry| resolve_reference_id(&entry))
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty() && seen.insert(normalize(id)))
        .collect()
}

/// `SloRecordReferenceValidator.validateServiceLevelObjectivesBelongToProject`: every SLO the
/// values name is one of the project's, read pinned to it, so another project's is never read.
pub(crate) async fn check_slos(
    service: &PgService,
    project: Option<&str>,
    subject: &str,
    values: &[Value],
) -> Result<(), DbError> {
    let ids = slo_ids(values);
    let Some(project) = project.filter(|_| !ids.is_empty()) else {
        return Ok(());
    };
    let lookup: Vec<&String> = ids.iter().filter(|id| is_uuid(id)).collect();
    let mut found = HashSet::new();
    if !lookup.is_empty() {
        let query = json!({
            "_id": { "_type": "Includes", "value": lookup },
            "projectId": project,
        });
        let limit = u32::try_from(lookup.len()).unwrap_or(u32::MAX);
        let rows = find_rows(
            service,
            "ServiceLevelObjective",
            query,
            &["_id"],
            &lookup_props(),
            limit,
        )
        .await?;
        found.extend(
            rows.iter()
                .filter_map(|row| row_text(row, "_id"))
                .map(normalize),
        );
    }
    let unknown: Vec<String> = ids
        .iter()
        .filter(|id| !found.contains(&normalize(id)))
        .map(|id| format!("\"{id}\""))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    Err(DbError::BadData(format!(
        "This {subject} references Service Level Objectives that do not exist in this project: {}. Please pick SLOs from this project and try again.",
        unknown.join(", ")
    )))
}

// ---------------------------------------------------------------------------------------------
// The services that check their references with `ProjectScopedReferenceValidator`.
// ---------------------------------------------------------------------------------------------

const ON_CALL_POLICIES: (&str, &str) = ("onCallDutyPolicies", "On-Call Policy");

const ALERT: Scoped = Scoped {
    subject: "alert",
    relations: &[
        ("alertSeverity", "Alert Severity"),
        ("monitorStatusWhenThisAlertWasCreated", "Monitor Status"),
        ("monitor", "Monitor"),
    ],
    lists: &[("labels", "Label"), ON_CALL_POLICIES],
    affected: true,
    slos: Some("serviceLevelObjectives"),
};

const INCIDENT: Scoped = Scoped {
    subject: "incident",
    relations: &[
        ("incidentSeverity", "Incident Severity"),
        ("changeMonitorStatusTo", "Monitor Status"),
    ],
    lists: &[
        ("monitors", "Monitor"),
        ("labels", "Label"),
        ON_CALL_POLICIES,
        ("statusPages", "Status Page"),
    ],
    affected: true,
    slos: Some("serviceLevelObjectives"),
};

const INCIDENT_TEMPLATE: Scoped = Scoped {
    subject: "incident template",
    relations: &[
        ("initialIncidentState", "Incident State"),
        ("incidentSeverity", "Incident Severity"),
        ("changeMonitorStatusTo", "Monitor Status"),
    ],
    lists: &[
        ("monitors", "Monitor"),
        ("labels", "Label"),
        ON_CALL_POLICIES,
        ("statusPages", "Status Page"),
    ],
    affected: true,
    slos: None,
};

const MAINTENANCE_LISTS: &[(&str, &str)] = &[
    ("monitors", "Monitor"),
    ("labels", "Label"),
    ("statusPages", "Status Page"),
];

const SCHEDULED_MAINTENANCE: Scoped = Scoped {
    subject: "maintenance event",
    relations: &[("changeMonitorStatusTo", "Monitor Status")],
    lists: MAINTENANCE_LISTS,
    affected: true,
    slos: None,
};

const SCHEDULED_MAINTENANCE_TEMPLATE: Scoped = Scoped {
    subject: "scheduled maintenance template",
    relations: &[("changeMonitorStatusTo", "Monitor Status")],
    lists: MAINTENANCE_LISTS,
    affected: true,
    slos: None,
};

const MONITOR_SECRET: Scoped = Scoped {
    subject: "monitor secret",
    relations: &[],
    lists: &[("monitors", "Monitor"), ("labels", "Label")],
    affected: false,
    slos: None,
};

const ALERT_EPISODE: Scoped = Scoped {
    subject: "alert episode",
    relations: &[("alertSeverity", "Alert Severity")],
    lists: &[],
    affected: false,
    slos: None,
};

const INCIDENT_EPISODE: Scoped = Scoped {
    subject: "incident episode",
    relations: &[("incidentSeverity", "Incident Severity")],
    lists: &[],
    affected: false,
    slos: None,
};

const MONITOR_LISTS_CHECK: Scoped = Scoped {
    subject: "monitor",
    relations: &[],
    lists: &[
        ("dependsOnMonitors", "Monitor"),
        ("suppressAlertsWhenParentMonitorStatuses", "Monitor Status"),
    ],
    affected: true,
    slos: None,
};

fn scoped(table: &str) -> Option<&'static Scoped> {
    Some(match table {
        "Alert" => &ALERT,
        "AlertEpisode" => &ALERT_EPISODE,
        "Incident" => &INCIDENT,
        "IncidentEpisode" => &INCIDENT_EPISODE,
        "IncidentTemplate" => &INCIDENT_TEMPLATE,
        "MonitorSecret" => &MONITOR_SECRET,
        "ScheduledMaintenance" => &SCHEDULED_MAINTENANCE,
        "ScheduledMaintenanceTemplate" => &SCHEDULED_MAINTENANCE_TEMPLATE,
        _ => return None,
    })
}

// ---------------------------------------------------------------------------------------------
// MonitorService's template.
// ---------------------------------------------------------------------------------------------

const MONITOR_TEMPLATE_TITLE: &str = "Monitor Template";

/// MonitorService's `validateMonitorTemplateReference`: a template of the project, as the caller
/// may read it, of the monitor's type.
async fn check_monitor_template(
    service: &PgService,
    template: &str,
    project: Option<&str>,
    monitor_type: Option<&Value>,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let Some(project) = project else {
        return Err(DbError::BadData(
            "Project ID is required when linking a monitor template.".to_string(),
        ));
    };
    let query = json!({ "_id": template, "projectId": project });
    let columns = ["_id", "projectId", "monitorType"];
    let Some(template) = find_one(service, "MonitorTemplate", query, &columns, props).await? else {
        return Err(DbError::BadData(
            MONITOR_TEMPLATE_NOT_FOUND_MESSAGE.to_string(),
        ));
    };
    let template_type = template.get("monitorType").filter(|kind| !kind.is_null());
    if monitor_type.is_none_or(Value::is_null) || template_type != monitor_type {
        return Err(DbError::BadData(
            "Monitor template type must match the monitor type.".to_string(),
        ));
    }
    Ok(())
}

async fn check_monitor_create(ctx: HookContext<'_>, create_by: &CreateBy) -> Result<(), DbError> {
    let data = &create_by.data;
    if let Some(template) = named(ctx.table, data, "monitorTemplate", MONITOR_TEMPLATE_TITLE)? {
        let project = tenant(&create_by.props);
        let monitor_type = data.get("monitorType");
        check_monitor_template(
            ctx.service,
            &template,
            project.as_deref(),
            monitor_type,
            &create_by.props,
        )
        .await?;
    }
    MONITOR_LISTS_CHECK.check_create(ctx, create_by).await
}

async fn check_monitor_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let template = named(
        ctx.table,
        &update_by.data,
        "monitorTemplate",
        MONITOR_TEMPLATE_TITLE,
    )?;
    if let Some(template) = template {
        let rows = rows_of_update(ctx, update_by, &["monitorType"], &[]).await?;
        for row in &rows {
            let project = project_to_check_row_in(&update_by.props, row);
            check_monitor_template(
                ctx.service,
                &template,
                project.as_deref(),
                row.get("monitorType"),
                &update_by.props,
            )
            .await?;
        }
    }
    MONITOR_LISTS_CHECK.check_update(ctx, update_by).await
}

// ---------------------------------------------------------------------------------------------
// The SLO rules (`SloRecordSourceSettings`).
// ---------------------------------------------------------------------------------------------

const SLO_KEYS: [&str; 2] = ["serviceLevelObjectiveId", "serviceLevelObjective"];

/// `SLO_RECORD_OUTPUT_PROJECT_SCOPED_RELATION_COLUMNS`, with what a refusal calls their records.
const SLO_ROUTING_LISTS: [(&str, &str); 6] = [
    ("onCallDutyPolicies", "On-Call Policy"),
    ("incidentOnCallDutyPolicies", "On-Call Policy"),
    ("alertLabels", "Label"),
    ("incidentLabels", "Label"),
    ("alertOwnerTeams", "Team"),
    ("incidentOwnerTeams", "Team"),
];

/// `SLO_RECORD_OUTPUT_OWNER_USER_COLUMNS`.
const SLO_OWNER_USER_LISTS: [&str; 2] = ["alertOwnerUsers", "incidentOwnerUsers"];

/// The SLO a write names, under both of its names.
fn slo_values(data: &PgRow) -> Vec<Value> {
    SLO_KEYS
        .iter()
        .map(|key| data.get(*key).cloned().unwrap_or(Value::Null))
        .collect()
}

/// `readSeverityIds`: the severities a write names, under both of their names.
fn slo_rule_severities(data: &PgRow) -> Result<(Option<String>, Option<String>), DbError> {
    let alert = read_consistent(
        data,
        &["alertSeverityId", "alertSeverity"],
        "alert severity",
    )?;
    let incident = read_consistent(
        data,
        &["incidentSeverityId", "incidentSeverity"],
        "incident severity",
    )?;
    Ok((alert, incident))
}

/// `validateSeverityReferences`.
async fn check_slo_rule_severities(
    service: &PgService,
    project: Option<&str>,
    subject: &str,
    (alert, incident): &(Option<String>, Option<String>),
) -> Result<(), DbError> {
    let references: Vec<ProjectScopedReference> = [
        (alert, "Alert Severity", "AlertSeverity"),
        (incident, "Incident Severity", "IncidentSeverity"),
    ]
    .into_iter()
    .filter_map(|(id, model, target)| {
        id.as_ref()
            .map(|id| ProjectScopedReference::new(model, id.clone(), target))
    })
    .collect();
    if project.is_none() || references.is_empty() {
        return Ok(());
    }
    validate_references_belong_to_project(service, project, &references, Some(subject)).await
}

/// `getIntroducedRelationIds`: the ids a list names that the rules do not hold already, each
/// once.
fn introduced_ids(values: &[String], stored: Option<&HashSet<String>>) -> Vec<String> {
    let mut seen = HashSet::new();
    values
        .iter()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
        .filter(|id| {
            let key = normalize(id);
            !stored.is_some_and(|stored| stored.contains(&key)) && seen.insert(key)
        })
        .collect()
}

/// `validateRoutingReferences`: the lists' new records are the project's, and the owner users
/// its members.
async fn check_slo_rule_routing(
    service: &PgService,
    project: Option<&str>,
    subject: &str,
    data: &PgRow,
    added: &(dyn Fn(&str) -> Vec<String> + Sync),
    stored: Option<&HashMap<&'static str, HashSet<String>>>,
) -> Result<(), DbError> {
    let Some(project) = project else {
        return Ok(());
    };
    let mut references = Vec::new();
    for (column, model) in SLO_ROUTING_LISTS {
        let target = match column {
            "alertOwnerTeams" | "incidentOwnerTeams" => "Team",
            "alertLabels" | "incidentLabels" => "Label",
            _ => "OnCallDutyPolicy",
        };
        let ids = list_ids(data, column, &added(column));
        let stored = stored.and_then(|stored| stored.get(column));
        references.extend(
            introduced_ids(&ids, stored)
                .into_iter()
                .map(|id| ProjectScopedReference::new(model, id, target)),
        );
    }
    if !references.is_empty() {
        validate_references_belong_to_project(service, Some(project), &references, Some(subject))
            .await?;
    }
    let mut users = Vec::new();
    for column in SLO_OWNER_USER_LISTS {
        let ids = list_ids(data, column, &added(column));
        let stored = stored.and_then(|stored| stored.get(column));
        users.extend(introduced_ids(&ids, stored));
    }
    check_owner_users_are_members(service, project, subject, &users).await
}

/// `validateOwnerUsersAreProjectMembers`.
async fn check_owner_users_are_members(
    service: &PgService,
    project: &str,
    subject: &str,
    user_ids: &[String],
) -> Result<(), DbError> {
    let mut requested: Vec<(String, &String)> = Vec::new();
    for id in user_ids {
        let key = normalize(id);
        if !key.is_empty() && !requested.iter().any(|(known, _)| *known == key) {
            requested.push((key, id));
        }
    }
    if requested.is_empty() {
        return Ok(());
    }
    let ids: Vec<&&String> = requested.iter().map(|(_, id)| id).collect();
    let query = json!({ "projectId": project, "userId": { "_type": "Includes", "value": ids } });
    let memberships = find_rows(
        service,
        "TeamMember",
        query,
        &["userId"],
        &lookup_props(),
        LIMIT_PER_PROJECT,
    )
    .await?;
    let members: HashSet<String> = memberships
        .iter()
        .filter_map(|membership| row_text(membership, "userId"))
        .map(normalize)
        .collect();
    let others: Vec<String> = requested
        .iter()
        .filter(|(key, _)| !members.contains(key))
        .map(|(_, id)| format!("\"{id}\""))
        .collect();
    if others.is_empty() {
        return Ok(());
    }
    Err(DbError::BadData(format!(
        "This {subject} names owner users who are not members of this project: {}. Please pick users from this project and try again.",
        others.join(", ")
    )))
}

fn slo_rule_subject(table: &str) -> Option<&'static str> {
    match table {
        "ServiceLevelObjectiveBurnRateRule" => Some("SLO burn rate rule"),
        "ServiceLevelObjectiveErrorBudgetPolicyTier" => Some("SLO error budget policy tier"),
        _ => None,
    }
}

async fn check_slo_rule_create(
    ctx: HookContext<'_>,
    create_by: &CreateBy,
    subject: &str,
) -> Result<(), DbError> {
    let project = create_project(create_by);
    let data = &create_by.data;
    check_slos(ctx.service, project.as_deref(), subject, &slo_values(data)).await?;
    let severities = slo_rule_severities(data)?;
    check_slo_rule_severities(ctx.service, project.as_deref(), subject, &severities).await?;
    let none = |_: &str| Vec::new();
    check_slo_rule_routing(ctx.service, project.as_deref(), subject, data, &none, None).await
}

async fn check_slo_rule_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
    subject: &str,
) -> Result<(), DbError> {
    let values = slo_values(&update_by.data);
    if !slo_ids(&values).is_empty() {
        for project in projects_to_check_update_in(ctx, update_by).await? {
            check_slos(ctx.service, Some(&project), subject, &values).await?;
        }
    }
    let severities = slo_rule_severities(&update_by.data)?;
    if severities.0.is_some() || severities.1.is_some() {
        for project in projects_to_check_update_in(ctx, update_by).await? {
            check_slo_rule_severities(ctx.service, Some(&project), subject, &severities).await?;
        }
    }
    let columns: Vec<&'static str> = SLO_ROUTING_LISTS
        .iter()
        .map(|(column, _)| *column)
        .chain(SLO_OWNER_USER_LISTS)
        .filter(|column| {
            update_by
                .data
                .get(*column)
                .is_some_and(|value| !value.is_null())
                || !added_to(update_by, column).is_empty()
        })
        .collect();
    if columns.is_empty() {
        return Ok(());
    }
    let rows = rows_of_update(ctx, update_by, &[], &columns).await?;
    let added = |column: &str| added_to(update_by, column);
    for project in projects_of(&rows, &update_by.props) {
        let mut stored: HashMap<&'static str, HashSet<String>> = HashMap::new();
        for column in &columns {
            let in_column = stored.entry(column).or_default();
            let rules = rows
                .iter()
                .filter(|rule| row_text(rule, "projectId").is_none_or(|owner| owner == project));
            for rule in rules {
                let ids = rule
                    .get(*column)
                    .map(resolve_reference_ids)
                    .unwrap_or_default();
                in_column.extend(ids.iter().map(|id| normalize(id)));
            }
        }
        check_slo_rule_routing(
            ctx.service,
            Some(&project),
            subject,
            &update_by.data,
            &added,
            Some(&stored),
        )
        .await?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The other services' own checks.
// ---------------------------------------------------------------------------------------------

/// The status page rules' `assertReferencesAreInScope`: the page and the group are the
/// project's, and the group is on the page.
async fn check_status_page_rule(
    service: &PgService,
    table: &PgTableDescriptor,
    project: Option<&str>,
    page: Option<&str>,
    group: Option<&str>,
) -> Result<(), DbError> {
    let (subject, other_page) = if table.table_name == "StatusPageMonitorGroupRule" {
        (
            "status page monitor group rule",
            "The group this rule adds monitor groups to belongs to a different status page. Pick a group on the status page the rule is for.",
        )
    } else {
        (
            "status page monitor rule",
            "The group this rule adds monitors to belongs to a different status page. Pick a group on the status page the rule is for.",
        )
    };
    let references: Vec<ProjectScopedReference> = [
        (page, "Status Page", "StatusPage"),
        (group, "Status Page Group", "StatusPageGroup"),
    ]
    .into_iter()
    .filter_map(|(id, model, target)| {
        id.map(|id| ProjectScopedReference::new(model, id.to_string(), target))
    })
    .collect();
    validate_references_belong_to_project(service, project, &references, Some(subject)).await?;
    let (Some(page), Some(group)) = (page, group) else {
        return Ok(());
    };
    let query = json!({ "_id": group });
    let columns = ["_id", "statusPageId"];
    let Some(found) =
        find_one(service, "StatusPageGroup", query, &columns, &lookup_props()).await?
    else {
        return Ok(());
    };
    if row_text(&found, "statusPageId") != Some(page) {
        return Err(DbError::BadData(other_page.to_string()));
    }
    Ok(())
}

/// The SSO providers' teams (`SsoProviderTeamGrant.getTeamIds` and `findProjectTeams`).
async fn check_sso_teams(
    service: &PgService,
    project: Option<&str>,
    value: Option<&Value>,
    added: &[String],
) -> Result<(), DbError> {
    let entries: Vec<&Value> = match value {
        Some(Value::Array(entries)) => entries.iter().collect(),
        Some(Value::Null) | None => Vec::new(),
        Some(other) => vec![other],
    };
    let mut ids: Vec<String> = Vec::new();
    for entry in entries {
        let id = read(entry)
            .filter(|id| is_uuid(id))
            .ok_or_else(|| DbError::BadData(SSO_TEAMS_NOT_REFERENCES_MESSAGE.to_string()))?;
        ids.push(id.to_lowercase());
    }
    ids.extend(added.iter().map(|id| id.to_lowercase()));
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(());
    }
    let Some(project) = project else {
        return Err(DbError::BadData(
            SSO_TEAMS_WITHOUT_PROJECT_MESSAGE.to_string(),
        ));
    };
    let query = json!({ "_id": { "_type": "Includes", "value": ids }, "projectId": project });
    let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
    let teams = find_rows(service, "Team", query, &["_id"], &lookup_props(), limit).await?;
    if teams.len() != ids.len() {
        return Err(DbError::BadData(
            SSO_TEAMS_NOT_IN_PROJECT_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// TeamComplianceSettingService's `assertSeveritiesBelongToProject`, for each list of severities
/// the write names.
async fn check_compliance_severities(
    service: &PgService,
    project: &str,
    data: &PgRow,
    added: &(dyn Fn(&str) -> Vec<String> + Sync),
) -> Result<(), DbError> {
    let kinds = [
        ("incidentSeverities", "IncidentSeverity", "incident"),
        ("alertSeverities", "AlertSeverity", "alert"),
    ];
    for (list, target, kind) in kinds {
        let mut ids = list_ids(data, list, &added(list));
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            continue;
        }
        if let Some(invalid) = ids.iter().find(|id| !is_uuid(id)) {
            return Err(invalid_id_format(invalid));
        }
        let query = json!({ "_id": { "_type": "Includes", "value": ids }, "projectId": project });
        let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        let found = find_rows(service, target, query, &["_id"], &lookup_props(), limit).await?;
        if found.len() != ids.len() {
            return Err(DbError::BadData(format!(
                "One or more of the selected {kind} severities do not exist in this project."
            )));
        }
    }
    Ok(())
}

/// DatabaseServerEndpointService's `findEditableDatabaseServer`: the database, as the caller
/// may edit it in the project.
async fn check_editable_database(
    service: &PgService,
    database: &str,
    project: &str,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let target = table_named("DatabaseServer")?;
    let query = json!({ "_id": database, "projectId": project });
    let query = query.as_object().cloned().unwrap_or_default();
    let mut editing = UpdateBy::new(query, Map::new(), props.clone());
    editing.limit = 1;
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let editable = service
        .find_rows_and_hold_update_to_them(target, &mut editing, &select)
        .await?;
    if editable.is_empty() {
        return Err(DbError::NotAuthorized(
            DATABASE_NOT_EDITABLE_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// NetworkSiteService's `readStrictRelationId`: a value written under a key of the probe names
/// an id or clears it.
fn refuse_unreadable_ids(data: &PgRow, keys: &[&str], title: &str) -> Result<(), DbError> {
    for key in keys {
        let Some(value) = data.get(*key) else {
            continue;
        };
        let clears = value.is_null() || value.as_str() == Some("");
        if !clears && read(value).is_none() {
            return Err(DbError::BadData(format!(
                "{key} must contain a valid {title} ID."
            )));
        }
    }
    Ok(())
}

/// A template read as the caller; `refusal` unless it is one of the project's.
async fn check_template_read_by_caller(
    service: &PgService,
    target: &str,
    id: &str,
    project: &str,
    props: &InteractionProps,
    refusal: &str,
) -> Result<(), DbError> {
    let query = json!({ "_id": id });
    let template = find_one(service, target, query, &["_id", "projectId"], props).await?;
    if template.is_some_and(|template| row_text(&template, "projectId") == Some(project)) {
        return Ok(());
    }
    Err(DbError::BadData(refusal.to_string()))
}

/// NetworkDeviceAutoImportRuleService's `validateMonitorTemplateSelection`, as far as it holds
/// the template to the project and the caller.
async fn check_import_rule_monitor_template(
    service: &PgService,
    template: &str,
    project: Option<&str>,
    is_exclusion: bool,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if is_exclusion {
        return Err(DbError::BadData(
            "Exclusion rules cannot select a monitor template.".to_string(),
        ));
    }
    let Some(project) = project else {
        return Err(DbError::BadData(
            "A project is required when selecting a monitor template.".to_string(),
        ));
    };
    if !props.is_root && !props.is_master_admin {
        check_table_level_permissions(&MONITOR, props, DatabaseRequestType::Create)?;
        check_table_level_block_permissions(&MONITOR, props, DatabaseRequestType::Create)?;
    }
    check_template_read_by_caller(
        service,
        "MonitorTemplate",
        template,
        project,
        props,
        MONITOR_TEMPLATE_NOT_FOUND_MESSAGE,
    )
    .await
}

/// `validateOidTemplateSelection`.
async fn check_import_rule_oid_template(
    service: &PgService,
    template: &str,
    project: Option<&str>,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let Some(project) = project else {
        return Ok(());
    };
    check_template_read_by_caller(
        service,
        "NetworkDeviceOidTemplate",
        template,
        project,
        props,
        OID_TEMPLATE_NOT_FOUND_MESSAGE,
    )
    .await
}

/// KubernetesClusterService's `validateAiAccessBindingsBelongToProject`, for the Runner.
async fn check_runner(
    service: &PgService,
    runner: &str,
    project: Option<&str>,
) -> Result<(), DbError> {
    let Some(project) = project else {
        return Err(DbError::BadData(
            RUNNER_PROJECT_UNRESOLVED_MESSAGE.to_string(),
        ));
    };
    check_in_project(
        service,
        "Runner",
        runner,
        project,
        RUNNER_NOT_IN_PROJECT_MESSAGE,
    )
    .await
}

/// NetworkSiteAssignmentRuleService's `assertSiteBelongsToProject`: a site of no project
/// passes.
async fn check_site(service: &PgService, site: &str, project: &str) -> Result<(), DbError> {
    let query = json!({ "_id": site });
    let columns = ["_id", "projectId"];
    let found = find_one(service, "NetworkSite", query, &columns, &lookup_props()).await?;
    let in_project = found
        .is_some_and(|found| row_text(&found, "projectId").is_none_or(|owner| owner == project));
    if in_project {
        return Ok(());
    }
    Err(DbError::BadData(
        NETWORK_SITE_NOT_IN_PROJECT_MESSAGE.to_string(),
    ))
}

/// TelemetryIngestionTeamLabelBudgetService's `readTargetId`: the id column, else the relation.
fn budget_target(data: &PgRow, id_column: &str, relation: &str) -> Option<String> {
    let value = data
        .get(id_column)
        .filter(|value| !value.is_null())
        .or_else(|| data.get(relation))?;
    read(value).filter(|id| is_uuid(id))
}

/// PacketCaptureService's checks of the probe and the network device a capture names.
async fn check_packet_capture(
    ctx: HookContext<'_>,
    data: &PgRow,
    project: Option<&str>,
) -> Result<(), DbError> {
    let not_found = || DbError::BadData(PACKET_CAPTURE_PROBE_NOT_FOUND_MESSAGE.to_string());
    if let Some(probe) = named(ctx.table, data, "probe", "Probe")? {
        let project = project.ok_or_else(not_found)?;
        let facts = read_probe(ctx.service, &probe)
            .await?
            .ok_or_else(not_found)?;
        if facts.is_global || facts.project.is_none() {
            return Err(DbError::BadData(
                PACKET_CAPTURE_GLOBAL_PROBE_MESSAGE.to_string(),
            ));
        }
        if facts.project.as_deref() != Some(project) {
            return Err(not_found());
        }
    }
    let Some(device) = named(ctx.table, data, "networkDevice", "Network Device")? else {
        return Ok(());
    };
    let project = project.ok_or_else(not_found)?;
    let query = json!({ "_id": device });
    let columns = ["_id", "projectId"];
    let found = find_one(
        ctx.service,
        "NetworkDevice",
        query,
        &columns,
        &lookup_props(),
    )
    .await?;
    if found.is_some_and(|found| row_text(&found, "projectId") == Some(project)) {
        return Ok(());
    }
    Err(DbError::BadData(
        PACKET_CAPTURE_DEVICE_NOT_FOUND_MESSAGE.to_string(),
    ))
}

/// A collector's table: the rule its probe answers to, the relation the probe is written under
/// and its title, and, for a connection test, what it tests and the words when that is not the
/// project's.
struct CollectorTable {
    collector: Collector,
    probe: (&'static str, &'static str),
    tested: Option<(&'static str, &'static str, &'static str)>,
}

fn collector_table(table: &str) -> Option<CollectorTable> {
    let collection_probe = ("collectionProbe", "Collection Probe");
    let probe = ("probe", "Probe");
    Some(match table {
        "Host" => CollectorTable {
            collector: HOST_COLLECTOR,
            probe: ("collectionProbe", "collection probe"),
            tested: None,
        },
        "HostConnectionTest" => CollectorTable {
            collector: HOST_COLLECTOR,
            probe: ("probe", "probe"),
            tested: Some(("host", "host", "The selected host does not exist.")),
        },
        "OpenStackCloud" => CollectorTable {
            collector: OPENSTACK_COLLECTOR,
            probe: collection_probe,
            tested: None,
        },
        "OpenStackCloudCheck" => CollectorTable {
            collector: OPENSTACK_COLLECTOR,
            probe,
            tested: Some((
                "openStackCloud",
                "OpenStack Cloud",
                "OpenStack cloud not found.",
            )),
        },
        "OpenStackCloudConnectionTest" => CollectorTable {
            collector: OPENSTACK_COLLECTOR,
            probe,
            tested: Some(("openStackCloud", "OpenStack Cloud", "Cloud not found.")),
        },
        "StorageArrayConnection" => CollectorTable {
            collector: STORAGE_ARRAY_COLLECTOR,
            probe: collection_probe,
            tested: None,
        },
        "StorageArrayConnectionTest" => CollectorTable {
            collector: STORAGE_ARRAY_COLLECTOR,
            probe,
            tested: Some((
                "storageArrayConnection",
                "Connection",
                "Connection not found.",
            )),
        },
        "VMwareVCenter" => CollectorTable {
            collector: VMWARE_COLLECTOR,
            probe: collection_probe,
            tested: None,
        },
        "VMwareVCenterConnectionTest" => CollectorTable {
            collector: VMWARE_COLLECTOR,
            probe,
            tested: Some(("vmwareVCenter", "vCenter", "vCenter not found.")),
        },
        "XcpNgConnection" => CollectorTable {
            collector: XCP_NG_COLLECTOR,
            probe: collection_probe,
            tested: None,
        },
        "XcpNgConnectionTest" => CollectorTable {
            collector: XCP_NG_COLLECTOR,
            probe,
            tested: Some((
                "xcpNgConnection",
                "XCP-ng Connection",
                "XCP-ng connection not found.",
            )),
        },
        _ => return None,
    })
}

// ---------------------------------------------------------------------------------------------
// Each service's own check, on a create and on an update.
// ---------------------------------------------------------------------------------------------

/// Each Node service's own check, on a create, of the references `takeover` says it takes
/// over.
pub(crate) async fn check_create(
    ctx: HookContext<'_>,
    takeover: &Takeover,
    create_by: &CreateBy,
) -> Result<(), DbError> {
    let table = ctx.table;
    let write = ProjectReferenceWrite {
        kind: ReferenceWriteKind::Create,
        props: &create_by.props,
    };
    if !takeover.applies_to(write) {
        return Ok(());
    }
    if let Some(scoped) = scoped(table.table_name) {
        return scoped.check_create(ctx, create_by).await;
    }
    if let Some(subject) = slo_rule_subject(table.table_name) {
        return check_slo_rule_create(ctx, create_by, subject).await;
    }
    if let Some(collector) = collector_table(table.table_name) {
        return check_collector_create(ctx, create_by, &collector).await;
    }
    let data = &create_by.data;
    let props = &create_by.props;
    let project = create_project(create_by);
    let service = ctx.service;
    match table.table_name {
        "Monitor" => check_monitor_create(ctx, create_by).await,
        "ServiceLevelObjectiveMonitorRule" => {
            check_slos(
                service,
                project.as_deref(),
                "SLO monitor rule",
                &slo_values(data),
            )
            .await
        }
        "AlertEpisodeMember" | "IncidentEpisodeMember" => {
            check_episode_member(ctx, create_by, project.as_deref()).await
        }
        "IncidentAlert" => check_incident_alert(ctx, create_by, project.as_deref()).await,
        "DatabaseServerEndpoint" => {
            let database = named(table, data, "databaseServer", "database")?;
            match (database, project) {
                (Some(database), Some(project)) if !props.is_root => {
                    check_editable_database(service, &database, &project, props).await
                }
                _ => Ok(()),
            }
        }
        "VMwareHealthRuleOverride" => {
            let Some(vcenter) = named(table, data, "vmwareVCenter", "vCenter")? else {
                return Ok(());
            };
            let refusal =
                || DbError::BadData(VMWARE_HEALTH_RULE_OVERRIDE_VCENTER_ERROR.to_string());
            let project = project.ok_or_else(refusal)?;
            let query = json!({ "_id": vcenter, "projectId": project });
            find_one(service, "VMwareVCenter", query, &["_id"], props)
                .await?
                .map(|_| ())
                .ok_or_else(refusal)
        }
        "NetworkDeviceAutoImportRule" => {
            let monitor_template = named(table, data, "monitorTemplate", "Monitor Template")?;
            if let Some(template) = monitor_template {
                let is_exclusion = data.get("isExclusion") == Some(&Value::Bool(true));
                check_import_rule_monitor_template(
                    service,
                    &template,
                    project.as_deref(),
                    is_exclusion,
                    props,
                )
                .await?;
            }
            let oid_template = named(table, data, "oidTemplate", "OID Collection Template")?;
            match oid_template {
                Some(template) => {
                    check_import_rule_oid_template(service, &template, project.as_deref(), props)
                        .await
                }
                None => Ok(()),
            }
        }
        "KubernetesCluster" => match named(table, data, "aiAccessRunner", "AI access Runner")? {
            Some(runner) => check_runner(service, &runner, project.as_deref()).await,
            None => Ok(()),
        },
        "NetworkSiteAssignmentRule" => {
            let site = named(table, data, "site", "Network Site")?;
            match (site, project) {
                (Some(site), Some(project)) => check_site(service, &site, &project).await,
                _ => Ok(()),
            }
        }
        "TelemetryIngestionTeamLabelBudget" => {
            let Some(project) = project else {
                return Ok(());
            };
            let targets = [
                ("teamId", "team", "Team", TEAM_NOT_IN_PROJECT_MESSAGE),
                ("labelId", "label", "Label", LABEL_NOT_IN_PROJECT_MESSAGE),
            ];
            for (id_column, relation, target, refusal) in targets {
                if let Some(id) = budget_target(data, id_column, relation) {
                    check_in_project(service, target, &id, &project, refusal).await?;
                }
            }
            Ok(())
        }
        "StatusPageMonitorRule" | "StatusPageMonitorGroupRule" => {
            let page = named(table, data, "statusPage", "Status Page")?;
            let group = named(table, data, "statusPageGroup", "Status Page Group")?;
            let Some(page) = page else {
                return Ok(());
            };
            check_status_page_rule(
                service,
                table,
                project.as_deref(),
                Some(&page),
                group.as_deref(),
            )
            .await
        }
        "TeamComplianceSetting" => match project {
            Some(project) => {
                check_compliance_severities(service, &project, data, &|_| Vec::new()).await
            }
            None => Ok(()),
        },
        "ProjectOIDC" | "ProjectSSO" => {
            check_sso_teams(service, project.as_deref(), data.get("teams"), &[]).await
        }
        "PacketCapture" => check_packet_capture(ctx, data, project.as_deref()).await,
        "MonitorProbe" | "NetworkDevice" | "NetworkSite" => {
            if table.table_name == "NetworkSite" {
                refuse_unreadable_ids(data, &relation_keys(table, "probe"), "Probe")?;
            }
            let probe = named(table, data, "probe", "Probe")?;
            match (probe, project) {
                (Some(probe), Some(project)) => {
                    check_attachable_probe(service, &probe, &project).await
                }
                _ => Ok(()),
            }
        }
        // TeamMember: the person a membership invites is not a member until it exists; the
        // invitation itself (TeamMemberService.onBeforeCreate) decides who may be invited.
        _ => Ok(()),
    }
}

/// The episode a person adds a record to and the record, as the person may read them
/// (AlertEpisodeMemberService's and IncidentEpisodeMemberService's
/// `checkCallerCanSeeBothEnds`).
async fn check_episode_member(
    ctx: HookContext<'_>,
    create_by: &CreateBy,
    project: Option<&str>,
) -> Result<(), DbError> {
    let (episode, record, kind) = if ctx.table.table_name == "AlertEpisodeMember" {
        (
            ("alertEpisode", "The episode to add the alert to does not exist in this project, or you do not have access to it."),
            ("alert", "The alert to add does not exist in this project, or you do not have access to it."),
            privacy::ALERT_EPISODE,
        )
    } else {
        (
            ("incidentEpisode", "The episode to add the incident to does not exist in this project, or you do not have access to it."),
            ("incident", "The incident to add does not exist in this project, or you do not have access to it."),
            privacy::INCIDENT_EPISODE,
        )
    };
    let episode_id = named(ctx.table, &create_by.data, episode.0, "episode")?;
    let record_id = named(ctx.table, &create_by.data, record.0, record.0)?;
    let Some(project) = project else {
        return Ok(());
    };
    let props = &create_by.props;
    if let Some(id) = episode_id {
        let target = target_of(ctx.table, episode.0)?;
        check_readable_by_caller(ctx.service, target, &id, project, props, episode.1).await?;
        // assertEpisodeReached: a private episode is added to only through the teams that own
        // it, and the people named as its owners.
        let refusal = format!(
            "You do not have permission to add {}s to this episode. {PRIVATE_WRITE_REASON}",
            record.0
        );
        check_reached(ctx, kind, &id, props, refusal).await?;
    }
    if let Some(id) = record_id {
        let target = target_of(ctx.table, record.0)?;
        check_readable_by_caller(ctx.service, target, &id, project, props, record.1).await?;
    }
    Ok(())
}

/// Node's `PrivateRecordWriteCheck.reaches`, refused in `refusal`: a create of `ctx.table`, a
/// part of the private record `id` of `kind`, reaches it only through the teams that own it
/// and the people named as its owners.
async fn check_reached(
    ctx: HookContext<'_>,
    kind: PrivateRecordKind,
    id: &str,
    props: &InteractionProps,
    refusal: String,
) -> Result<(), DbError> {
    let record = validate_uuid(id)?;
    let create = DatabaseRequestType::Create;
    if ctx
        .service
        .private_record_reached(ctx.table, create, record, kind, props)
        .await?
    {
        return Ok(());
    }
    Err(DbError::NotAuthorized(refusal))
}

/// IncidentAlertService's check of the incident and the alert a link names: as the person may
/// read them, then held to the project for everyone.
async fn check_incident_alert(
    ctx: HookContext<'_>,
    create_by: &CreateBy,
    project: Option<&str>,
) -> Result<(), DbError> {
    let incident = named(ctx.table, &create_by.data, "incident", "incident")?;
    let alert = named(ctx.table, &create_by.data, "alert", "alert")?;
    let Some(project) = project else {
        return Ok(());
    };
    if !create_by.props.is_root {
        let reads = [
            (
                incident.as_deref(),
                "Incident",
                "The incident to link does not exist in this project, or you do not have access to it.",
            ),
            (
                alert.as_deref(),
                "Alert",
                "The alert to link does not exist in this project, or you do not have access to it.",
            ),
        ];
        for (id, target, refusal) in reads {
            if let Some(id) = id {
                check_readable_by_caller(
                    ctx.service,
                    target,
                    id,
                    project,
                    &create_by.props,
                    refusal,
                )
                .await?;
            }
        }
        // A link is as much a part of the alert as of the incident: a private alert is linked
        // only with the permission of a team that owns it, or of a person who does. The
        // incident's side is held by its own parent rule, in PgService.
        if let Some(alert) = alert.as_deref() {
            let refusal = format!(
                "You do not have permission to link this alert to an incident. {}",
                private_parent_write_reason("alert")
            );
            check_reached(ctx, privacy::ALERT, alert, &create_by.props, refusal).await?;
        }
    }
    let references: Vec<ProjectScopedReference> = [(incident, "Incident"), (alert, "Alert")]
        .into_iter()
        .filter_map(|(id, model)| id.map(|id| ProjectScopedReference::new(model, id, model)))
        .collect();
    validate_references_belong_to_project(
        ctx.service,
        Some(project),
        &references,
        Some("incident alert link"),
    )
    .await
}

/// A collector's probe, and a connection test's tested connection, on a create.
async fn check_collector_create(
    ctx: HookContext<'_>,
    create_by: &CreateBy,
    collector: &CollectorTable,
) -> Result<(), DbError> {
    let data = &create_by.data;
    let probe = named(ctx.table, data, collector.probe.0, collector.probe.1)?;
    let tested = collector
        .tested
        .map(|(relation, title, refusal)| {
            named(ctx.table, data, relation, title).map(|id| (relation, id, refusal))
        })
        .transpose()?;
    let Some(project) = create_project(create_by) else {
        return Ok(());
    };
    if let Some(probe) = probe {
        check_collecting_probe(ctx.service, &probe, &project, collector.collector).await?;
    }
    if let Some((relation, Some(id), refusal)) = tested {
        let target = target_of(ctx.table, relation)?;
        check_in_project(ctx.service, target, &id, &project, refusal).await?;
    }
    Ok(())
}

/// Each Node service's own check, on an update, of the references it takes over: what the
/// update names, in each project whose rows it writes.
pub(crate) async fn check_update(
    ctx: HookContext<'_>,
    takeover: &Takeover,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let table = ctx.table;
    let write = ProjectReferenceWrite {
        kind: ReferenceWriteKind::Update,
        props: &update_by.props,
    };
    if !takeover.applies_to(write) {
        return Ok(());
    }
    if let Some(scoped) = scoped(table.table_name) {
        return scoped.check_update(ctx, update_by).await;
    }
    if let Some(subject) = slo_rule_subject(table.table_name) {
        return check_slo_rule_update(ctx, update_by, subject).await;
    }
    let service = ctx.service;
    match table.table_name {
        "Monitor" => check_monitor_update(ctx, update_by).await,
        "NetworkDeviceAutoImportRule" => {
            let data = update_by.data.clone();
            let props = update_by.props.clone();
            if let Some(template) = named(table, &data, "oidTemplate", "OID Collection Template")? {
                check_import_rule_oid_template(
                    service,
                    &template,
                    tenant(&props).as_deref(),
                    &props,
                )
                .await?;
            }
            let Some(template) = named(table, &data, "monitorTemplate", "Monitor Template")? else {
                return Ok(());
            };
            let rows = rows_of_update(ctx, update_by, &["isExclusion"], &[]).await?;
            for row in &rows {
                let project =
                    tenant(&props).or_else(|| row_text(row, "projectId").map(String::from));
                let is_exclusion = data.get("isExclusion").or_else(|| row.get("isExclusion"))
                    == Some(&Value::Bool(true));
                check_import_rule_monitor_template(
                    service,
                    &template,
                    project.as_deref(),
                    is_exclusion,
                    &props,
                )
                .await?;
            }
            Ok(())
        }
        "KubernetesCluster" => {
            let Some(runner) = named(table, &update_by.data, "aiAccessRunner", "AI access Runner")?
            else {
                return Ok(());
            };
            let projects = projects_to_check_update_in(ctx, update_by).await?;
            if projects.is_empty() {
                return check_runner(service, &runner, None).await;
            }
            for project in projects {
                check_runner(service, &runner, Some(&project)).await?;
            }
            Ok(())
        }
        "NetworkSiteAssignmentRule" => {
            let Some(site) = named(table, &update_by.data, "site", "Network Site")? else {
                return Ok(());
            };
            let rows = rows_of_update(ctx, update_by, &[], &[]).await?;
            for project in distinct_projects(&rows) {
                check_site(service, &site, &project).await?;
            }
            Ok(())
        }
        "StatusPageMonitorRule" | "StatusPageMonitorGroupRule" => {
            let Some(group) = named(
                table,
                &update_by.data,
                "statusPageGroup",
                "Status Page Group",
            )?
            else {
                return Ok(());
            };
            let rows = rows_of_update(ctx, update_by, &["statusPageId"], &[]).await?;
            for row in &rows {
                let project = project_to_check_row_in(&update_by.props, row);
                check_status_page_rule(
                    service,
                    table,
                    project.as_deref(),
                    row_text(row, "statusPageId"),
                    Some(&group),
                )
                .await?;
            }
            Ok(())
        }
        "TeamComplianceSetting" => {
            let names = ["incidentSeverities", "alertSeverities"]
                .iter()
                .any(|list| {
                    !list_ids(&update_by.data, list, &added_to(update_by, list)).is_empty()
                });
            if !names {
                return Ok(());
            }
            let rows = rows_of_update(ctx, update_by, &[], &[]).await?;
            let added = |list: &str| added_to(update_by, list);
            for project in distinct_projects(&rows) {
                check_compliance_severities(service, &project, &update_by.data, &added).await?;
            }
            Ok(())
        }
        "ProjectOIDC" | "ProjectSSO" => {
            let added = added_to(update_by, "teams");
            let teams = update_by.data.get("teams").cloned();
            if teams.as_ref().is_none_or(Value::is_null) && added.is_empty() {
                return Ok(());
            }
            let rows = rows_of_update(ctx, update_by, &[], &[]).await?;
            for row in &rows {
                let project = row_text(row, "projectId");
                check_sso_teams(service, project, teams.as_ref(), &added).await?;
            }
            Ok(())
        }
        "NetworkDevice" | "NetworkSite" => {
            let keys = relation_keys(table, "probe");
            if table.table_name == "NetworkSite" {
                refuse_unreadable_ids(&update_by.data, &keys, "Probe")?;
            }
            let Some(probe) = named(table, &update_by.data, "probe", "Probe")? else {
                return Ok(());
            };
            let rows = rows_of_update(ctx, update_by, &[], &[]).await?;
            for project in distinct_projects(&rows) {
                check_attachable_probe(service, &probe, &project).await?;
            }
            Ok(())
        }
        name => {
            let Some(collector) = collector_table(name) else {
                // The rest take no update of what they check (OneUptime's own excepted): a
                // connection test's probe and what it tests, a capture's probe and device, an
                // override's vCenter, a budget's team or label, a membership's person.
                return Ok(());
            };
            let (relation, title) = collector.probe;
            if !is_present(&update_by.data, &relation_keys(table, relation)) {
                return Ok(());
            }
            let Some(probe) = named(table, &update_by.data, relation, title)? else {
                return Ok(());
            };
            let rows = rows_of_update(ctx, update_by, &[], &[]).await?;
            for project in distinct_projects(&rows) {
                check_collecting_probe(service, &probe, &project, collector.collector).await?;
            }
            Ok(())
        }
    }
}

/// The base hooks of every table whose Node service checks some of its references itself: it
/// says which (`relations_checked_by_service`, `lists_checked_by_service`), and checks them as
/// the service does, after the project check.
#[derive(Debug, Clone, Copy)]
pub struct ServiceReferenceHooks {
    takeover: &'static Takeover,
}

#[async_trait]
impl ModelHooks for ServiceReferenceHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        check_create(ctx, self.takeover, &create_by).await?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_update(ctx, self.takeover, &mut update_by).await?;
        Ok(OnUpdate::new(update_by))
    }

    fn relations_checked_by_service(&self, write: ProjectReferenceWrite<'_>) -> Vec<&'static str> {
        if self.takeover.applies_to(write) {
            self.takeover.relations.to_vec()
        } else {
            Vec::new()
        }
    }

    fn lists_checked_by_service(&self, write: ProjectReferenceWrite<'_>) -> Vec<&'static str> {
        if self.takeover.applies_to(write) {
            self.takeover.lists.to_vec()
        } else {
            Vec::new()
        }
    }
}

/// Whether `table_name` has a service-level reference check entry in `TAKEOVERS`.
pub fn has_takeover(table_name: &str) -> bool {
    takeover_for(table_name).is_some()
}

/// Looks up the `Takeover` entry for `table_name`, if any.
pub(crate) fn takeover_for(table_name: &str) -> Option<&'static Takeover> {
    TAKEOVERS.iter().find(|entry| entry.table == table_name)
}

/// Runs the service's own create-time reference check (`ServiceReferenceHooks::on_before_create`)
/// for `ctx.table` on `create_by` (#14245).
///
/// A table whose own `on_before_create` fills in references before checking them (such as
/// `Incident` applying an `IncidentTemplate` before taking its incident number) overrides
/// `ModelHooks::takes_over_base_on_before_create` to return `true` and calls this function once
/// template defaults are applied. No-op for tables not in `TAKEOVERS`.
pub async fn check_create_for_table(
    ctx: HookContext<'_>,
    create_by: &CreateBy,
) -> Result<(), DbError> {
    let Some(takeover) = takeover_for(ctx.table.table_name) else {
        return Ok(());
    };
    check_create(ctx, takeover, create_by).await
}

/// Runs the service's own update-time reference check for `ctx.table` on `update_by`.
/// No-op for tables not in `TAKEOVERS`.
pub async fn check_update_for_table(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let Some(takeover) = takeover_for(ctx.table.table_name) else {
        return Ok(());
    };
    check_update(ctx, takeover, update_by).await
}

/// Puts each service's own reference checks under its table's own hooks in `registry`.
pub fn register_service_reference_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    for takeover in &TAKEOVERS {
        registry.register_base(takeover.table, Arc::new(ServiceReferenceHooks { takeover }))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::project_reference_table;

    type TestResult = Result<(), String>;

    fn data(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn each_takeover_is_one_node_leaves_to_its_service() -> TestResult {
        let tables: Vec<&str> = TAKEOVERS.iter().map(|takeover| takeover.table).collect();
        let mut sorted = tables.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted, tables);
        for entry in &TAKEOVERS {
            let table = find_table(entry.table).ok_or(entry.table)?;
            let checked = project_reference_table(entry.table).ok_or(entry.table)?;
            for (columns, is_list) in [(entry.relations, false), (entry.lists, true)] {
                for column in columns {
                    let relation = find_relation(table, column).ok_or(*column)?;
                    assert_eq!(relation.join_column.is_none(), is_list, "{column}");
                    assert!(checked.checked_by_service.contains(column), "{column}");
                }
            }
            assert_eq!(takeover(entry.table), Some(entry));
        }
        assert_eq!(takeover("Label"), None);
        Ok(())
    }

    #[test]
    fn a_relation_or_a_table_oneuptime_lacks_is_a_database_error() -> TestResult {
        let alerts = find_table("Alert").ok_or("Alert")?;
        assert_eq!(target_of(alerts, "alertSeverity"), Ok("AlertSeverity"));
        assert_eq!(
            target_of(alerts, "nope"),
            Err(DbError::Database("Alert has no relation nope.".to_string()))
        );
        assert_eq!(
            table_named("Alert").map(|table| table.table_name),
            Ok("Alert")
        );
        assert_eq!(
            table_named("Nope").err(),
            Some(DbError::Database(
                "Nope is not a table OneUptime has.".to_string()
            ))
        );
        Ok(())
    }

    #[test]
    fn a_takeover_holds_on_the_writes_node_says() {
        let person = InteractionProps::for_user(
            "33333333-3333-4333-8333-333333333333",
            Some("11111111-1111-4111-8111-111111111111"),
        );
        let root = InteractionProps::root();
        let write = |kind, props| ProjectReferenceWrite { kind, props };
        let on = |on: TakenOverOn| {
            [
                (ReferenceWriteKind::Create, &person),
                (ReferenceWriteKind::Create, &root),
                (ReferenceWriteKind::Update, &person),
                (ReferenceWriteKind::Update, &root),
            ]
            .map(|(kind, props)| {
                Takeover::new("Alert", &[], &[], on).applies_to(write(kind, props))
            })
        };
        assert_eq!(on(TakenOverOn::EveryWrite), [true, true, true, true]);
        assert_eq!(on(TakenOverOn::Creates), [true, true, false, false]);
        assert_eq!(on(TakenOverOn::PersonCreates), [true, false, false, false]);
        let hooks = ServiceReferenceHooks {
            takeover: takeover("MonitorProbe").unwrap_or(&TAKEOVERS[0]),
        };
        let create = write(ReferenceWriteKind::Create, &person);
        let update = write(ReferenceWriteKind::Update, &person);
        assert_eq!(hooks.relations_checked_by_service(create), vec!["probe"]);
        assert!(hooks.relations_checked_by_service(update).is_empty());
        assert!(hooks.lists_checked_by_service(create).is_empty());
        let hooks = ServiceReferenceHooks {
            takeover: takeover("MonitorSecret").unwrap_or(&TAKEOVERS[0]),
        };
        assert_eq!(
            hooks.lists_checked_by_service(update),
            vec!["monitors", "labels"]
        );
        let hooks = ServiceReferenceHooks {
            takeover: takeover("IncidentAlert").unwrap_or(&TAKEOVERS[0]),
        };
        assert!(hooks.lists_checked_by_service(update).is_empty());
    }

    #[test]
    fn ids_are_read_and_refused_as_node_reads_them() {
        assert!(is_uuid("550E8400-e29b-41d4-a716-446655440000"));
        assert!(!is_uuid("550e8400e29b41d4a716446655440000"));
        assert!(!is_uuid("550e8400-e29b-41d4-a716-44665544000g"));
        assert!(!is_uuid("nope"));
        let refusal = |shown: &str| {
            DbError::BadData(format!(
                "Invalid ID format: \"{shown}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\")."
            ))
        };
        assert_eq!(invalid_id_format("nope"), refusal("nope"));
        let (long, faces) = ("x".repeat(81), "\u{1f600}".repeat(41));
        let shown = format!("{}\u{2026}", "x".repeat(80));
        assert_eq!(invalid_id_format(&long), refusal(&shown));
        assert_eq!(invalid_id_format(&long[..80]), refusal(&long[..80]));
        let shown = format!("{}\u{2026}", "\u{1f600}".repeat(40));
        assert_eq!(invalid_id_format(&faces), refusal(&shown));

        let stored: HashSet<String> = ["aa".to_string()].into();
        let named = [
            "AA".to_string(),
            " bb ".to_string(),
            "BB".to_string(),
            String::new(),
        ];
        assert_eq!(introduced_ids(&named, Some(&stored)), vec!["bb"]);
        assert_eq!(introduced_ids(&named, None), vec!["AA", "bb"]);

        let values = [json!([{ "_id": "A" }, "a", null]), json!("b"), Value::Null];
        assert_eq!(slo_ids(&values), vec!["A", "b"]);

        let rows = [
            data(json!({ "projectId": "P", "labels": [{ "_id": "L1" }, { "_id": "L2" }] })),
            data(json!({ "projectId": "p", "labels": [{ "_id": "l2" }] })),
            data(json!({ "projectId": "Q", "labels": [{ "_id": "L1" }] })),
        ];
        let held = held_ids(&rows, "P", &["labels"]);
        assert_eq!(held.get("labels"), Some(&["l2".to_string()].into()));
        assert_eq!(
            held_ids(&rows, "R", &["labels"]).get("labels"),
            Some(&HashSet::new())
        );
        assert_eq!(distinct_projects(&rows), vec!["P", "Q"]);

        let keys = ["probeId", "probe"];
        assert!(refuse_unreadable_ids(
            &data(json!({ "probeId": null, "probe": "" })),
            &keys,
            "Probe"
        )
        .is_ok());
        assert_eq!(
            refuse_unreadable_ids(&data(json!({ "probe": 7 })), &keys, "Probe"),
            Err(DbError::BadData(
                "probe must contain a valid Probe ID.".to_string()
            ))
        );

        let team = "66666666-6666-4666-8666-666666666666";
        let budget = data(json!({ "teamId": null, "team": { "_id": team }, "labelId": "nope" }));
        assert_eq!(
            budget_target(&budget, "teamId", "team"),
            Some(team.to_string())
        );
        assert_eq!(budget_target(&budget, "labelId", "label"), None);
    }

    #[test]
    fn an_update_is_checked_in_the_project_node_checks_it_in() {
        let tenant_id = "11111111-1111-4111-8111-111111111111";
        let person =
            InteractionProps::for_user("33333333-3333-4333-8333-333333333333", Some(tenant_id));
        let mut across = person.clone();
        across.is_multi_tenant_request = true;
        let mut root_in_project = InteractionProps::root();
        root_in_project.tenant_id = Some(tenant_id.to_string());
        let row = data(json!({ "projectId": "P" }));
        let no_project = data(json!({}));
        assert_eq!(
            project_to_check_row_in(&person, &row).as_deref(),
            Some(tenant_id)
        );
        assert_eq!(project_to_check_row_in(&across, &row).as_deref(), Some("P"));
        assert_eq!(
            project_to_check_row_in(&root_in_project, &row).as_deref(),
            Some("P")
        );
        assert_eq!(
            project_to_check_row_in(&root_in_project, &no_project).as_deref(),
            Some(tenant_id)
        );
        assert_eq!(
            project_to_check_row_in(&InteractionProps::root(), &no_project),
            None
        );
        assert_eq!(
            projects_of(std::slice::from_ref(&row), &person),
            vec![tenant_id]
        );
        assert_eq!(projects_of(&[row], &root_in_project), vec!["P"]);
    }
}
