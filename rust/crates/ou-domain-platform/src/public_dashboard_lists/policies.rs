//! Public dashboard resource list policy builders and field projections.

use super::sorting::*;
use super::variables::*;
use super::*;
use crate::telemetry_field_readers::log_query_attributes;
use crate::PlatformError;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_model_hooks::dashboard_widget_sorts::sort_spec;
use ou_security::log_parsers::js::js_date_parse;
use serde_json::{json, Map, Value};
use uuid::Uuid;

// ============================================================================
// The policy (`PublicDashboardResourceListPolicy.build`)
// ============================================================================

/// An incident or alert list kept to Unresolved, Resolved or Acknowledged: the project's own
/// states say which those are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedStateFilter {
    /// Every state that does not count as resolved.
    Unresolved,
    /// The resolved state and every state after it.
    Resolved,
    /// The acknowledged state and every state after it, short of resolved.
    Acknowledged,
}

/// How an SLO widget names the one SLO it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SloTarget {
    /// Pinned to an SLO's id.
    Pinned(Uuid),
    /// Following a toolbar variable whose pick names an SLO.
    Selected(String),
}

/// Everything the route reads for one widget: built from the stored widget alone, beside a
/// sort the widget allows and the dashboard's variables. The route adds the project.
#[derive(Debug, Clone, PartialEq)]
pub struct ResourceListPolicy {
    /// The resource type the widget lists.
    pub resource_type: &'static str,
    /// The widget's type.
    pub component_type: String,
    /// The records it lists.
    pub query: Map<String, Value>,
    /// The columns it shows.
    pub select: Map<String, Value>,
    /// Their order, for a widget the sort registry does not order.
    pub sort: Vec<SortTerm>,
    /// Its row cap.
    pub limit: u32,
    /// The states an incident or alert list is kept to.
    pub resolved_state_filter: Option<ResolvedStateFilter>,
    /// The order the list is read in, for a widget the sort registry orders.
    pub sort_choice: Option<SortChoice>,
    /// The SLO an SLO widget shows.
    pub slo_target: Option<SloTarget>,
}

impl ResourceListPolicy {
    /// How the list is read: one step, or one per rank for a status read rank by rank, each
    /// `query` (the policy's, with the route's additions) narrowed to its rank.
    pub fn read_steps(&self, query: &Map<String, Value>) -> Vec<ReadStep> {
        match (&self.sort_choice, sort_spec(&self.component_type)) {
            (Some(choice), Some(spec)) => list_read_steps(spec, choice, query),
            _ => vec![ReadStep {
                query: query.clone(),
                sort: self.sort.clone(),
            }],
        }
    }
}

pub(super) struct PolicyDraft {
    pub(super) resource_type: &'static str,
    pub(super) query: Map<String, Value>,
    pub(super) sort: Option<Vec<SortTerm>>,
    pub(super) limit: u32,
    pub(super) resolved_state_filter: Option<ResolvedStateFilter>,
    pub(super) attribute_to_column: &'static [(&'static str, &'static str)],
    /// Whether the dashboard's variables narrow the list's attributes (the log stream).
    pub(super) interpolate_attribute_map: bool,
    pub(super) slo_target: Option<SloTarget>,
}

impl PolicyDraft {
    pub(super) fn with_columns(
        mut self,
        attribute_to_column: &'static [(&'static str, &'static str)],
    ) -> Self {
        self.attribute_to_column = attribute_to_column;
        self
    }
}

/// `listDraft`.
pub(super) fn list_draft(
    resource_type: &'static str,
    query: Map<String, Value>,
    args: &Map<String, Value>,
    fallback_limit: u32,
) -> PolicyDraft {
    PolicyDraft {
        resource_type,
        query,
        sort: None,
        limit: stored_limit(args.get("maxRows"), fallback_limit, LIMIT_PER_PROJECT),
        resolved_state_filter: None,
        attribute_to_column: &[],
        interpolate_attribute_map: false,
        slo_target: None,
    }
}

pub(super) const HOST_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("host.name", "name"),
    ("host.id", "hostIdentifier"),
    ("resource.host.name", "name"),
    ("resource.host.id", "hostIdentifier"),
];
pub(super) const CONTAINER_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("container.name", "name"),
    ("container.image.name", "imageName"),
];
pub(super) const IMAGE_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[("container.image.name", "name")];
pub(super) const HOST_NAME_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[("host.name", "name")];
pub(super) const KUBERNETES_POD_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("k8s.pod.name", "name"),
    ("k8s.namespace.name", "namespaceKey"),
    ("resource.k8s.pod.name", "name"),
    ("resource.k8s.namespace.name", "namespaceKey"),
];
pub(super) const KUBERNETES_NODE_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("k8s.node.name", "name"),
    ("resource.k8s.node.name", "name"),
];
pub(super) const KUBERNETES_NAMESPACE_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("k8s.namespace.name", "name"),
    ("resource.k8s.namespace.name", "name"),
];
pub(super) const KUBERNETES_DEPLOYMENT_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("k8s.deployment.name", "name"),
    ("k8s.namespace.name", "namespaceKey"),
    ("resource.k8s.deployment.name", "name"),
    ("resource.k8s.namespace.name", "namespaceKey"),
];
pub(super) const KUBERNETES_STATEFUL_SET_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("k8s.statefulset.name", "name"),
    ("k8s.namespace.name", "namespaceKey"),
    ("resource.k8s.statefulset.name", "name"),
    ("resource.k8s.namespace.name", "namespaceKey"),
];
pub(super) const KUBERNETES_DAEMON_SET_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("k8s.daemonset.name", "name"),
    ("k8s.namespace.name", "namespaceKey"),
    ("resource.k8s.daemonset.name", "name"),
    ("resource.k8s.namespace.name", "namespaceKey"),
];
pub(super) const KUBERNETES_JOB_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("k8s.job.name", "name"),
    ("k8s.namespace.name", "namespaceKey"),
    ("resource.k8s.job.name", "name"),
    ("resource.k8s.namespace.name", "namespaceKey"),
];
pub(super) const KUBERNETES_CRON_JOB_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("k8s.cronjob.name", "name"),
    ("k8s.namespace.name", "namespaceKey"),
    ("resource.k8s.cronjob.name", "name"),
    ("resource.k8s.namespace.name", "namespaceKey"),
];
pub(super) const PROXMOX_NODE_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[("pve.id", "name")];
pub(super) const VMWARE_HOST_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("vcenter.host.name", "name"),
    ("resource.vcenter.host.name", "name"),
    ("vcenter.cluster.name", "clusterName"),
    ("resource.vcenter.cluster.name", "clusterName"),
    ("vcenter.datacenter.name", "datacenterName"),
    ("resource.vcenter.datacenter.name", "datacenterName"),
];
pub(super) const VMWARE_VIRTUAL_MACHINE_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("vcenter.vm.name", "name"),
    ("resource.vcenter.vm.name", "name"),
    ("vcenter.host.name", "hostName"),
    ("resource.vcenter.host.name", "hostName"),
    ("vcenter.cluster.name", "clusterName"),
    ("resource.vcenter.cluster.name", "clusterName"),
];
/// `XCP_NG_HOST_ATTRIBUTE_TO_COLUMN`.
pub(super) const XCP_NG_HOST_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[("host_name", "name")];
/// `XCP_NG_VM_ATTRIBUTE_TO_COLUMN`.
pub(super) const XCP_NG_VM_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] =
    &[("vm_name", "name"), ("host_name", "parentHostName")];
pub(super) const CEPH_OSD_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[("ceph_daemon", "externalId")];
pub(super) const CEPH_POOL_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[("pool_id", "externalId")];
pub(super) const STORAGE_ARRAY_VOLUME_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] =
    &[("name", "externalId")];
pub(super) const STORAGE_ARRAY_HARDWARE_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] =
    &[("component_name", "externalId")];
/// `SLO_LIST_ATTRIBUTE_TO_COLUMN`: the `sloName` attribute every SLO series carries.
pub(super) const SLO_LIST_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[("sloName", "name")];

/// `MONITOR_LIST_STATUS_FILTER_VALUES`.
pub(super) const MONITOR_LIST_STATUS_FILTER_VALUES: &[&str] = &["operational", "non-operational"];
/// The span statuses a trace list may be kept to: Unset, Ok and Error (`SpanStatus`).
pub(super) const SPAN_STATUS_FILTER_VALUES: &[&str] = &["0", "1", "2"];
/// The severities a log stream may be kept to (`LogSeverity`'s names).
pub(super) const LOG_SEVERITY_FILTER_VALUES: &[&str] =
    &["Trace", "Debug", "Information", "Warning", "Error", "Fatal"];
/// `NOT_A_HOST_RESOURCE_ATTRIBUTE_KEYS`: the resource attributes whose value says the telemetry
/// is not a host's own - Kubernetes, a container engine, a container or an application's SDK.
pub(super) const NOT_A_HOST_RESOURCE_ATTRIBUTE_KEYS: &[&str] = &[
    "k8s.cluster.name",
    "k8s.namespace.name",
    "k8s.node.name",
    "k8s.node.uid",
    "k8s.pod.name",
    "k8s.pod.uid",
    "k8s.deployment.name",
    "container.runtime",
    "container.id",
    "telemetry.sdk.name",
    "telemetry.sdk.language",
];
/// `SLO_LIST_STATUS_FILTER_VALUES` (`SloStatus`).
pub(super) const SLO_LIST_STATUS_FILTER_VALUES: &[&str] = &[
    "Budget Exhausted",
    "At Risk",
    "Healthy",
    "Waiting",
    "Misconfigured",
    "Paused",
];

pub(super) fn add_includes_from_argument(
    query: &mut Map<String, Value>,
    query_key: &str,
    args: &Map<String, Value>,
    argument_key: &str,
) -> Result<(), PlatformError> {
    if let Some(values) = optional_string_array(args, argument_key)? {
        if !values.is_empty() {
            query.insert(query_key.to_string(), includes(&values));
        }
    }
    Ok(())
}

pub(super) fn add_collector_status_filter(
    query: &mut Map<String, Value>,
    args: &Map<String, Value>,
) -> Result<(), PlatformError> {
    if let Some(status) = optional_enum(args, "statusFilter", &["connected", "disconnected"])? {
        query.insert("otelCollectorStatus".to_string(), Value::String(status));
    }
    Ok(())
}

pub(super) fn to_resolved_state_filter(
    state_filter: Option<String>,
) -> Option<ResolvedStateFilter> {
    match state_filter.as_deref() {
        Some("unresolved") => Some(ResolvedStateFilter::Unresolved),
        Some("resolved") => Some(ResolvedStateFilter::Resolved),
        Some("acknowledged") => Some(ResolvedStateFilter::Acknowledged),
        _ => None,
    }
}

pub(super) fn query_of(entries: Vec<(&str, Value)>) -> Map<String, Value> {
    entries
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
}

pub(super) fn build_incident_or_alert_policy(
    args: &Map<String, Value>,
    resource_type: &'static str,
    severity_key: &str,
    state_key: &str,
    monitor_key: &str,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = Map::new();
    let state_filter = optional_enum(
        args,
        "stateFilter",
        &["unresolved", "resolved", "acknowledged"],
    )?;
    add_includes_from_argument(&mut query, severity_key, args, "severityIds")?;
    add_includes_from_argument(&mut query, state_key, args, "stateIds")?;
    add_includes_from_argument(&mut query, monitor_key, args, "monitorIds")?;
    add_includes_from_argument(&mut query, "labels", args, "labelIds")?;
    let mut draft = list_draft(resource_type, query, args, DEFAULT_LIST_LIMIT);
    draft.resolved_state_filter = to_resolved_state_filter(state_filter);
    Ok(draft)
}

pub(super) fn apply_label_filter(draft: &mut PolicyDraft, filter: Option<LabelFilter>) {
    match filter {
        Some(LabelFilter::AnyOf(ids)) => {
            draft.query.insert("labels".to_string(), includes(&ids));
        }
        Some(LabelFilter::AnyOfEachGroup(groups)) => {
            draft.query.insert(
                "labels".to_string(),
                json!({ "_type": "IncludesAnyOfGroups", "value": groups }),
            );
        }
        None => {}
    }
}

/// The Monitor List lists what the board lists in the app (`getMonitorListQuery`): never an
/// archived monitor, and a status filter matches only the monitors that are checked.
pub(super) fn build_monitor_policy(
    args: &Map<String, Value>,
    variables: &[ListVariable],
) -> Result<PolicyDraft, PlatformError> {
    let status_filter = optional_enum(args, "statusFilter", MONITOR_LIST_STATUS_FILTER_VALUES)?;
    let monitor_status_ids = optional_string_array(args, "monitorStatusIds")?;
    let mut query = query_of(vec![("isArchived", json!(false))]);
    match status_filter.as_deref() {
        Some("non-operational") => {
            query.insert("disableActiveMonitoring".to_string(), json!(false));
            query.insert(
                "currentMonitorStatus".to_string(),
                json!({ "isOperationalState": false }),
            );
        }
        Some("operational") => {
            query.insert("disableActiveMonitoring".to_string(), json!(false));
            query.insert(
                "currentMonitorStatus".to_string(),
                json!({ "isOperationalState": true }),
            );
            query.insert("firstMeasuredAt".to_string(), not_null());
        }
        _ => {}
    }
    if let Some(ids) = monitor_status_ids.filter(|ids| !ids.is_empty()) {
        query.insert("disableActiveMonitoring".to_string(), json!(false));
        query.insert("currentMonitorStatusId".to_string(), includes(&ids));
    }
    add_includes_from_argument(&mut query, "monitorType", args, "monitorTypes")?;
    let labels = label_filter(
        optional_string_array(args, "labelIds")?,
        optional_variable_id(args, "labelVariableId")?,
        variables,
    )?;
    let mut draft = list_draft("monitor", query, args, DEFAULT_LIST_LIMIT);
    apply_label_filter(&mut draft, labels);
    Ok(draft)
}

/// What a Value or a chart widget asks of the one monitor it follows (#16498): its status, while
/// that is not an operational one. The rule of every Not Operational list
/// (`NotOperationalMonitorQuery`), so an archived monitor and one whose monitoring is off say
/// nothing.
pub(super) fn build_followed_monitor_policy(
    args: &Map<String, Value>,
) -> Result<PolicyDraft, PlatformError> {
    let id = args.get("statusMonitorId").and_then(read_id);
    let id = id.as_deref().map(str::trim).filter(|id| !id.is_empty());
    let id = valid_id(id.ok_or_else(|| bad(NO_FOLLOWED_MONITOR))?)?;
    let query = query_of(vec![
        ("_id", json!(id.to_string())),
        ("isArchived", json!(false)),
        ("disableActiveMonitoring", json!(false)),
        (
            "currentMonitorStatus",
            json!({ "isOperationalState": false }),
        ),
    ]);
    let mut draft = list_draft("monitor-status", query, args, 1);
    draft.limit = 1;
    Ok(draft)
}

/// The id a widget names its one record by.
pub(super) fn valid_id(id: &str) -> Result<Uuid, PlatformError> {
    let uuid = is_valid_uuid(id).then(|| Uuid::parse_str(id).ok());
    uuid.flatten().ok_or_else(|| {
        bad(format!(
            "Invalid ID format: \"{}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\").",
            refused_value(id)
        ))
    })
}

pub(super) fn build_network_map_policy(
    args: &Map<String, Value>,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = Map::new();
    match optional_enum(args, "statusFilter", &["down", "operational"])?.as_deref() {
        Some("down") => {
            query.insert(
                "currentMonitorStatus".to_string(),
                json!({ "isOperationalState": false }),
            );
        }
        Some("operational") => {
            query.insert(
                "currentMonitorStatus".to_string(),
                json!({ "isOperationalState": true }),
            );
        }
        _ => {}
    }
    add_includes_from_argument(&mut query, "networkSiteTypeId", args, "networkSiteTypeIds")?;
    let max_sites = stored_limit(
        args.get("maxSites"),
        DEFAULT_NETWORK_MAP_MAX_SITES,
        LIMIT_PER_PROJECT - 1,
    );
    Ok(PolicyDraft {
        resource_type: "network-site",
        query,
        sort: Some(vec![SortTerm {
            path: "name".to_string(),
            order: ASC,
            nulls_last: false,
        }]),
        // The map fetches one sentinel row to tell whether its display is capped.
        limit: (max_sites + 1).min(LIMIT_PER_PROJECT),
        resolved_state_filter: None,
        attribute_to_column: &[],
        interpolate_attribute_map: false,
        slo_target: None,
    })
}

pub(super) fn build_host_policy(args: &Map<String, Value>) -> Result<PolicyDraft, PlatformError> {
    // Archived hosts are not listed, as on Infrastructure -> Hosts.
    let mut query = query_of(vec![("isArchived", json!(false))]);
    add_collector_status_filter(&mut query, args)?;
    if let Some(os_type) = optional_enum(args, "osTypeFilter", &["linux", "darwin", "windows"])? {
        query.insert("osType".to_string(), Value::String(os_type));
    }
    Ok(list_draft("host", query, args, DEFAULT_LIST_LIMIT).with_columns(HOST_ATTRIBUTE_TO_COLUMN))
}

pub(super) fn build_kubernetes_policy(
    args: &Map<String, Value>,
    component_type: &str,
    kind: &str,
    attribute_to_column: &'static [(&'static str, &'static str)],
    include_namespaces: bool,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", Value::String(kind.to_string()))]);
    add_includes_from_argument(
        &mut query,
        "kubernetesClusterId",
        args,
        "kubernetesClusterIds",
    )?;
    if include_namespaces {
        if let Some(namespaces) = optional_string(args, "namespaces", true)? {
            let parsed: Vec<String> = namespaces
                .split(',')
                .map(str::trim)
                .filter(|namespace| !namespace.is_empty())
                .map(str::to_string)
                .collect();
            if !parsed.is_empty() {
                query.insert("namespaceKey".to_string(), includes(&parsed));
            }
        }
    }
    if component_type == "KubernetesPodList" {
        add_includes_from_argument(&mut query, "phase", args, "podPhases")?;
    }
    if component_type == "KubernetesNodeList" {
        match optional_enum(args, "readinessFilter", &["ready", "not-ready"])?.as_deref() {
            Some("ready") => {
                query.insert("isReady".to_string(), json!(true));
            }
            Some("not-ready") => {
                query.insert("isReady".to_string(), json!(false));
            }
            _ => {}
        }
    }
    Ok(
        list_draft("kubernetes-resource", query, args, DEFAULT_LIST_LIMIT)
            .with_columns(attribute_to_column),
    )
}

pub(super) fn build_container_host_policy(
    args: &Map<String, Value>,
    resource_type: &'static str,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("isArchived", json!(false))]);
    add_collector_status_filter(&mut query, args)?;
    Ok(list_draft(resource_type, query, args, DEFAULT_LIST_LIMIT)
        .with_columns(HOST_NAME_ATTRIBUTE_TO_COLUMN))
}

pub(super) fn build_container_policy(
    args: &Map<String, Value>,
    resource_type: &'static str,
    host_id_key: &str,
    stored_host_ids_key: &str,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Container"))]);
    add_includes_from_argument(&mut query, host_id_key, args, stored_host_ids_key)?;
    if let Some(image_name) = optional_string(args, "imageName", true)? {
        query.insert("imageName".to_string(), search(&image_name));
    }
    Ok(list_draft(resource_type, query, args, DEFAULT_LIST_LIMIT)
        .with_columns(CONTAINER_ATTRIBUTE_TO_COLUMN))
}

pub(super) fn build_image_policy(
    args: &Map<String, Value>,
    resource_type: &'static str,
    host_id_key: &str,
    stored_host_ids_key: &str,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Image"))]);
    add_includes_from_argument(&mut query, host_id_key, args, stored_host_ids_key)?;
    if let Some(name_search) = optional_string(args, "nameSearch", true)? {
        query.insert("name".to_string(), search(&name_search));
    }
    Ok(list_draft(resource_type, query, args, DEFAULT_LIST_LIMIT)
        .with_columns(IMAGE_ATTRIBUTE_TO_COLUMN))
}

pub(super) fn build_container_inventory_policy(
    args: &Map<String, Value>,
    resource_type: &'static str,
    kind: &str,
    host_id_key: &str,
    stored_host_ids_key: &str,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", Value::String(kind.to_string()))]);
    add_includes_from_argument(&mut query, host_id_key, args, stored_host_ids_key)?;
    Ok(list_draft(resource_type, query, args, DEFAULT_LIST_LIMIT))
}

pub(super) fn set_flag(query: &mut Map<String, Value>, key: &str, value: Option<bool>) {
    if let Some(value) = value {
        query.insert(key.to_string(), Value::Bool(value));
    }
}

pub(super) fn build_proxmox_node_policy(
    args: &Map<String, Value>,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Node"))]);
    add_includes_from_argument(&mut query, "proxmoxClusterId", args, "proxmoxClusterIds")?;
    let status = optional_enum(args, "statusFilter", &["online", "offline"])?;
    set_flag(&mut query, "isUp", status.map(|s| s == "online"));
    Ok(
        list_draft("proxmox-resource", query, args, DEFAULT_LIST_LIMIT)
            .with_columns(PROXMOX_NODE_ATTRIBUTE_TO_COLUMN),
    )
}

pub(super) fn build_proxmox_guest_policy(
    args: &Map<String, Value>,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Guest"))]);
    add_includes_from_argument(&mut query, "proxmoxClusterId", args, "proxmoxClusterIds")?;
    if let Some(guest_type) = optional_enum(args, "guestTypeFilter", &["qemu", "lxc"])? {
        query.insert("guestType".to_string(), Value::String(guest_type));
    }
    let status = optional_enum(args, "statusFilter", &["running", "stopped"])?;
    set_flag(&mut query, "isUp", status.map(|s| s == "running"));
    Ok(list_draft(
        "proxmox-resource",
        query,
        args,
        DEFAULT_LIST_LIMIT,
    ))
}

/// ESXi hosts: the vcenter receiver reports no per-host power or connection state, so the host
/// widget takes no status filter.
pub(super) fn build_vmware_host_policy(
    args: &Map<String, Value>,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Host"))]);
    add_includes_from_argument(&mut query, "vmwareVCenterId", args, "vmwareVCenterIds")?;
    Ok(
        list_draft("vmware-resource", query, args, DEFAULT_LIST_LIMIT)
            .with_columns(VMWARE_HOST_ATTRIBUTE_TO_COLUMN),
    )
}

pub(super) fn build_vmware_virtual_machine_policy(
    args: &Map<String, Value>,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("VirtualMachine"))]);
    add_includes_from_argument(&mut query, "vmwareVCenterId", args, "vmwareVCenterIds")?;
    let power = optional_enum(args, "powerStateFilter", &["on", "off"])?;
    set_flag(&mut query, "isPoweredOn", power.map(|p| p == "on"));
    let template = optional_enum(args, "templateFilter", &["exclude", "only"])?;
    set_flag(&mut query, "isTemplate", template.map(|t| t == "only"));
    Ok(
        list_draft("vmware-resource", query, args, DEFAULT_LIST_LIMIT)
            .with_columns(VMWARE_VIRTUAL_MACHINE_ATTRIBUTE_TO_COLUMN),
    )
}

/// XCP-ng hosts: the widget's own kind, status filter and columns
/// (`DashboardXcpNgResourceListShared`).
pub(super) fn build_xcp_ng_host_policy(
    args: &Map<String, Value>,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Host"))]);
    add_includes_from_argument(&mut query, "xcpNgPoolId", args, "xcpNgPoolIds")?;
    match optional_enum(
        args,
        "statusFilter",
        &["running", "not-running", "disabled"],
    )?
    .as_deref()
    {
        Some("running") => set_flag(&mut query, "isUp", Some(true)),
        Some("not-running") => set_flag(&mut query, "isUp", Some(false)),
        Some("disabled") => set_flag(&mut query, "isEnabled", Some(false)),
        _ => {}
    }
    Ok(
        list_draft("xcp-ng-resource", query, args, DEFAULT_LIST_LIMIT)
            .with_columns(XCP_NG_HOST_ATTRIBUTE_TO_COLUMN),
    )
}

/// XCP-ng VMs, never the control domains (dom0), which the widget leaves out too.
pub(super) fn build_xcp_ng_vm_policy(
    args: &Map<String, Value>,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![
        ("kind", json!("VM")),
        ("isControlDomain", json!(false)),
    ]);
    add_includes_from_argument(&mut query, "xcpNgPoolId", args, "xcpNgPoolIds")?;
    let status = optional_enum(args, "statusFilter", &["running", "not-running"])?;
    set_flag(&mut query, "isUp", status.map(|s| s == "running"));
    Ok(
        list_draft("xcp-ng-resource", query, args, DEFAULT_LIST_LIMIT)
            .with_columns(XCP_NG_VM_ATTRIBUTE_TO_COLUMN),
    )
}

pub(super) fn build_ceph_osd_policy(
    args: &Map<String, Value>,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Osd"))]);
    add_includes_from_argument(&mut query, "cephClusterId", args, "cephClusterIds")?;
    match optional_enum(args, "stateFilter", &["up", "down", "out"])?.as_deref() {
        Some("up") => set_flag(&mut query, "isUp", Some(true)),
        Some("down") => set_flag(&mut query, "isUp", Some(false)),
        Some("out") => set_flag(&mut query, "isIn", Some(false)),
        _ => {}
    }
    Ok(list_draft("ceph-resource", query, args, DEFAULT_LIST_LIMIT)
        .with_columns(CEPH_OSD_ATTRIBUTE_TO_COLUMN))
}

pub(super) fn build_ceph_pool_policy(
    args: &Map<String, Value>,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Pool"))]);
    add_includes_from_argument(&mut query, "cephClusterId", args, "cephClusterIds")?;
    Ok(list_draft("ceph-resource", query, args, DEFAULT_LIST_LIMIT)
        .with_columns(CEPH_POOL_ATTRIBUTE_TO_COLUMN))
}

pub(super) fn build_storage_array_volume_policy(
    args: &Map<String, Value>,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Volume"))]);
    add_includes_from_argument(&mut query, "storageArrayId", args, "storageArrayIds")?;
    Ok(
        list_draft("storage-array-resource", query, args, DEFAULT_LIST_LIMIT)
            .with_columns(STORAGE_ARRAY_VOLUME_ATTRIBUTE_TO_COLUMN),
    )
}

/// Hardware components, drives and controllers: the kind is always pinned to those three, so
/// the widget can never be widened to volumes, hosts or buckets.
pub(super) fn build_storage_array_hardware_policy(
    args: &Map<String, Value>,
) -> Result<PolicyDraft, PlatformError> {
    let kind_filter = optional_enum(args, "kindFilter", STORAGE_ARRAY_HARDWARE_WIDGET_KINDS)?;
    let mut query = query_of(vec![(
        "kind",
        match kind_filter {
            Some(kind) => Value::String(kind),
            None => includes(STORAGE_ARRAY_HARDWARE_WIDGET_KINDS),
        },
    )]);
    add_includes_from_argument(&mut query, "storageArrayId", args, "storageArrayIds")?;
    let status = optional_enum(
        args,
        "statusFilter",
        &[STORAGE_ARRAY_HARDWARE_UNHEALTHY_FILTER],
    )?;
    if status.is_some() {
        query.insert(
            "status".to_string(),
            includes(&storage_array_unhealthy_statuses()),
        );
    }
    Ok(
        list_draft("storage-array-resource", query, args, DEFAULT_LIST_LIMIT)
            .with_columns(STORAGE_ARRAY_HARDWARE_ATTRIBUTE_TO_COLUMN),
    )
}

pub(super) fn build_docker_swarm_node_policy(
    args: &Map<String, Value>,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Node"))]);
    add_includes_from_argument(
        &mut query,
        "dockerSwarmClusterId",
        args,
        "dockerSwarmClusterIds",
    )?;
    if let Some(role) = optional_enum(args, "roleFilter", &["manager", "worker"])? {
        query.insert("role".to_string(), Value::String(role));
    }
    let status = optional_enum(args, "statusFilter", &["ready", "notready"])?;
    set_flag(&mut query, "isReady", status.map(|s| s == "ready"));
    Ok(list_draft(
        "docker-swarm-resource",
        query,
        args,
        DEFAULT_LIST_LIMIT,
    ))
}

pub(super) fn build_docker_swarm_service_policy(
    args: &Map<String, Value>,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Service"))]);
    add_includes_from_argument(
        &mut query,
        "dockerSwarmClusterId",
        args,
        "dockerSwarmClusterIds",
    )?;
    if let Some(mode) = optional_enum(args, "serviceModeFilter", &["replicated", "global"])? {
        query.insert("serviceMode".to_string(), Value::String(mode));
    }
    let status = optional_enum(args, "statusFilter", &["converged", "notconverged"])?;
    set_flag(&mut query, "isReady", status.map(|s| s == "converged"));
    Ok(list_draft(
        "docker-swarm-resource",
        query,
        args,
        DEFAULT_LIST_LIMIT,
    ))
}

// ============================================================================
// The trace and log lists (`buildTracePolicy`, `buildLogPolicy`)
// ============================================================================

/// `validDate`: text of at most 128 characters that JavaScript's `new Date(text)` reads. A date
/// in a request's JSON is text: nothing revives it into a date before it is read here.
pub(super) fn valid_date(value: Option<&Value>, key: &str) -> Result<DateTime<Utc>, PlatformError> {
    match value {
        Some(Value::String(text)) if js_len(text) <= MAX_TELEMETRY_DATE_LENGTH => {
            js_date_parse(text)
        }
        _ => None,
    }
    .ok_or_else(|| {
        bad(format!(
            "Public dashboard telemetry {key} range contains an invalid date."
        ))
    })
}

/// `requiredTimeRange`: the window a trace or log list reads, the one part of a visitor's
/// `query` the route takes - two valid dates, the first before the last, both ends in the range.
/// A `query` that is no object reads as one without the window, as Node's revival of it does.
pub(super) fn required_time_range(
    requested_query: Option<&Value>,
    key: &str,
) -> Result<Value, PlatformError> {
    let Some(range) = requested_query
        .and_then(Value::as_object)
        .and_then(|query| query.get(key))
    else {
        return Err(bad(format!(
            "Public dashboard telemetry query requires {key}."
        )));
    };
    let Some(("InBetween", range)) = typed(range) else {
        return Err(bad(format!(
            "Public dashboard telemetry {key} must be an InBetween range."
        )));
    };
    let start = valid_date(range.get("startValue"), key)?;
    let end = valid_date(range.get("endValue"), key)?;
    if start >= end {
        return Err(bad(format!(
            "Public dashboard telemetry {key} range is invalid."
        )));
    }
    let at = |time: DateTime<Utc>| Value::String(time.to_rfc3339_opts(SecondsFormat::Millis, true));
    Ok(json!({ "_type": "InBetween", "startValue": at(start), "endValue": at(end) }))
}

/// `getDashboardResourceScopeAttributes`: the attribute filter that keeps a query to one kind of
/// resource's telemetry, on the resource attributes as stored (`resource.<key>`) - the kind's
/// identity is not empty, and each attribute that rules a row out of the kind is. None for a
/// kind this server does not know.
pub(crate) fn resource_scope_attributes(scope: &str) -> Vec<(String, Value)> {
    let (identity, excluded): (&str, &[&str]) = match scope {
        "KubernetesCluster" => ("k8s.cluster.name", &[]),
        "Host" => ("host.name", NOT_A_HOST_RESOURCE_ATTRIBUTE_KEYS),
        "DockerSwarmCluster" => ("docker.swarm.cluster.name", &[]),
        "ProxmoxCluster" => ("proxmox.cluster.name", &[]),
        "OpenStackCloud" => ("openstack.cloud.name", &[]),
        "VMwareVCenter" => ("vmware.vcenter.name", &[]),
        "XcpNgPool" => ("xcp_ng.pool.id", &[]),
        "CephCluster" => ("ceph.cluster.name", &[]),
        "StorageArray" => ("storage.array.name", &[]),
        _ => return Vec::new(),
    };
    let stored = |key: &str| format!("resource.{key}");
    std::iter::once((stored(identity), not_null()))
        .chain(excluded.iter().map(|key| (stored(key), is_null())))
        .collect()
}

/// `DashboardVariableInterpolation.applyToAttributes`: each Telemetry Attribute variable's pick
/// on its own key, and the kind of resource a scoped variable picks among on the keys the list
/// does not filter itself - "All" of a scoped variable is all of its kind, never the project.
pub(super) fn apply_variables_to_attributes(
    source: Map<String, Value>,
    variables: &[ListVariable],
) -> Map<String, Value> {
    let mut next = source;
    for variable in variables {
        if !variable.is_telemetry_attribute() {
            continue;
        }
        let Some(key) = variable.attribute_key.as_deref().filter(|k| !k.is_empty()) else {
            continue;
        };
        let scope_attributes = variable
            .resource_scope
            .as_deref()
            .map(resource_scope_attributes)
            .unwrap_or_default();
        for (scope_key, value) in &scope_attributes {
            // The variable's own key follows its pick, below.
            if scope_key == key || next.contains_key(scope_key) {
                continue;
            }
            next.insert(scope_key.clone(), value.clone());
        }
        match variable.resolve_value() {
            None => match scope_attributes
                .iter()
                .find(|(scope_key, _)| scope_key == key)
            {
                Some((_, value)) => {
                    next.insert(key.to_string(), value.clone());
                }
                None => {
                    next.remove(key);
                }
            },
            Some(ResolvedVariableValue::Multi(values)) => {
                next.insert(key.to_string(), includes(&values));
            }
            Some(ResolvedVariableValue::Scalar(value)) => {
                next.insert(key.to_string(), Value::String(value));
            }
        }
    }
    next
}

/// Spans in the dashboard's window, of the status the widget names (`buildTracePolicy`).
pub(super) fn build_trace_policy(
    args: &Map<String, Value>,
    requested_query: Option<&Value>,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![(
        "startTime",
        required_time_range(requested_query, "startTime")?,
    )]);
    if let Some(status) = optional_enum(args, "statusFilter", SPAN_STATUS_FILTER_VALUES)? {
        let code: i64 = status.parse().unwrap_or_default();
        query.insert("statusCode".to_string(), json!(code));
    }
    Ok(list_draft("span", query, args, DEFAULT_TELEMETRY_LIMIT))
}

/// Logs in the dashboard's window, of the severity, body and attributes the widget names,
/// newest first; the dashboard's variables narrow their attributes as on the page
/// (`buildLogPolicy`).
pub(super) fn build_log_policy(
    args: &Map<String, Value>,
    requested_query: Option<&Value>,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![(
        "time",
        required_time_range(requested_query, "time")?,
    )]);
    if let Some(severity) = optional_enum(args, "severityFilter", LOG_SEVERITY_FILTER_VALUES)? {
        query.insert("severityText".to_string(), Value::String(severity));
    }
    if let Some(body) = optional_string(args, "bodyContains", true)? {
        query.insert("body".to_string(), Value::String(body));
    }
    if let Some(filter) = optional_string(args, "attributeFilterQuery", true)? {
        // Only the search's attribute filters: its words and columns are the stream's own
        // settings' to name.
        if let Value::Object(attributes) = log_query_attributes(&filter) {
            if !attributes.is_empty() {
                query.insert("attributes".to_string(), Value::Object(attributes));
            }
        }
    }
    let mut draft = list_draft("log", query, args, DEFAULT_TELEMETRY_LIMIT);
    draft.sort = Some(vec![SortTerm {
        path: "time".to_string(),
        order: DESC,
        nulls_last: false,
    }]);
    draft.interpolate_attribute_map = true;
    Ok(draft)
}

/// `PublicDashboardSloWidget.readTarget`: the one SLO the widget shows - the id it is pinned
/// to, or the name the visitor picked in the Telemetry Attribute variable it follows.
pub(super) fn read_slo_target(
    args: &Map<String, Value>,
    variables: &[ListVariable],
) -> Result<SloTarget, PlatformError> {
    let stored_id = args.get("serviceLevelObjectiveId");
    let is_absent = match stored_id {
        None | Some(Value::Null) => true,
        Some(value) => read_id(value).is_some_and(|id| id.trim().is_empty()),
    };
    if !is_absent {
        let id = stored_id
            .and_then(read_id)
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty())
            .ok_or_else(|| bad(SLO_WIDGET_NOT_CONFIGURED))?;
        return Ok(SloTarget::Pinned(valid_id(&id)?));
    }
    let stored_variable_id = args.get("serviceLevelObjectiveVariableId");
    if is_unset_or_empty(stored_variable_id) {
        return Err(bad(SLO_WIDGET_NOT_CONFIGURED));
    }
    let variable_id = match stored_variable_id.and_then(read_id) {
        Some(id) if js_len(&id) <= MAX_VARIABLE_ID_LENGTH => id,
        _ => {
            return Err(bad(
                "Dashboard widget serviceLevelObjectiveVariableId is invalid.",
            ))
        }
    };
    // `resolveSloWidgetSource`.
    let variable_id = variable_id.trim();
    if variable_id.is_empty() {
        return Err(bad(SLO_WIDGET_NOT_CONFIGURED));
    }
    let matching: Vec<&ListVariable> = variables.iter().filter(|v| v.id == variable_id).collect();
    let variable = match matching.as_slice() {
        [only] if only.is_telemetry_attribute() => *only,
        _ => return Err(bad(SLO_WIDGET_VARIABLE_MISSING)),
    };
    let slo_name = match variable.resolve_value() {
        None => return Err(bad(SLO_WIDGET_NO_SELECTION)),
        Some(ResolvedVariableValue::Multi(values)) => match values.as_slice() {
            [only] => only.clone(),
            [] => return Err(bad(SLO_WIDGET_NO_SELECTION)),
            _ => return Err(bad(SLO_WIDGET_MULTIPLE_SELECTION)),
        },
        Some(ResolvedVariableValue::Scalar(value)) => value,
    };
    if slo_name.is_empty() || js_len(&slo_name) > MAX_SLO_NAME_LENGTH {
        return Err(bad(SLO_WIDGET_NO_SELECTION));
    }
    Ok(SloTarget::Selected(slo_name))
}

/// `refusedValue`: as much of a refused value as a message repeats.
pub(crate) fn refused_value(text: &str) -> String {
    const MAX: usize = 80;
    if js_len(text) <= MAX {
        return text.to_string();
    }
    let mut out = String::new();
    let mut units = 0usize;
    for c in text.chars() {
        let width = c.len_utf16();
        if units + width > MAX {
            break;
        }
        units += width;
        out.push(c);
    }
    out.push('…');
    out
}

/// The SLO widget shows exactly one SLO: the one it is pinned to (its id the whole query, one
/// row), or the active one named by the visitor's pick (an exact name, two rows: one to show,
/// one more so a shared name says so).
pub(super) fn build_slo_policy(
    args: &Map<String, Value>,
    variables: &[ListVariable],
) -> Result<PolicyDraft, PlatformError> {
    // The target, then the settings the widget draws it with, as `readConfigFromArguments`
    // reads them.
    let target = read_slo_target(args, variables)?;
    read_slo_metric_and_display(args)?;
    let (query, limit) = match &target {
        SloTarget::Pinned(id) => (query_of(vec![("_id", json!(id.to_string()))]), 1),
        SloTarget::Selected(name) => (
            query_of(vec![
                ("name", Value::String(name.clone())),
                ("isArchived", json!(false)),
            ]),
            SLO_WIDGET_NAME_MATCH_LIMIT,
        ),
    };
    Ok(PolicyDraft {
        resource_type: "slo",
        query,
        sort: Some(vec![SortTerm {
            path: "name".to_string(),
            order: ASC,
            nulls_last: false,
        }]),
        limit,
        resolved_state_filter: None,
        attribute_to_column: &[],
        interpolate_attribute_map: false,
        slo_target: Some(target),
    })
}

/// `readSloMetric` and `readDisplayType`.
pub(super) fn read_slo_metric_and_display(args: &Map<String, Value>) -> Result<(), PlatformError> {
    let metric = args.get("sloMetric");
    if !is_unset_or_empty(metric)
        && !matches!(
            metric.and_then(Value::as_str),
            Some("Sli" | "ErrorBudgetRemaining" | "BurnRate")
        )
    {
        return Err(bad("Dashboard widget sloMetric is invalid."));
    }
    let display = args.get("displayType");
    if !is_unset_or_empty(display)
        && !matches!(display.and_then(Value::as_str), Some("Tile" | "Chart"))
    {
        return Err(bad("Dashboard widget displayType is invalid."));
    }
    Ok(())
}

/// The SLO List publishes the headline numbers of every active SLO of the project, narrowed by
/// its stored statuses (enabled SLOs only) and labels, and by a variable on `sloName`.
pub(super) fn build_slo_list_policy(
    args: &Map<String, Value>,
    variables: &[ListVariable],
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("isArchived", json!(false))]);
    if let Some(statuses) = optional_string_array(args, "sloStatuses")? {
        if !statuses.is_empty() {
            if statuses
                .iter()
                .any(|status| !SLO_LIST_STATUS_FILTER_VALUES.contains(&status.as_str()))
            {
                return Err(bad(
                    "Dashboard widget sloStatuses contains an invalid value.",
                ));
            }
            query.insert("sloStatus".to_string(), includes(&statuses));
            query.insert("isEnabled".to_string(), json!(true));
        }
    }
    let labels = label_filter(
        optional_string_array(args, "labelIds")?,
        optional_variable_id(args, "labelVariableId")?,
        variables,
    )?;
    let mut draft = list_draft("slo-list", query, args, SLO_LIST_DEFAULT_MAX_ROWS)
        .with_columns(SLO_LIST_ATTRIBUTE_TO_COLUMN);
    apply_label_filter(&mut draft, labels);
    Ok(draft)
}

pub(super) fn build_draft(
    component_type: &str,
    args: &Map<String, Value>,
    variables: &[ListVariable],
    requested_query: Option<&Value>,
) -> Result<PolicyDraft, PlatformError> {
    match component_type {
        "IncidentList" => build_incident_or_alert_policy(
            args,
            "incident",
            "incidentSeverityId",
            "currentIncidentStateId",
            "monitors",
        ),
        "AlertList" => build_incident_or_alert_policy(
            args,
            "alert",
            "alertSeverityId",
            "currentAlertStateId",
            "monitorId",
        ),
        "MonitorList" => build_monitor_policy(args, variables),
        "Value" | "DataSourceValue" | "Chart" | "DataSourceChart" => {
            build_followed_monitor_policy(args)
        }
        "NetworkMap" => build_network_map_policy(args),
        "HostList" => build_host_policy(args),
        "KubernetesPodList" => build_kubernetes_policy(
            args,
            component_type,
            "Pod",
            KUBERNETES_POD_ATTRIBUTE_TO_COLUMN,
            true,
        ),
        "KubernetesNodeList" => build_kubernetes_policy(
            args,
            component_type,
            "Node",
            KUBERNETES_NODE_ATTRIBUTE_TO_COLUMN,
            false,
        ),
        "KubernetesNamespaceList" => build_kubernetes_policy(
            args,
            component_type,
            "Namespace",
            KUBERNETES_NAMESPACE_ATTRIBUTE_TO_COLUMN,
            false,
        ),
        "KubernetesDeploymentList" => build_kubernetes_policy(
            args,
            component_type,
            "Deployment",
            KUBERNETES_DEPLOYMENT_ATTRIBUTE_TO_COLUMN,
            true,
        ),
        "KubernetesStatefulSetList" => build_kubernetes_policy(
            args,
            component_type,
            "StatefulSet",
            KUBERNETES_STATEFUL_SET_ATTRIBUTE_TO_COLUMN,
            true,
        ),
        "KubernetesDaemonSetList" => build_kubernetes_policy(
            args,
            component_type,
            "DaemonSet",
            KUBERNETES_DAEMON_SET_ATTRIBUTE_TO_COLUMN,
            true,
        ),
        "KubernetesJobList" => build_kubernetes_policy(
            args,
            component_type,
            "Job",
            KUBERNETES_JOB_ATTRIBUTE_TO_COLUMN,
            true,
        ),
        "KubernetesCronJobList" => build_kubernetes_policy(
            args,
            component_type,
            "CronJob",
            KUBERNETES_CRON_JOB_ATTRIBUTE_TO_COLUMN,
            true,
        ),
        "DockerHostList" => build_container_host_policy(args, "docker-host"),
        "DockerContainerList" => {
            build_container_policy(args, "docker-container", "dockerHostId", "dockerHostIds")
        }
        "DockerImageList" => {
            build_image_policy(args, "docker-image", "dockerHostId", "dockerHostIds")
        }
        "DockerNetworkList" => build_container_inventory_policy(
            args,
            "docker-network",
            "Network",
            "dockerHostId",
            "dockerHostIds",
        ),
        "DockerVolumeList" => build_container_inventory_policy(
            args,
            "docker-volume",
            "Volume",
            "dockerHostId",
            "dockerHostIds",
        ),
        "PodmanHostList" => build_container_host_policy(args, "podman-host"),
        "PodmanContainerList" => {
            build_container_policy(args, "podman-container", "podmanHostId", "podmanHostIds")
        }
        "PodmanImageList" => {
            build_image_policy(args, "podman-image", "podmanHostId", "podmanHostIds")
        }
        "PodmanNetworkList" => build_container_inventory_policy(
            args,
            "podman-network",
            "Network",
            "podmanHostId",
            "podmanHostIds",
        ),
        "PodmanVolumeList" => build_container_inventory_policy(
            args,
            "podman-volume",
            "Volume",
            "podmanHostId",
            "podmanHostIds",
        ),
        "ProxmoxNodeList" => build_proxmox_node_policy(args),
        "ProxmoxGuestList" => build_proxmox_guest_policy(args),
        "VMwareHostList" => build_vmware_host_policy(args),
        "VMwareVirtualMachineList" => build_vmware_virtual_machine_policy(args),
        "XcpNgHostList" => build_xcp_ng_host_policy(args),
        "XcpNgVmList" => build_xcp_ng_vm_policy(args),
        "CephOsdList" => build_ceph_osd_policy(args),
        "CephPoolList" => build_ceph_pool_policy(args),
        "StorageArrayVolumeList" => build_storage_array_volume_policy(args),
        "StorageArrayHardwareList" => build_storage_array_hardware_policy(args),
        "DockerSwarmNodeList" => build_docker_swarm_node_policy(args),
        "DockerSwarmServiceList" => build_docker_swarm_service_policy(args),
        "TraceList" => build_trace_policy(args, requested_query),
        "LogStream" => build_log_policy(args, requested_query),
        "Slo" => build_slo_policy(args, variables),
        "SloList" => build_slo_list_policy(args, variables),
        other => Err(bad(format!(
            "Unsupported public dashboard resource widget: {other}"
        ))),
    }
}

pub(super) fn select_of(entries: Value) -> Map<String, Value> {
    entries.as_object().cloned().unwrap_or_default()
}

/// `selectForComponent`: exactly the fields the stored widget draws. Widgets of one model never
/// read a union of their siblings' fields.
pub(super) fn select_for_component(
    component_type: &str,
) -> Result<Map<String, Value>, PlatformError> {
    let select = match component_type {
        "IncidentList" => json!({
            "_id": true, "title": true, "createdAt": true,
            "currentIncidentState": { "name": true, "color": true },
            "incidentSeverity": { "name": true, "color": true },
        }),
        "AlertList" => json!({
            "_id": true, "title": true, "createdAt": true,
            "currentAlertState": { "name": true, "color": true },
            "alertSeverity": { "name": true, "color": true },
        }),
        // `MONITOR_LIST_WIDGET_SELECT`: with what the row rule reads, so the public page says
        // Disabled for a monitor whose monitoring is off, as the app does.
        "MonitorList" => json!({
            "_id": true, "name": true,
            "isArchived": true, "disableActiveMonitoring": true,
            "disableActiveMonitoringBecauseOfManualIncident": true,
            "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent": true,
            "isNoProbeEnabledOnThisMonitor": true,
            "isAllProbesDisconnectedFromThisMonitor": true,
            "monitorType": true, "firstMeasuredAt": true, "createdAt": true,
            "monitoringInterval": true,
            "currentMonitorStatus": {
                "name": true, "color": true, "isOperationalState": true,
                "isOfflineState": true, "priority": true,
            },
        }),
        // The status the widget says, and its color: not even which monitor has it.
        "Value" | "DataSourceValue" | "Chart" | "DataSourceChart" => json!({
            "currentMonitorStatus": { "name": true, "color": true },
        }),
        "NetworkMap" => json!({
            "_id": true, "name": true, "networkSiteType": { "name": true },
            "latitude": true, "longitude": true,
            "currentMonitorStatus": {
                "name": true, "color": true, "isOperationalState": true,
                "isOfflineState": true, "priority": true,
            },
        }),
        "HostList" => json!({
            "_id": true, "name": true, "otelCollectorStatus": true, "osType": true,
            "osVersion": true, "cpuCores": true, "totalMemoryBytes": true, "lastSeenAt": true,
        }),
        "KubernetesPodList" => json!({
            "_id": true, "name": true, "namespaceKey": true, "phase": true,
            "kubernetesClusterId": true, "kubernetesCluster": { "name": true },
        }),
        "KubernetesNodeList" => json!({
            "_id": true, "name": true, "namespaceKey": true, "isReady": true,
            "hasMemoryPressure": true, "hasDiskPressure": true, "hasPidPressure": true,
            "kubernetesClusterId": true, "kubernetesCluster": { "name": true },
        }),
        "KubernetesNamespaceList" => json!({
            "_id": true, "name": true, "phase": true,
            "kubernetesClusterId": true, "kubernetesCluster": { "name": true },
        }),
        "KubernetesDeploymentList"
        | "KubernetesStatefulSetList"
        | "KubernetesDaemonSetList"
        | "KubernetesJobList"
        | "KubernetesCronJobList" => json!({
            "_id": true, "name": true, "namespaceKey": true, "isReady": true,
            "kubernetesClusterId": true, "kubernetesCluster": { "name": true },
        }),
        "DockerHostList" | "PodmanHostList" => json!({
            "_id": true, "name": true, "otelCollectorStatus": true,
            "containersRunning": true, "containersStopped": true, "containersPaused": true,
            "osType": true, "osVersion": true,
        }),
        "DockerContainerList" => json!({
            "_id": true, "name": true, "imageName": true, "state": true,
            "latestCpuPercent": true, "latestMemoryBytes": true,
            "dockerHostId": true, "dockerHost": { "name": true },
        }),
        "DockerImageList" => json!({
            "_id": true, "name": true, "containerId": true, "dockerHost": { "name": true },
        }),
        "DockerNetworkList" | "DockerVolumeList" => json!({
            "_id": true, "name": true, "state": true, "dockerHost": { "name": true },
        }),
        "PodmanContainerList" => json!({
            "_id": true, "name": true, "imageName": true, "state": true,
            "latestCpuPercent": true, "latestMemoryBytes": true,
            "podmanHostId": true, "podmanHost": { "name": true },
        }),
        "PodmanImageList" => json!({
            "_id": true, "name": true, "containerId": true, "podmanHost": { "name": true },
        }),
        "PodmanNetworkList" | "PodmanVolumeList" => json!({
            "_id": true, "name": true, "state": true, "podmanHost": { "name": true },
        }),
        "ProxmoxNodeList" => json!({
            "_id": true, "name": true, "externalId": true, "isUp": true,
            "latestCpuPercent": true, "latestMemoryPercent": true,
            "proxmoxClusterId": true, "proxmoxCluster": { "name": true },
        }),
        "ProxmoxGuestList" => json!({
            "_id": true, "name": true, "externalId": true, "vmid": true, "guestType": true,
            "parentNodeName": true, "isUp": true, "haState": true,
            "proxmoxClusterId": true, "proxmoxCluster": { "name": true },
        }),
        "VMwareHostList" => json!({
            "_id": true, "name": true, "externalId": true, "kind": true,
            "datacenterName": true, "clusterName": true,
            "latestCpuPercent": true, "latestMemoryPercent": true,
            "cpuCapacityMhz": true, "maxMemoryBytes": true, "metricsUpdatedAt": true,
            "vmwareVCenterId": true, "vmwareVCenter": { "name": true },
        }),
        "VMwareVirtualMachineList" => json!({
            "_id": true, "name": true, "externalId": true, "kind": true,
            "datacenterName": true, "clusterName": true, "hostName": true,
            "resourcePoolName": true, "isPoweredOn": true, "isTemplate": true,
            "latestCpuPercent": true, "latestMemoryPercent": true, "latestDiskPercent": true,
            "metricsUpdatedAt": true,
            "vmwareVCenterId": true, "vmwareVCenter": { "name": true },
        }),
        // `XCP_NG_HOST_WIDGET_SELECT` and `XCP_NG_VM_WIDGET_SELECT`.
        "XcpNgHostList" => json!({
            "_id": true, "name": true, "externalId": true, "powerState": true,
            "isUp": true, "isEnabled": true,
            "latestCpuPercent": true, "latestMemoryPercent": true,
            "xcpNgPoolId": true, "xcpNgPool": { "name": true },
        }),
        "XcpNgVmList" => json!({
            "_id": true, "name": true, "externalId": true, "powerState": true,
            "isUp": true, "parentHostName": true,
            "latestCpuPercent": true, "latestMemoryPercent": true,
            "xcpNgPoolId": true, "xcpNgPool": { "name": true },
        }),
        "CephOsdList" => json!({
            "_id": true, "name": true, "externalId": true, "hostname": true,
            "deviceClass": true, "isUp": true, "isIn": true,
            "statBytes": true, "statBytesUsed": true,
            "cephClusterId": true, "cephCluster": { "name": true },
        }),
        "CephPoolList" => json!({
            "_id": true, "name": true, "externalId": true, "storedBytes": true,
            "maxAvailBytes": true, "objects": true,
            "cephClusterId": true, "cephCluster": { "name": true },
        }),
        "StorageArrayVolumeList" => json!({
            "_id": true, "name": true, "externalId": true, "kind": true, "groupName": true,
            "capacityBytes": true, "usedBytes": true,
            "readLatencyUsec": true, "writeLatencyUsec": true,
            "readIops": true, "writeIops": true, "metricsUpdatedAt": true,
            "storageArrayId": true, "storageArray": { "name": true },
        }),
        "StorageArrayHardwareList" => json!({
            "_id": true, "name": true, "externalId": true, "kind": true, "status": true,
            "statusDetail": true, "componentType": true, "model": true,
            "capacityBytes": true, "temperatureCelsius": true,
            "storageArrayId": true, "storageArray": { "name": true },
        }),
        "DockerSwarmNodeList" => json!({
            "_id": true, "name": true, "externalId": true, "role": true, "state": true,
            "isReady": true, "latestCpuPercent": true, "latestMemoryPercent": true,
            "dockerSwarmClusterId": true, "dockerSwarmCluster": { "name": true },
        }),
        "DockerSwarmServiceList" => json!({
            "_id": true, "name": true, "externalId": true, "serviceMode": true,
            "desiredReplicas": true, "runningReplicas": true, "image": true, "isReady": true,
            "dockerSwarmClusterId": true, "dockerSwarmCluster": { "name": true },
        }),
        "TraceList" => json!({
            "startTime": true, "name": true, "statusCode": true, "durationUnixNano": true,
        }),
        "LogStream" => json!({ "time": true, "severityText": true, "body": true }),
        // The SLO's headline numbers, and the hours they are measured over: the rest of its
        // definition stays private.
        "Slo" => json!({
            "_id": true, "name": true, "targetPercentage": true,
            "currentSliPercentage": true, "errorBudgetRemainingPercentage": true,
            "errorBudgetRemainingSeconds": true, "currentBurnRate": true,
            "sloStatus": true, "sliType": true, "errorBudgetRemainingEvents": true,
            "serviceHours": true, "serviceHoursTimezone": true,
        }),
        // The same per row, and whether the SLO is measured at all.
        "SloList" => json!({
            "_id": true, "name": true, "targetPercentage": true,
            "currentSliPercentage": true, "errorBudgetRemainingPercentage": true,
            "errorBudgetRemainingSeconds": true, "currentBurnRate": true,
            "sloStatus": true, "isEnabled": true, "sliType": true,
            "errorBudgetRemainingEvents": true, "serviceHours": true,
            "serviceHoursTimezone": true,
        }),
        _ => return Err(bad("This dashboard widget cannot list public resources.")),
    };
    Ok(select_of(select))
}

/// `PublicDashboardResourceListPolicy.build`: the complete read for one widget the public page
/// draws (`widget`, a component of the drawn config), with the dashboard's drawn variables and
/// the visitor's picks of them. Nothing the request sends picks a project, a kind, a filter, a
/// field or a row cap; its sort is taken only when it names one of the widget's own sortable
/// columns, and of its `query` a trace or log list takes only the window it reads.
pub fn build_policy(
    widget: &Value,
    drawn_variables: &[Map<String, Value>],
    requested_variables: Option<&Value>,
    requested_query: Option<&Value>,
    requested_sort: Option<&Value>,
) -> Result<ResourceListPolicy, PlatformError> {
    let Some(widget) = widget.as_object() else {
        return Err(bad("Dashboard widget must be an object."));
    };
    let Some(args) = widget.get("arguments").and_then(Value::as_object) else {
        return Err(bad("Dashboard widget arguments must be an object."));
    };
    let component_type = match widget.get("componentType") {
        Some(Value::String(t)) if !t.is_empty() => t.clone(),
        _ => return Err(bad("Dashboard widget has no component type.")),
    };
    let variables = resolve_variable_selections(drawn_variables, requested_variables)?;
    let draft = build_draft(&component_type, args, &variables, requested_query)?;
    let mut query = draft.query;
    if !draft.attribute_to_column.is_empty() {
        apply_variables_to_columns(&mut query, &variables, draft.attribute_to_column);
    }
    if draft.interpolate_attribute_map {
        let attributes = match query.remove("attributes") {
            None => Map::new(),
            Some(Value::Object(attributes)) => attributes,
            Some(_) => return Err(bad("Log attributes filter must be an object.")),
        };
        let attributes = apply_variables_to_attributes(attributes, &variables);
        if !attributes.is_empty() {
            query.insert("attributes".to_string(), Value::Object(attributes));
        }
    }
    let spec = sort_spec(&component_type);
    let sort_choice = spec.map(|spec| {
        let requested = spec.choice(requested_sort);
        effective_sort(spec, requested.or_else(|| spec.choice(args.get("sort"))))
    });
    let select = select_for_component(&component_type)?;
    let (select, sort) = match (spec, &sort_choice) {
        (Some(spec), Some(choice)) => (with_sort_select(spec, select), list_sort(spec, choice)),
        _ => (select, draft.sort.unwrap_or_default()),
    };
    Ok(ResourceListPolicy {
        resource_type: draft.resource_type,
        component_type,
        query,
        select,
        sort,
        limit: draft.limit,
        resolved_state_filter: draft.resolved_state_filter,
        sort_choice,
        slo_target: draft.slo_target,
    })
}

#[cfg(test)]
mod policies_coverage_tests {
    use super::*;

    #[test]
    fn policy_filter_branches_and_slo_validation_errors_are_covered(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let status_id = "11111111-1111-1111-1111-111111111111";

        // MonitorList: operational + monitorStatusIds.
        let mon = build_policy(
            &json!({
                "componentType": "MonitorList",
                "arguments": {
                    "statusFilter": "operational",
                    "monitorStatusIds": [status_id]
                }
            }),
            &[],
            None,
            None,
            None,
        )?;
        assert_eq!(
            mon.query.get("disableActiveMonitoring"),
            Some(&json!(false))
        );
        assert!(mon.query.contains_key("firstMeasuredAt"));
        assert!(mon.query.contains_key("currentMonitorStatusId"));

        // NetworkMap: operational filter.
        let net = build_policy(
            &json!({
                "componentType": "NetworkMap",
                "arguments": { "statusFilter": "operational" }
            }),
            &[],
            None,
            None,
            None,
        )?;
        assert_eq!(
            net.query.get("currentMonitorStatus"),
            Some(&json!({ "isOperationalState": true }))
        );

        // KubernetesNodeList: ready filter.
        let k8s = build_policy(
            &json!({
                "componentType": "KubernetesNodeList",
                "arguments": { "readinessFilter": "ready" }
            }),
            &[],
            None,
            None,
            None,
        )?;
        assert_eq!(k8s.query.get("isReady"), Some(&json!(true)));

        // XcpNgHostList: running; CephOsdList: down.
        let xcp = build_policy(
            &json!({
                "componentType": "XcpNgHostList",
                "arguments": { "statusFilter": "running" }
            }),
            &[],
            None,
            None,
            None,
        )?;
        assert_eq!(xcp.query.get("isUp"), Some(&json!(true)));

        let ceph = build_policy(
            &json!({
                "componentType": "CephOsdList",
                "arguments": { "stateFilter": "down" }
            }),
            &[],
            None,
            None,
            None,
        )?;
        assert_eq!(ceph.query.get("isUp"), Some(&json!(false)));

        // SLO widget error branches: non-id target, invalid variable id, blank variable id,
        // empty selection, oversized name, invalid displayType.
        let slo_var_empty = json!({
            "id": "v_slo",
            "name": "slo",
            "type": "Telemetry Attribute",
            "attributeKey": "slo.name",
            "isMultiSelect": true,
            "values": []
        })
        .as_object()
        .cloned()
        .ok_or("obj")?;
        for bad_args in [
            json!({ "serviceLevelObjectiveId": 12345 }),
            json!({ "serviceLevelObjectiveVariableId": 12345 }),
            json!({ "serviceLevelObjectiveVariableId": "   " }),
            json!({ "serviceLevelObjectiveVariableId": "v_slo" }),
            json!({ "serviceLevelObjectiveId": status_id, "displayType": "Invalid" }),
            json!({ "serviceLevelObjectiveId": status_id, "sloMetric": "BadMetric" }),
        ] {
            let res = build_policy(
                &json!({ "componentType": "Slo", "arguments": bad_args }),
                std::slice::from_ref(&slo_var_empty),
                None,
                None,
                None,
            );
            assert!(res.is_err(), "expected error for args {bad_args}");
        }

        // build_policy structural errors.
        assert!(build_policy(&json!("not-object"), &[], None, None, None).is_err());
        assert!(build_policy(
            &json!({ "componentType": "HostList" }),
            &[],
            None,
            None,
            None
        )
        .is_err());
        assert!(build_policy(&json!({ "arguments": {} }), &[], None, None, None).is_err());
        assert!(build_policy(
            &json!({ "componentType": "UnknownWidget", "arguments": {} }),
            &[],
            None,
            None,
            None
        )
        .is_err());

        Ok(())
    }
}
