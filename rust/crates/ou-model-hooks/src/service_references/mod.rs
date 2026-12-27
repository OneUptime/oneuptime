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

pub(super) use async_trait::async_trait;
pub(super) use ou_db_pg::query::validate_uuid;
pub(super) use ou_db_pg::record_privacy::{
    self as privacy, private_parent_write_reason, PrivateRecordKind, PRIVATE_WRITE_REASON,
};
pub(super) use ou_db_pg::relation_id::{is_present, read, read_consistent};
pub(super) use ou_db_pg::table_permission::{
    check_table_level_block_permissions, check_table_level_permissions, MONITOR,
};
pub(super) use ou_db_pg::{
    find_relation, find_table, resolve_reference_id, resolve_reference_ids,
    validate_references_belong_to_project, CreateBy, DatabaseRequestType, DbError, HookContext,
    HookRegistryError, InteractionProps, ModelHooks, OnCreate, OnUpdate, PgHookRegistry, PgRow,
    PgService, ProjectReferenceWrite, ProjectScopedReference, ReferenceWriteKind, UpdateBy,
};
pub(super) use ou_schema_ir::PgTableDescriptor;
pub(super) use ou_wire::LIMIT_PER_PROJECT;
pub(super) use serde_json::{json, Map, Value};
pub(super) use std::collections::{HashMap, HashSet};
pub(super) use std::sync::Arc;

mod monitor_parents;
mod scoped_services;
mod service_checks;
#[cfg(test)]
mod tests;

pub use monitor_parents::monitor_depends_on_sql;
use scoped_services::*;
pub use service_checks::*;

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

/// The tenant of `props`, if any, in small letters as the records have it.
fn tenant(props: &InteractionProps) -> Option<String> {
    props.normalized_tenant_id()
}

/// The project a create is made in: the request's, else the one it names. In small letters.
pub(crate) fn create_project(create_by: &CreateBy) -> Option<String> {
    let named = || create_by.data.get("projectId").and_then(read);
    tenant(&create_by.props).or_else(|| named().map(|project| normalize(&project)))
}

/// Node's `DatabaseService.getProjectWriteIsHeldTo`: the project a caller who writes only their
/// project's rows writes in.
fn project_write_is_held_to(props: &InteractionProps) -> Option<String> {
    tenant(props)
        .filter(|_| !props.is_multi_tenant_request && !props.is_root && !props.is_master_admin)
}

/// Node's `DatabaseService.getProjectToCheckRowIn`.
pub(crate) fn project_to_check_row_in(props: &InteractionProps, row: &PgRow) -> Option<String> {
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
pub(crate) fn lookup_props() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

/// A select of `columns` and of the ids each of `lists` holds.
fn select_of(columns: &[&str], lists: &[&str]) -> Map<String, Value> {
    let columns = columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)));
    let lists = lists
        .iter()
        .map(|list| ((*list).to_string(), json!({ "_id": true })));
    columns.chain(lists).collect()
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
    let select = select_of(columns, &[]);
    let found = service
        .find_by(target, query, Some(&select), None, 0, limit, props, false)
        .await?;
    Ok(found.rows)
}

/// The first row of `target` `query` names.
pub(crate) async fn find_one(
    service: &PgService,
    target: &str,
    query: Value,
    columns: &[&str],
    props: &InteractionProps,
) -> Result<Option<PgRow>, DbError> {
    let rows = find_rows(service, target, query, columns, props, 1).await?;
    Ok(rows.into_iter().next())
}

/// Node's `CallerVisibleRead.find`: `columns` of the record as the caller may read it, none when
/// the permission layer refuses it.
pub async fn find_as_caller(
    service: &PgService,
    target: &str,
    id: &str,
    columns: &[&str],
    props: &InteractionProps,
) -> Result<Option<PgRow>, DbError> {
    let query = json!({ "_id": id });
    match find_one(service, target, query, columns, props).await {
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
pub(crate) async fn rows_of_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
    columns: &[&str],
    lists: &[&str],
) -> Result<Vec<PgRow>, DbError> {
    let columns = [&["_id", "projectId"][..], columns].concat();
    let select = select_of(&columns, lists);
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
pub(crate) fn projects_of(rows: &[PgRow], props: &InteractionProps) -> Vec<String> {
    project_write_is_held_to(props).map_or_else(|| distinct_projects(rows), |project| vec![project])
}

/// Node's `findProjectsToCheckUpdateIn`: the request's project for a teammate, the project of
/// each row the update writes for OneUptime and a master admin, the update held to those rows.
pub(crate) async fn projects_to_check_update_in(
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
    let record = find_as_caller(service, target, id, &["_id", "projectId"], props).await?;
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

/// The names of these lists (`getAffectedResourceColumns`). Not every table has them all.
pub fn affected_resource_lists() -> impl Iterator<Item = &'static str> {
    AFFECTED_MODELS.iter().map(|(list, _)| *list)
}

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
