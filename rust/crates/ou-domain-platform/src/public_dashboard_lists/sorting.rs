//! Public dashboard widget sort specifications and ranked read steps.

use super::*;
use serde_json::{json, Map, Value};
use std::collections::HashSet;

// ============================================================================
// The order (`DashboardWidgetSorts`, `DashboardWidgetSort`)
// ============================================================================

/// A database order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortOrder {
    /// Ascending.
    Ascending,
    /// Descending.
    Descending,
}

impl SortOrder {
    pub(super) fn flip(self) -> Self {
        match self {
            Self::Ascending => Self::Descending,
            Self::Descending => Self::Ascending,
        }
    }
}

/// One field of a list's database order: a field of the record, or a related record's
/// (`"currentMonitorStatus.priority"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortTerm {
    /// The field.
    pub path: String,
    /// Which way.
    pub order: SortOrder,
    /// Whether rows without a value come last on a descending order (`{ nulls: "LAST" }`).
    /// Postgres puts them last on an ascending one already.
    pub nulls_last: bool,
}

/// The column and direction a widget is sorted by (`DashboardWidgetSortChoice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortChoice {
    /// The column's key.
    pub column: String,
    /// Whether descending.
    pub descending: bool,
}

#[derive(Debug, Clone)]
pub(super) struct SortField {
    pub(super) path: &'static str,
    pub(super) when_descending: SortOrder,
    pub(super) nulls_last: bool,
    pub(super) both_ways: bool,
}

#[derive(Debug, Clone)]
pub(super) struct SortRanks {
    pub(super) ranks: Vec<Map<String, Value>>,
    pub(super) unranked: Vec<Map<String, Value>>,
}

#[derive(Debug, Clone)]
pub(super) struct SortColumn {
    pub(super) key: &'static str,
    pub(super) fields: Vec<SortField>,
    pub(super) ranks: Option<SortRanks>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct TieBreak {
    pub(super) path: &'static str,
    pub(super) order: SortOrder,
    pub(super) nulls_last: bool,
}

#[derive(Debug, Clone)]
pub(super) struct SortSpec {
    pub(super) columns: Vec<SortColumn>,
    pub(super) default_sort: (&'static str, bool),
    pub(super) then_by: Vec<TieBreak>,
}

impl SortSpec {
    pub(super) fn column(&self, key: &str) -> Option<&SortColumn> {
        self.columns.iter().find(|column| column.key == key)
    }
}

pub(super) const ASC: SortOrder = SortOrder::Ascending;
pub(super) const DESC: SortOrder = SortOrder::Descending;

pub(super) fn field(path: &'static str, when_descending: SortOrder, nulls_last: bool) -> SortField {
    SortField {
        path,
        when_descending,
        nulls_last,
        both_ways: false,
    }
}

pub(super) fn both_ways(path: &'static str, when_descending: SortOrder) -> SortField {
    SortField {
        path,
        when_descending,
        nulls_last: false,
        both_ways: true,
    }
}

pub(super) fn fields_column(key: &'static str, fields: Vec<SortField>) -> SortColumn {
    SortColumn {
        key,
        fields,
        ranks: None,
    }
}

/// Words: A to Z, rows that have none at the bottom both ways.
pub(super) fn text_column(key: &'static str, paths: &[&'static str]) -> SortColumn {
    fields_column(key, paths.iter().map(|p| field(p, DESC, true)).collect())
}

/// Counts, percents, durations: a row with no reading yet is never the highest, nor the lowest.
pub(super) fn number_column(key: &'static str, path: &'static str) -> SortColumn {
    fields_column(key, vec![field(path, DESC, true)])
}

/// A time; one every row has is written plainly.
pub(super) fn date_column(
    key: &'static str,
    path: &'static str,
    is_always_set: bool,
) -> SortColumn {
    fields_column(key, vec![field(path, DESC, !is_always_set)])
}

/// An up / ready / powered-on flag: the false ones first, a row that has not said last.
pub(super) fn flag_status_column(key: &'static str, path: &'static str) -> SortColumn {
    fields_column(key, vec![field(path, ASC, true)])
}

/// A status kept as a project's own ordered list, read through the related record's place.
pub(super) fn ordered_status_column(
    key: &'static str,
    path: &'static str,
    worse_is_higher: bool,
) -> SortColumn {
    let when_descending = if worse_is_higher { DESC } else { ASC };
    fields_column(key, vec![field(path, when_descending, true)])
}

/// A host's collector status: "disconnected" sorts after "connected", and a host that never
/// connected sorts with the disconnected ones.
pub(super) fn collector_status_column() -> SortColumn {
    fields_column("status", vec![field("otelCollectorStatus", DESC, false)])
}

pub(super) fn ranks_column(
    key: &'static str,
    ranks: Vec<Value>,
    unranked: Vec<Value>,
) -> SortColumn {
    let to_maps = |values: Vec<Value>| {
        values
            .into_iter()
            .filter_map(|v| v.as_object().cloned())
            .collect::<Vec<_>>()
    };
    SortColumn {
        key,
        fields: Vec::new(),
        ranks: Some(SortRanks {
            ranks: to_maps(ranks),
            unranked: to_maps(unranked),
        }),
    }
}

pub(super) const NAME_ASCENDING: (&str, bool) = ("name", false);

pub(super) fn by_name() -> Vec<TieBreak> {
    vec![TieBreak {
        path: "name",
        order: ASC,
        nulls_last: true,
    }]
}

/// `KUBERNETES_POD_PHASE_RANKS`: Failed, Unknown, Pending, then Running and Succeeded.
pub(super) const KUBERNETES_POD_PHASE_RANKS: &[&[&str]] = &[
    &["Failed"],
    &["Unknown"],
    &["Pending"],
    &["Running", "Succeeded"],
];

pub(super) fn kubernetes_pod_phase_column() -> SortColumn {
    let known: Vec<&str> = KUBERNETES_POD_PHASE_RANKS
        .iter()
        .flat_map(|r| r.iter().copied())
        .collect();
    ranks_column(
        "phase",
        KUBERNETES_POD_PHASE_RANKS
            .iter()
            .map(|phases| json!({ "phase": includes(phases) }))
            .collect(),
        vec![
            json!({ "phase": includes_none(&known) }),
            json!({ "phase": is_null() }),
        ],
    )
}

pub(super) fn kubernetes_then_by() -> Vec<TieBreak> {
    vec![
        TieBreak {
            path: "namespaceKey",
            order: ASC,
            nulls_last: true,
        },
        TieBreak {
            path: "name",
            order: ASC,
            nulls_last: true,
        },
    ]
}

pub(super) fn kubernetes_namespaced_spec(extra: Vec<SortColumn>) -> SortSpec {
    let mut columns = vec![
        text_column("name", &["name"]),
        text_column("namespace", &["namespaceKey"]),
    ];
    columns.extend(extra);
    columns.push(text_column("cluster", &["kubernetesCluster.name"]));
    SortSpec {
        columns,
        default_sort: ("namespace", false),
        then_by: kubernetes_then_by(),
    }
}

pub(super) fn kubernetes_cluster_scoped_spec(extra: Vec<SortColumn>) -> SortSpec {
    let mut columns = vec![text_column("name", &["name"])];
    columns.extend(extra);
    columns.push(text_column("cluster", &["kubernetesCluster.name"]));
    SortSpec {
        columns,
        default_sort: NAME_ASCENDING,
        then_by: kubernetes_then_by(),
    }
}

pub(super) fn container_host_spec() -> SortSpec {
    SortSpec {
        columns: vec![
            text_column("name", &["name"]),
            collector_status_column(),
            number_column("containers", "containersRunning"),
            text_column("os", &["osType", "osVersion"]),
        ],
        default_sort: NAME_ASCENDING,
        then_by: by_name(),
    }
}

pub(super) fn container_spec(host_name: &'static str) -> SortSpec {
    SortSpec {
        columns: vec![
            text_column("name", &["name"]),
            text_column("image", &["imageName"]),
            number_column("cpu", "latestCpuPercent"),
            number_column("memory", "latestMemoryBytes"),
            text_column("host", &[host_name]),
        ],
        default_sort: NAME_ASCENDING,
        then_by: by_name(),
    }
}

pub(super) fn image_spec(host_name: &'static str) -> SortSpec {
    SortSpec {
        columns: vec![
            text_column("name", &["name"]),
            text_column("host", &[host_name]),
        ],
        default_sort: NAME_ASCENDING,
        then_by: by_name(),
    }
}

pub(super) fn container_inventory_spec(host_name: &'static str) -> SortSpec {
    SortSpec {
        columns: vec![
            text_column("name", &["name"]),
            text_column("driver", &["state"]),
            text_column("host", &[host_name]),
        ],
        default_sort: NAME_ASCENDING,
        then_by: by_name(),
    }
}

pub(super) fn name_spec(columns: Vec<SortColumn>) -> SortSpec {
    SortSpec {
        columns,
        default_sort: NAME_ASCENDING,
        then_by: by_name(),
    }
}

/// `STORAGE_ARRAY_HARDWARE_WIDGET_KINDS`.
pub(super) const STORAGE_ARRAY_HARDWARE_WIDGET_KINDS: &[&str] =
    &["Hardware", "Drive", "Controller"];
/// `STORAGE_ARRAY_CRITICAL_COMPONENT_STATUSES`.
pub(super) const STORAGE_ARRAY_CRITICAL_COMPONENT_STATUSES: &[&str] =
    &["critical", "failed", "missing", "unhealthy"];
/// `STORAGE_ARRAY_WARNING_COMPONENT_STATUSES`.
pub(super) const STORAGE_ARRAY_WARNING_COMPONENT_STATUSES: &[&str] =
    &["degraded", "unknown", "unrecognized", "not ready"];
/// `STORAGE_ARRAY_HARDWARE_UNHEALTHY_FILTER`.
pub(super) const STORAGE_ARRAY_HARDWARE_UNHEALTHY_FILTER: &str = "unhealthy";

pub(super) fn storage_array_unhealthy_statuses() -> Vec<&'static str> {
    STORAGE_ARRAY_CRITICAL_COMPONENT_STATUSES
        .iter()
        .chain(STORAGE_ARRAY_WARNING_COMPONENT_STATUSES)
        .copied()
        .collect()
}

/// The registry: the columns each list widget can be sorted by, how the database orders the
/// whole list by each, the order it always had and its tie-break. `None` for a widget whose
/// rows the registry does not order.
pub(super) fn sort_spec(component_type: &str) -> Option<SortSpec> {
    let spec = match component_type {
        // A monitor whose monitoring is off comes after every monitor that is checked, both
        // ways; among the checked ones a higher priority is worse.
        "MonitorList" => name_spec(vec![
            text_column("name", &["name"]),
            fields_column(
                "status",
                vec![
                    both_ways("disableActiveMonitoring", ASC),
                    field("currentMonitorStatus.priority", DESC, true),
                ],
            ),
            text_column("type", &["monitorType"]),
        ]),
        "IncidentList" => SortSpec {
            columns: vec![
                text_column("title", &["title"]),
                ordered_status_column("state", "currentIncidentState.order", false),
                ordered_status_column("severity", "incidentSeverity.order", false),
                date_column("declared", "createdAt", true),
            ],
            default_sort: ("declared", true),
            then_by: vec![TieBreak {
                path: "createdAt",
                order: DESC,
                nulls_last: false,
            }],
        },
        "AlertList" => SortSpec {
            columns: vec![
                text_column("title", &["title"]),
                ordered_status_column("state", "currentAlertState.order", false),
                ordered_status_column("severity", "alertSeverity.order", false),
                date_column("created", "createdAt", true),
            ],
            default_sort: ("created", true),
            then_by: vec![TieBreak {
                path: "createdAt",
                order: DESC,
                nulls_last: false,
            }],
        },
        // A disabled SLO is not evaluated: by status, budget, SLI or burn rate it comes after
        // every enabled one, both ways.
        "SloList" => SortSpec {
            columns: vec![
                text_column("name", &["name"]),
                fields_column(
                    "status",
                    vec![
                        both_ways("isEnabled", DESC),
                        field("errorBudgetRemainingPercentage", ASC, true),
                    ],
                ),
                fields_column(
                    "sli",
                    vec![
                        both_ways("isEnabled", DESC),
                        field("currentSliPercentage", DESC, true),
                    ],
                ),
                fields_column(
                    "errorBudget",
                    vec![
                        both_ways("isEnabled", DESC),
                        field("errorBudgetRemainingPercentage", DESC, true),
                    ],
                ),
                fields_column(
                    "burnRate",
                    vec![
                        both_ways("isEnabled", DESC),
                        field("currentBurnRate", DESC, true),
                    ],
                ),
            ],
            default_sort: ("errorBudget", false),
            then_by: by_name(),
        },
        "HostList" => name_spec(vec![
            text_column("name", &["name"]),
            collector_status_column(),
            text_column("os", &["osType", "osVersion"]),
            date_column("lastSeen", "lastSeenAt", false),
        ]),
        "KubernetesPodList" => kubernetes_namespaced_spec(vec![kubernetes_pod_phase_column()]),
        "KubernetesNodeList" => {
            kubernetes_cluster_scoped_spec(vec![flag_status_column("status", "isReady")])
        }
        "KubernetesNamespaceList" => kubernetes_cluster_scoped_spec(Vec::new()),
        "KubernetesDeploymentList"
        | "KubernetesStatefulSetList"
        | "KubernetesDaemonSetList"
        | "KubernetesJobList"
        | "KubernetesCronJobList" => kubernetes_namespaced_spec(Vec::new()),
        "DockerHostList" | "PodmanHostList" => container_host_spec(),
        "DockerContainerList" => container_spec("dockerHost.name"),
        "PodmanContainerList" => container_spec("podmanHost.name"),
        "DockerImageList" => image_spec("dockerHost.name"),
        "PodmanImageList" => image_spec("podmanHost.name"),
        "DockerNetworkList" | "DockerVolumeList" => container_inventory_spec("dockerHost.name"),
        "PodmanNetworkList" | "PodmanVolumeList" => container_inventory_spec("podmanHost.name"),
        "ProxmoxNodeList" => name_spec(vec![
            text_column("name", &["name"]),
            flag_status_column("status", "isUp"),
            number_column("cpu", "latestCpuPercent"),
            number_column("memory", "latestMemoryPercent"),
            text_column("cluster", &["proxmoxCluster.name"]),
        ]),
        "ProxmoxGuestList" => name_spec(vec![
            text_column("name", &["name"]),
            number_column("vmid", "vmid"),
            text_column("type", &["guestType"]),
            flag_status_column("status", "isUp"),
            text_column("node", &["parentNodeName"]),
            text_column("cluster", &["proxmoxCluster.name"]),
        ]),
        "VMwareHostList" => name_spec(vec![
            text_column("name", &["name"]),
            number_column("cpu", "latestCpuPercent"),
            number_column("memory", "latestMemoryPercent"),
            text_column("cluster", &["clusterName"]),
            text_column("vcenter", &["vmwareVCenter.name"]),
        ]),
        "VMwareVirtualMachineList" => name_spec(vec![
            text_column("name", &["name"]),
            flag_status_column("power", "isPoweredOn"),
            number_column("cpu", "latestCpuPercent"),
            number_column("memory", "latestMemoryPercent"),
            text_column("host", &["hostName"]),
            text_column("vcenter", &["vmwareVCenter.name"]),
        ]),
        // Not running first, then running but in maintenance, then running and enabled.
        "XcpNgHostList" => name_spec(vec![
            text_column("name", &["name"]),
            ranks_column(
                "status",
                vec![
                    json!({ "isUp": false }),
                    json!({ "isUp": true, "isEnabled": false }),
                    json!({ "isUp": true, "isEnabled": true }),
                ],
                vec![
                    json!({ "isUp": is_null() }),
                    json!({ "isUp": true, "isEnabled": is_null() }),
                ],
            ),
            number_column("cpu", "latestCpuPercent"),
            number_column("memory", "latestMemoryPercent"),
            text_column("pool", &["xcpNgPool.name"]),
        ]),
        "XcpNgVmList" => name_spec(vec![
            text_column("name", &["name"]),
            flag_status_column("status", "isUp"),
            number_column("cpu", "latestCpuPercent"),
            number_column("memory", "latestMemoryPercent"),
            text_column("host", &["parentHostName"]),
            text_column("pool", &["xcpNgPool.name"]),
        ]),
        "DockerSwarmNodeList" => name_spec(vec![
            text_column("name", &["name"]),
            text_column("role", &["role"]),
            flag_status_column("status", "isReady"),
            number_column("cpu", "latestCpuPercent"),
            number_column("memory", "latestMemoryPercent"),
            text_column("cluster", &["dockerSwarmCluster.name"]),
        ]),
        "DockerSwarmServiceList" => name_spec(vec![
            text_column("name", &["name"]),
            text_column("mode", &["serviceMode"]),
            number_column("replicas", "runningReplicas"),
            flag_status_column("status", "isReady"),
            text_column("image", &["image"]),
        ]),
        // OSDs are named by their daemon ("osd.3"). Down but in first, then up but out, down
        // and out, up and in; an OSD missing either flag last.
        "CephOsdList" => SortSpec {
            columns: vec![
                text_column("name", &["externalId"]),
                text_column("host", &["hostname"]),
                ranks_column(
                    "state",
                    vec![
                        json!({ "isUp": false, "isIn": true }),
                        json!({ "isUp": true, "isIn": false }),
                        json!({ "isUp": false, "isIn": false }),
                        json!({ "isUp": true, "isIn": true }),
                    ],
                    vec![
                        json!({ "isUp": is_null() }),
                        json!({ "isUp": not_null(), "isIn": is_null() }),
                    ],
                ),
                text_column("cluster", &["cephCluster.name"]),
            ],
            default_sort: NAME_ASCENDING,
            then_by: vec![TieBreak {
                path: "externalId",
                order: ASC,
                nulls_last: true,
            }],
        },
        "CephPoolList" => name_spec(vec![
            text_column("name", &["name"]),
            number_column("stored", "storedBytes"),
            number_column("objects", "objects"),
            text_column("cluster", &["cephCluster.name"]),
        ]),
        "StorageArrayVolumeList" => name_spec(vec![
            text_column("name", &["name"]),
            number_column("used", "usedBytes"),
            text_column("array", &["storageArray.name"]),
        ]),
        // The statuses that make an array Critical, then Warning, then every other status a
        // component reports; one that reports none last.
        "StorageArrayHardwareList" => name_spec(vec![
            text_column("name", &["name"]),
            text_column("type", &["kind", "componentType"]),
            ranks_column(
                "status",
                vec![
                    json!({ "status": includes(STORAGE_ARRAY_CRITICAL_COMPONENT_STATUSES) }),
                    json!({ "status": includes(STORAGE_ARRAY_WARNING_COMPONENT_STATUSES) }),
                    json!({ "status": includes_none(&storage_array_unhealthy_statuses()) }),
                ],
                vec![json!({ "status": is_null() })],
            ),
            text_column("array", &["storageArray.name"]),
        ]),
        // Spans in the dashboard's window. Status is the span status code: Error (2) worst,
        // then Ok (1), then Unset (0).
        "TraceList" => SortSpec {
            columns: vec![
                fields_column("name", vec![field("name", DESC, false)]),
                fields_column("duration", vec![field("durationUnixNano", DESC, false)]),
                fields_column("status", vec![field("statusCode", DESC, false)]),
                fields_column("time", vec![field("startTime", DESC, false)]),
            ],
            default_sort: ("time", true),
            then_by: vec![TieBreak {
                path: "startTime",
                order: DESC,
                nulls_last: false,
            }],
        },
        _ => return None,
    };
    Some(spec)
}

/// `parseDashboardWidgetSortChoice` read through a widget's columns
/// (`readDashboardWidgetSortChoiceForColumns`): `"<column>:<asc|desc>"`, the column one of the
/// widget's own, else `None`.
pub(super) fn read_sort_choice(value: Option<&Value>, spec: &SortSpec) -> Option<SortChoice> {
    let text = value?.as_str()?;
    if text.is_empty() || js_len(text) > DASHBOARD_WIDGET_SORT_MAX_LENGTH {
        return None;
    }
    let separator = text.rfind(':')?;
    if separator == 0 {
        return None;
    }
    let column = &text[..separator];
    let direction = text[separator + 1..].trim().to_lowercase();
    if column.trim().is_empty() {
        return None;
    }
    let descending = match direction.as_str() {
        "asc" => false,
        "desc" => true,
        _ => return None,
    };
    spec.column(column)?;
    Some(SortChoice {
        column: column.to_string(),
        descending,
    })
}

/// `getDashboardWidgetEffectiveSort`: the choice when the widget has its column, else the
/// order the widget always had.
pub(super) fn effective_sort(spec: &SortSpec, choice: Option<SortChoice>) -> SortChoice {
    match choice {
        Some(choice) if spec.column(&choice.column).is_some() => choice,
        _ => SortChoice {
            column: spec.default_sort.0.to_string(),
            descending: spec.default_sort.1,
        },
    }
}

/// `buildSort`: the first place a field takes in the order is the one that counts, and only a
/// descending order that keeps empty values last says so.
pub(super) fn build_sort(entries: Vec<(&'static str, SortOrder, bool)>) -> Vec<SortTerm> {
    let mut placed: HashSet<&str> = HashSet::new();
    let mut sort = Vec::new();
    for (path, order, nulls_last) in entries {
        if !placed.insert(path) {
            continue;
        }
        sort.push(SortTerm {
            path: path.to_string(),
            order,
            nulls_last: nulls_last && order == DESC,
        });
    }
    sort
}

pub(super) fn tie_break_entries(spec: &SortSpec) -> Vec<(&'static str, SortOrder, bool)> {
    spec.then_by
        .iter()
        .map(|t| (t.path, t.order, t.nulls_last))
        .collect()
}

/// `getDashboardWidgetListSort`: a column's fields, each its way, then the tie-break.
pub(super) fn list_sort(spec: &SortSpec, choice: &SortChoice) -> Vec<SortTerm> {
    let mut entries = Vec::new();
    if let Some(column) = spec.column(&choice.column) {
        for field in &column.fields {
            let order = if choice.descending || field.both_ways {
                field.when_descending
            } else {
                field.when_descending.flip()
            };
            entries.push((field.path, order, field.nulls_last));
        }
    }
    entries.extend(tie_break_entries(spec));
    build_sort(entries)
}

/// `getDashboardWidgetListSortSelect` merged into `select` (`withDashboardWidgetListSortSelect`):
/// the related records' fields the widget's orders read.
pub(super) fn with_sort_select(
    spec: &SortSpec,
    mut select: Map<String, Value>,
) -> Map<String, Value> {
    let paths = spec
        .columns
        .iter()
        .flat_map(|column| column.fields.iter().map(|f| f.path))
        .chain(spec.then_by.iter().map(|t| t.path));
    for path in paths {
        let parts: Vec<&str> = path.split('.').collect();
        let [relation, related_field] = parts.as_slice() else {
            continue;
        };
        let entry = select
            .entry(relation.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        if let Some(relation_select) = entry.as_object_mut() {
            relation_select.insert(related_field.to_string(), Value::Bool(true));
        }
    }
    select
}

/// One read of a list: the query and the database order.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadStep {
    /// The rows it reads.
    pub query: Map<String, Value>,
    /// Their order.
    pub sort: Vec<SortTerm>,
}

pub(super) enum Combined {
    Condition(Value),
    Drop,
    Cannot,
}

pub(super) fn is_plain(value: &Value) -> bool {
    matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_))
}

/// `combineCondition`: a rank's condition on a field, read with the widget's own on the same
/// field as one condition both must hold.
pub(super) fn combine_condition(widget: Option<&Value>, rank: &Value) -> Combined {
    let Some(widget) = widget else {
        return Combined::Condition(rank.clone());
    };
    let rank_type = typed(rank).map(|(tag, _)| tag);
    let rank_values = |tag: &str| -> Vec<Value> {
        match typed(rank) {
            Some((t, map)) if t == tag => map
                .get("value")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    };
    if is_plain(widget) {
        if is_plain(rank) {
            return if widget == rank {
                Combined::Condition(widget.clone())
            } else {
                Combined::Drop
            };
        }
        return match rank_type {
            Some("Includes") => {
                if rank_values("Includes").contains(widget) {
                    Combined::Condition(widget.clone())
                } else {
                    Combined::Drop
                }
            }
            Some("IncludesNone") => {
                if rank_values("IncludesNone").contains(widget) {
                    Combined::Drop
                } else {
                    Combined::Condition(widget.clone())
                }
            }
            Some("IsNull") => Combined::Drop,
            Some("NotNull") => Combined::Condition(widget.clone()),
            _ => Combined::Cannot,
        };
    }
    if let Some(widget_values) = included_values(widget) {
        if is_plain(rank) {
            return if widget_values.contains(rank) {
                Combined::Condition(rank.clone())
            } else {
                Combined::Drop
            };
        }
        let as_includes = |values: Vec<Value>| json!({ "_type": "Includes", "value": values });
        return match rank_type {
            Some("Includes") => {
                let ranked = rank_values("Includes");
                let both: Vec<Value> = widget_values
                    .iter()
                    .filter(|v| ranked.contains(v))
                    .cloned()
                    .collect();
                if both.is_empty() {
                    Combined::Drop
                } else {
                    Combined::Condition(as_includes(both))
                }
            }
            Some("IncludesNone") => {
                let excluded = rank_values("IncludesNone");
                let rest: Vec<Value> = widget_values
                    .iter()
                    .filter(|v| !excluded.contains(v))
                    .cloned()
                    .collect();
                if rest.is_empty() {
                    Combined::Drop
                } else {
                    Combined::Condition(as_includes(rest))
                }
            }
            Some("IsNull") => Combined::Drop,
            Some("NotNull") => Combined::Condition(as_includes(widget_values.clone())),
            _ => Combined::Cannot,
        };
    }
    Combined::Cannot
}

pub(super) enum RankQuery {
    Query(Map<String, Value>),
    Empty,
    Cannot,
}

/// `getRankQuery`: the widget's query with one rank's conditions added.
pub(super) fn rank_query(query: &Map<String, Value>, rank: &Map<String, Value>) -> RankQuery {
    let mut ranked = query.clone();
    for (field, condition) in rank {
        match combine_condition(query.get(field), condition) {
            Combined::Cannot => return RankQuery::Cannot,
            Combined::Drop => return RankQuery::Empty,
            Combined::Condition(value) => {
                ranked.insert(field.clone(), value);
            }
        }
    }
    RankQuery::Query(ranked)
}

/// `getDashboardWidgetListReadSteps`: one read for a column the database orders, one per rank
/// (worst first, or best first ascending) for a status read rank by rank.
pub(super) fn list_read_steps(
    spec: &SortSpec,
    choice: &SortChoice,
    query: &Map<String, Value>,
) -> Vec<ReadStep> {
    let effective = effective_sort(spec, Some(choice.clone()));
    let Some(ranks) = spec
        .column(&effective.column)
        .and_then(|c| c.ranks.as_ref())
    else {
        return vec![ReadStep {
            query: query.clone(),
            sort: list_sort(spec, &effective),
        }];
    };
    let tie_break = build_sort(tie_break_entries(spec));
    let mut ordered: Vec<&Map<String, Value>> = ranks.ranks.iter().collect();
    if !effective.descending {
        ordered.reverse();
    }
    ordered.extend(ranks.unranked.iter());
    let mut steps = Vec::new();
    for rank in ordered {
        match rank_query(query, rank) {
            RankQuery::Cannot => {
                // The widget narrows this field in a way the ranks cannot be read within: read
                // the list in one go, in its tie-break order.
                return vec![ReadStep {
                    query: query.clone(),
                    sort: tie_break,
                }];
            }
            RankQuery::Empty => {}
            RankQuery::Query(ranked) => steps.push(ReadStep {
                query: ranked,
                sort: tie_break.clone(),
            }),
        }
    }
    steps
}
