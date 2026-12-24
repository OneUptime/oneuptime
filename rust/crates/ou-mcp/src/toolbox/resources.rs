//! The infrastructure a project watches - its hosts, clusters, databases, network devices and
//! cloud resources - and the telemetry of one of them
//! (`Common/Server/Utils/AI/Toolbox/ResourceTools.ts`).

use std::collections::{BTreeMap, HashMap};

use ou_ai::read_widgets::{ReadWidget, Series};
use ou_ai::setup_actions::words::{term, text as said, Sentence};
use ou_analytics_api::query_rewrites::{
    resolve_resource_entity_scopes, RESOURCE_ENTITY_SCOPES_KEY, RESOURCE_FILTERS_KEY,
};
use ou_db_pg::PgRow;
use serde_json::{json, Map, Value};

use super::args::{iso, Args, TimeRange};
use super::attributes::{attribute_filter, group_by, plan_read, Interval};
use super::azure_metrics::{choose_aggregation, ReadAggregation};
use super::citation::{window_words, CitationTarget};
use super::error::ToolError;
use super::metrics::{aggregate, is_aggregation, read_grouped};
use super::read::{
    between, contains, moment_text, number, object, plain, round2, rows_of, text, Page, Reader,
};
use super::serialize::{serialize_rows, Row, HIDE_ALL};
use super::shown::{field, window as window_of, window_line};
use super::{
    Gate, ToolOutput, RESOURCE_LOG_READERS, RESOURCE_METRIC_READERS, RESOURCE_TRACE_READERS,
};
use crate::caller::parse_node_uuid;

/// The most buckets a resource's logs and traces are read in.
const MAX_BUCKETS: f64 = 48.0;

/// What an agent is told of every read of one resource's telemetry.
const SCOPE_NOTE: &str = "Scope is the parent resource; no individual child identity or namespace was selected. Missing telemetry is not evidence of health.";

/// How a resource's telemetry is told from everything else's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Identity {
    /// By the name this column holds, which its telemetry carries.
    Named(&'static str),
    /// A network device: by its id, which what is measured of it carries.
    Device,
    /// A database: by its endpoints, and by the pods and containers it runs as.
    Database,
    /// A cloud resource: by the attributes it was found with.
    Cloud,
}

/// A kind of infrastructure resource (`AIResourceType`, `RESOURCE_DESCRIPTORS`).
#[derive(Debug)]
pub(super) struct Kind {
    /// The table of its records, which is also what an agent calls it.
    pub(super) table: &'static str,
    /// What the dashboard calls one, and several.
    label: &'static str,
    plural: &'static str,
    /// What the telemetry routes call a filter on it (`RESOURCE_FACET_KEYS`).
    filter: &'static str,
    identity: Identity,
    /// What is read of a record besides its name and its state. Named one by one: a record can
    /// hold the credentials of an SSH or an SNMP connection, and is never read whole.
    fields: &'static [&'static str],
}

static KINDS: [Kind; 16] = [
    Kind {
        table: "Host",
        label: "Host",
        plural: "Hosts",
        filter: "hostId",
        identity: Identity::Named("hostIdentifier"),
        fields: &[
            "hostIdentifier",
            "cpuCores",
            "totalMemoryBytes",
            "processCount",
        ],
    },
    Kind {
        table: "DockerHost",
        label: "Docker Host",
        plural: "Docker Hosts",
        filter: "dockerHostId",
        identity: Identity::Named("hostIdentifier"),
        fields: &[
            "hostIdentifier",
            "containersRunning",
            "containersStopped",
            "containersPaused",
        ],
    },
    Kind {
        table: "PodmanHost",
        label: "Podman Host",
        plural: "Podman Hosts",
        filter: "podmanHostId",
        identity: Identity::Named("hostIdentifier"),
        fields: &[
            "hostIdentifier",
            "containersRunning",
            "containersStopped",
            "containersPaused",
        ],
    },
    Kind {
        table: "KubernetesCluster",
        label: "Kubernetes Cluster",
        plural: "Kubernetes Clusters",
        filter: "kubernetesClusterId",
        identity: Identity::Named("clusterIdentifier"),
        fields: &[
            "clusterIdentifier",
            "provider",
            "nodeCount",
            "podCount",
            "namespaceCount",
        ],
    },
    Kind {
        table: "DockerSwarmCluster",
        label: "Docker Swarm Cluster",
        plural: "Docker Swarm Clusters",
        filter: "dockerSwarmClusterId",
        identity: Identity::Named("name"),
        fields: &[
            "nodeCount",
            "readyNodeCount",
            "managerNodeCount",
            "serviceCount",
            "taskCount",
            "runningTaskCount",
            "stackCount",
        ],
    },
    Kind {
        table: "ProxmoxCluster",
        label: "Proxmox Cluster",
        plural: "Proxmox Clusters",
        filter: "proxmoxClusterId",
        identity: Identity::Named("name"),
        fields: &[
            "nodeCount",
            "onlineNodeCount",
            "guestCount",
            "storageCount",
            "guestsWithoutBackupCount",
        ],
    },
    Kind {
        table: "OpenStackCloud",
        label: "OpenStack Cloud",
        plural: "OpenStack Clouds",
        filter: "openStackCloudId",
        identity: Identity::Named("name"),
        fields: &[
            "regionCount",
            "hypervisorCount",
            "instanceCount",
            "activeInstanceCount",
            "volumeCount",
            "networkCount",
            "serviceCount",
            "downServiceCount",
        ],
    },
    Kind {
        table: "VMwareVCenter",
        label: "vCenter",
        plural: "vCenters",
        filter: "vmwareVCenterId",
        identity: Identity::Named("name"),
        fields: &[
            "datacenterCount",
            "clusterCount",
            "hostCount",
            "vmCount",
            "poweredOnVmCount",
            "datastoreCount",
        ],
    },
    Kind {
        table: "XcpNgPool",
        label: "XCP-ng Pool",
        plural: "XCP-ng Pools",
        filter: "xcpNgPoolId",
        // Its telemetry carries its XAPI id, never its name.
        identity: Identity::Named("poolIdentifier"),
        fields: &[
            "poolIdentifier",
            "xenOrchestraName",
            "hostCount",
            "runningHostCount",
            "disabledHostCount",
            "vmCount",
            "runningVmCount",
            "storageRepositoryCount",
            "storageCapacityBytes",
            "storageUsedBytes",
        ],
    },
    Kind {
        table: "CephCluster",
        label: "Ceph Cluster",
        plural: "Ceph Clusters",
        filter: "cephClusterId",
        identity: Identity::Named("name"),
        fields: &[
            "healthStatus",
            "capacityUsedPercent",
            "monCount",
            "osdCount",
            "osdUpCount",
            "osdInCount",
            "poolCount",
        ],
    },
    Kind {
        table: "StorageArray",
        label: "Storage Array",
        plural: "Storage Arrays",
        filter: "storageArrayId",
        identity: Identity::Named("name"),
        fields: &[
            "storageSystem",
            "osVersion",
            "healthStatus",
            "capacityUsedPercent",
            "openAlertCount",
            "criticalAlertCount",
            "volumeCount",
            "hostCount",
            "fileSystemCount",
            "bucketCount",
            "unhealthyHardwareCount",
        ],
    },
    Kind {
        table: "ServerlessFunction",
        label: "Serverless Function",
        plural: "Serverless Functions",
        filter: "serverlessFunctionId",
        identity: Identity::Named("functionIdentifier"),
        fields: &[
            "functionIdentifier",
            "cloudPlatform",
            "cloudProvider",
            "cloudRegion",
            "runtimeName",
        ],
    },
    Kind {
        table: "CloudResource",
        label: "Cloud Resource",
        plural: "Cloud Resources",
        filter: "cloudResourceId",
        identity: Identity::Cloud,
        fields: &[
            "resourceIdentifier",
            "cloudResourceKind",
            "cloudResourceType",
            "providerResourceId",
            "cloudPlatform",
            "cloudProvider",
            "cloudAccountId",
            "cloudRegion",
            "cloudResourceGroup",
            "telemetryAttributes",
            "runtimeName",
        ],
    },
    Kind {
        table: "IoTFleet",
        label: "IoT Fleet",
        plural: "IoT Fleets",
        filter: "iotFleetId",
        identity: Identity::Named("name"),
        fields: &["deviceCount", "onlineDeviceCount"],
    },
    Kind {
        table: "NetworkDevice",
        label: "Network Device",
        plural: "Network Devices",
        filter: "networkDeviceId",
        identity: Identity::Device,
        fields: &[
            "isReachable",
            "isSnmpReachable",
            "interfacesTotal",
            "interfacesUp",
            "interfacesDown",
            "lastPolledAt",
        ],
    },
    Kind {
        table: "DatabaseServer",
        label: "Database",
        plural: "Databases",
        filter: "databaseServerId",
        identity: Identity::Database,
        fields: &[
            "dbSystem",
            "dbVersion",
            "serverAddress",
            "serverPort",
            "discoverySource",
            "instanceCount",
            "collectorLastSeenAt",
        ],
    },
];

impl Kind {
    /// The kind `resourceType` names (`getResourceType`).
    pub(super) fn asked(args: &Args<'_>) -> Result<&'static Self, ToolError> {
        args.string("resourceType")
            .and_then(|name| KINDS.iter().find(|kind| kind.table == name))
            .ok_or_else(|| {
                let names: Vec<&str> = KINDS.iter().map(|kind| kind.table).collect();
                ToolError::bad_data(format!("resourceType must be one of {}.", names.join(", ")))
            })
    }

    /// What is read of a record (`getFields`).
    fn columns(&self) -> impl Iterator<Item = &'static str> + '_ {
        ["_id", "name", "lastSeenAt", "isArchived"]
            .into_iter()
            // A network device is polled: no collector of its own connects.
            .chain((self.identity != Identity::Device).then_some("otelCollectorStatus"))
            .chain(self.fields.iter().copied())
    }

    fn select(&self) -> Value {
        Value::Object(
            self.columns()
                .map(|column| (column.to_owned(), json!(true)))
                .collect(),
        )
    }

    /// Whether it sends data only while it runs, and so is quiet whenever it is not used.
    fn runs_on_demand(&self) -> bool {
        self.table == "ServerlessFunction"
    }

    /// What its containers are run by, as their telemetry says it.
    fn runtime(&self) -> Option<&'static str> {
        match self.table {
            "DockerHost" => Some("docker"),
            "PodmanHost" => Some("podman"),
            _ => None,
        }
    }

    /// The dashboard's page of one resource, or of all of this kind (`resourceTarget`).
    pub(super) fn page(&self, id: Option<&str>) -> CitationTarget {
        match id {
            Some(id) => CitationTarget::page("TelemetryResourceView")
                .with("resourceType", self.table)
                .with("resourceId", id),
            None => CitationTarget::page("TelemetryResources").with("resourceType", self.table),
        }
    }
}

/// The resource `resourceId` names (`getResourceId`); none when the argument was not sent.
fn resource_id(args: &Args<'_>) -> Result<Option<String>, ToolError> {
    if args.raw("resourceId").is_none() {
        return Ok(None);
    }
    args.string("resourceId")
        .filter(|id| parse_node_uuid(id).is_some())
        .map(|id| Some(id.to_owned()))
        .ok_or_else(|| {
            ToolError::bad_data(
                "resourceId must be a valid OneUptime UUID. Resolve names with query_telemetry_resources.",
            )
        })
}

/// What of a resource's telemetry is read (`ResourceSignal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Signal {
    Metrics,
    Logs,
    Traces,
}

impl Signal {
    fn asked(args: &Args<'_>) -> Result<Self, ToolError> {
        match args.string("signal") {
            Some("metrics") => Ok(Self::Metrics),
            Some("logs") => Ok(Self::Logs),
            Some("traces") => Ok(Self::Traces),
            _ => Err(ToolError::bad_data(
                "signal must be metrics, logs or traces.",
            )),
        }
    }

    /// Who reads it of a resource.
    pub(super) const fn gate(self) -> Gate {
        Gate::AnyOf(match self {
            Self::Metrics => RESOURCE_METRIC_READERS,
            Self::Logs => RESOURCE_LOG_READERS,
            Self::Traces => RESOURCE_TRACE_READERS,
        })
    }
}

/// Who may list resources: whoever may read the kind asked for.
pub(super) fn inventory_gates(args: &Args<'_>) -> Result<Vec<Gate>, ToolError> {
    Ok(vec![Gate::ReadsTable(Kind::asked(args)?.table)])
}

/// Who may read a resource's telemetry: whoever may read its kind, and that telemetry.
pub(super) fn telemetry_gates(args: &Args<'_>) -> Result<Vec<Gate>, ToolError> {
    let kind = Kind::asked(args)?;
    Ok(vec![
        Gate::ReadsTable(kind.table),
        Signal::asked(args)?.gate(),
    ])
}

/// What a record says of `column`, or that it does not say.
fn shown(record: &PgRow, column: &str) -> Value {
    let value = match column.ends_with("At") {
        true => moment_text(record, column),
        false => plain(record, column).cloned().unwrap_or(Value::Null),
    };
    match value {
        Value::Null => json!("unknown"),
        value => value,
    }
}

/// A serverless function's status in the dashboard's words (`getServerlessFunctionStatus`): read
/// raw, "disconnected" says of a function nobody called that it lost its connection.
fn status_on_demand(record: &PgRow) -> &'static str {
    let is_receiving = text(record, "otelCollectorStatus").is_some_and(|status| {
        ["connected", "active"]
            .iter()
            .any(|receiving| status.eq_ignore_ascii_case(receiving))
    });
    if is_receiving {
        "Receiving data"
    } else if moment_text(record, "lastSeenAt").is_null() {
        "Waiting for data"
    } else {
        "No recent invocations"
    }
}

const ON_DEMAND_NOTE: &str = " A function's status is one of: Receiving data (data arrived in the last 15 minutes); No recent invocations (nothing for 15 minutes: a function sends data only while it runs, so this is normal when nothing has invoked it, and is not a fault or a broken connection on its own); Waiting for data (nothing has ever arrived).";

/// `query_telemetry_resources`: the resources of one kind, their ids, when they were last seen and
/// what is counted of them.
pub(super) async fn query_telemetry_resources(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let kind = Kind::asked(&args)?;
    let id = resource_id(&args)?;
    let mut query = Map::from_iter([("projectId".to_owned(), json!(read.project_id()))]);
    let page = match &id {
        Some(id) => {
            query.insert("_id".to_owned(), json!(id));
            Page::first(1)
        }
        None => {
            if args.boolean("includeArchived") != Some(true) {
                query.insert("isArchived".to_owned(), json!(false));
            }
            let held = |key: &str, default, min, max| {
                u32::try_from(args.number(key, default, min, max)).unwrap_or_default()
            };
            Page {
                skip: held("skip", 0, 0, 500),
                limit: held("limit", 20, 1, 50),
            }
        }
    };
    if let Some(words) = args.string("search") {
        query.insert("name".to_owned(), contains(words));
    }
    let records = read
        .records(
            kind.table,
            Value::Object(query),
            kind.select(),
            json!({ "name": "ASC" }),
            page,
        )
        .await?;
    let rows: Vec<Row> = records.iter().map(|record| row_of(kind, record)).collect();

    let is_cut = id.is_none() && rows.len() >= page.limit as usize;
    let mut result = serialize_rows(&rows, HIDE_ALL);
    result.is_truncated |= is_cut;
    result.text = format!(
        "{}\nInventory snapshots are as of lastSeenAt; missing values are unknown. Collector connection is not workload health. Results are limited to resources you can read.{}{}",
        result.text,
        if kind.runs_on_demand() { ON_DEMAND_NOTE } else { "" },
        if is_cut {
            " Result limit reached; paginate before making fleet-wide claims."
        } else {
            ""
        },
    );
    Ok(ToolOutput::of(
        result,
        Sentence::of("{{name}}", vec![("name", term(kind.plural))]),
        kind.page(id.as_deref()),
    ))
}

/// A resource as a line of the inventory.
fn row_of(kind: &Kind, record: &PgRow) -> Row {
    let mut row: Row = vec![("resourceType", json!(kind.table))];
    for column in kind.columns() {
        match column {
            "_id" => row.push(("resourceId", shown(record, "_id"))),
            // Its words, below, say it instead.
            "otelCollectorStatus" if kind.runs_on_demand() => {}
            column => row.push((column, shown(record, column))),
        }
    }
    if kind.runs_on_demand() {
        row.push(("status", json!(status_on_demand(record))));
    }
    row
}

/// One resource, as its reader reads it, and what its telemetry is found by
/// (`ScopedResource`).
pub(super) struct Scoped {
    kind: &'static Kind,
    id: String,
    pub(super) record: PgRow,
    /// Whether its telemetry is found by the resource itself - its id, and the name its telemetry
    /// carries - and not by [`Self::attributes`] alone.
    is_by_resource: bool,
    /// The attributes its telemetry has, whatever else is asked of it.
    attributes: Map<String, Value>,
    note: String,
}

/// The resource `id`, read as the caller, and what its telemetry is found by
/// (`readScopedResource`): one the caller may not read, or of another project, is not found, and
/// no telemetry is read for it.
pub(super) async fn read_scoped(
    read: Reader<'_>,
    kind: &'static Kind,
    id: &str,
    signal: Signal,
) -> Result<Scoped, ToolError> {
    let record = read
        .records(
            kind.table,
            json!({ "projectId": read.project_id(), "_id": id }),
            kind.select(),
            json!({}),
            Page::first(1),
        )
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| {
            ToolError::bad_data("Resource not found or you do not have access to it.")
        })?;
    scope_of(kind, id, record, signal)
}

/// What a resource's telemetry is found by (`buildAIResourceTelemetryScope`). What cannot be told
/// from the rest is refused: it is never read as everybody's.
fn scope_of(
    kind: &'static Kind,
    id: &str,
    record: PgRow,
    signal: Signal,
) -> Result<Scoped, ToolError> {
    let mut attributes = Map::new();
    let mut is_by_resource = true;
    let mut note = SCOPE_NOTE.to_owned();
    match kind.identity {
        Identity::Named(column) => {
            if text(&record, column).is_none() {
                return Err(ToolError::bad_data(
                    "This resource has no telemetry identifier yet; its telemetry cannot be scoped safely.",
                ));
            }
            match (kind.runtime(), signal) {
                (Some(_), Signal::Traces) => note.push_str(" Traces match the host, as in the resource dashboard; they are not attributed to a particular container runtime."),
                (Some(runtime), _) => {
                    attributes.insert("resource.container.runtime".to_owned(), json!(runtime));
                }
                (None, _) => {}
            }
        }
        Identity::Device if signal == Signal::Logs => {
            is_by_resource = false;
            attributes.insert("networkDevice.id".to_owned(), json!(id));
        }
        Identity::Device => note.push_str(" Network metrics use the device's primary ID; traces are only spans explicitly assigned to that device."),
        Identity::Database => note.push_str(" A database's telemetry is its own collector / Database Agent data plus everything carrying one of its endpoints or workload members: application database calls, and the logs and metrics of the pods and containers it runs as."),
        Identity::Cloud => {
            is_by_resource = false;
            attributes = cloud_attributes(&record)?;
            if is_monitored_by_its_cloud(&record) {
                note.push_str(" A cloud resource discovered from cloud monitoring has the metrics its provider publishes about it (Azure Monitor, CloudWatch, Cloud Monitoring) - no logs or traces of its own.");
            }
        }
    }
    Ok(Scoped {
        kind,
        id: id.to_owned(),
        record,
        is_by_resource,
        attributes,
        note,
    })
}

/// Whether a cloud resource was found in its cloud's own monitoring, and is not an environment
/// that sends telemetry itself (`CloudResourceKind.Resource`).
fn is_monitored_by_its_cloud(record: &PgRow) -> bool {
    text(record, "cloudResourceKind").as_deref() == Some("resource")
}

/// The attributes a cloud resource's telemetry has: the ones its metrics were found with, never
/// the account's, which every resource of the account shares; or the environment it runs in.
fn cloud_attributes(record: &PgRow) -> Result<Map<String, Value>, ToolError> {
    if is_monitored_by_its_cloud(record) {
        let found: Map<String, Value> = object(
            plain(record, "telemetryAttributes")
                .cloned()
                .unwrap_or(Value::Null),
        )
        .into_iter()
        .filter(|(_, value)| value.as_str().is_some_and(|text| !text.is_empty()))
        .collect();
        return match found.is_empty() {
            true => Err(ToolError::bad_data(
                "This cloud resource has no recorded metric attributes yet; its telemetry cannot be scoped safely.",
            )),
            false => Ok(found),
        };
    }
    let attributes: Map<String, Value> = [
        ("cloudPlatform", "resource.cloud.platform"),
        ("cloudAccountId", "resource.cloud.account.id"),
        ("cloudRegion", "resource.cloud.region"),
    ]
    .into_iter()
    .filter_map(|(column, key)| Some((key.to_owned(), json!(text(record, column)?))))
    .collect();
    if !attributes.contains_key("resource.cloud.platform") {
        return Err(ToolError::bad_data(
            "This cloud environment has no cloud platform identity yet; its telemetry cannot be scoped safely.",
        ));
    }
    Ok(attributes)
}

impl Scoped {
    /// The resource as the telemetry routes take a filter on one.
    fn selection(&self) -> Value {
        json!({ self.kind.filter: [&self.id] })
    }

    /// Its attributes with the caller's added (`mergeScopeAttributes`): a filter narrows a
    /// resource's telemetry, and never points it elsewhere.
    fn attributes_with(
        &self,
        asked: Option<&Map<String, Value>>,
    ) -> Result<Map<String, Value>, ToolError> {
        let mut attributes = asked.cloned().unwrap_or_default();
        for (key, scoped) in &self.attributes {
            if attributes.get(key).is_some_and(|given| given != scoped) {
                return Err(ToolError::bad_data(format!(
                    "{key} is part of this resource's scope ({}) and cannot be filtered to another value.",
                    scoped.as_str().unwrap_or_default()
                )));
            }
            attributes.insert(key.clone(), scoped.clone());
        }
        Ok(attributes)
    }

    /// The query of its metrics in `window`, those that have `attributes` alone. The metrics' route
    /// takes a resource as what it is found by, which the other routes work out themselves.
    pub(super) async fn metrics_in(
        &self,
        read: Reader<'_>,
        window: TimeRange,
        attributes: Option<&Map<String, Value>>,
    ) -> Result<Map<String, Value>, ToolError> {
        let mut query = Map::from_iter([("time".to_owned(), between(window.start, window.end))]);
        let attributes = self.attributes_with(attributes)?;
        if self.is_by_resource {
            let pool = read.pool.ok_or_else(|| {
                ToolError::bad_data("This server has no telemetry store to read. Nothing was read.")
            })?;
            let scopes = resolve_resource_entity_scopes(
                Some(&self.selection()),
                None,
                Some(pool),
                Some(read.project_id()),
            )
            .await;
            if scopes.is_empty() {
                return Err(ToolError::bad_data(
                    "This resource's telemetry cannot be told from the rest. Nothing was read.",
                ));
            }
            query.insert(RESOURCE_ENTITY_SCOPES_KEY.to_owned(), json!(scopes));
        } else if attributes.is_empty() {
            return Err(ToolError::bad_data(
                "This resource's telemetry cannot be told from the rest. Nothing was read.",
            ));
        }
        if !attributes.is_empty() {
            query.insert("attributes".to_owned(), Value::Object(attributes));
        }
        Ok(query)
    }

    /// What a request of its logs or its spans in `window` asks for.
    fn request(&self, window: TimeRange) -> Map<String, Value> {
        let mut body = Map::from_iter([
            ("startTime".to_owned(), json!(iso(window.start))),
            ("endTime".to_owned(), json!(iso(window.end))),
            (
                "bucketSizeInMinutes".to_owned(),
                json!((window.minutes() / MAX_BUCKETS).ceil().max(1.0) as i64),
            ),
        ]);
        if self.is_by_resource {
            body.insert(RESOURCE_FILTERS_KEY.to_owned(), self.selection());
        }
        if !self.attributes.is_empty() {
            body.insert(
                "attributes".to_owned(),
                Value::Object(self.attributes.clone()),
            );
        }
        body
    }

    /// A read of its telemetry: the rows, what is said of them, and its page (`resultForRows`).
    fn output(&self, read: Telemetry<'_>, rows: &[Row]) -> ToolOutput {
        let mut result = serialize_rows(rows, HIDE_ALL);
        result.is_truncated |= read.is_cut;
        result.text = format!(
            "{}\n{} Requested window: {}. {}",
            result.text,
            self.note,
            window_words(read.window.start, read.window.end),
            read.note
        );
        let label = match (read.signal, read.by) {
            (Signal::Logs, _) => "{{kind}} logs, {{start}} – {{end}}",
            (Signal::Traces, _) => "{{kind}} traces, {{start}} – {{end}}",
            (Signal::Metrics, None) => "{{kind}} metrics, {{start}} – {{end}}",
            (Signal::Metrics, Some(_)) => "{{kind}} metrics by {{groupBy}}, {{start}} – {{end}}",
        };
        let mut values = window_of(read.window.start, read.window.end);
        values.push(("kind", term(self.kind.label)));
        values.extend(read.by.map(|by| ("groupBy", said(by))));
        ToolOutput::of(
            result,
            Sentence::of(label, values),
            self.kind.page(Some(&self.id)),
        )
        .showing(read.chart)
    }
}

/// What was read of a resource's telemetry, and how much of it.
struct Telemetry<'a> {
    signal: Signal,
    window: TimeRange,
    /// The attributes it is told apart by, when it is.
    by: Option<&'a str>,
    note: String,
    is_cut: bool,
    /// A metric over time.
    chart: Option<ReadWidget>,
}

/// `query_resource_telemetry`: the metrics, the log volume or the operations of one resource.
pub(super) async fn query_resource_telemetry(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let kind = Kind::asked(&args)?;
    let id = resource_id(&args)?.ok_or_else(|| {
        ToolError::bad_data("resourceId is required. Find it with query_telemetry_resources.")
    })?;
    let signal = Signal::asked(&args)?;
    let window = args.time_range(1, 30)?;
    let scoped = read_scoped(read, kind, &id, signal).await?;
    match signal {
        Signal::Metrics => metrics_of(read, args, &scoped, window).await,
        Signal::Logs => logs_of(read, args, &scoped, window).await,
        Signal::Traces => traces_of(read, args, &scoped, window).await,
    }
}

/// How many names or operations are asked for.
fn limit(args: &Args<'_>) -> usize {
    usize::try_from(args.number("limit", 20, 1, 50)).unwrap_or(20)
}

/// One metric of a resource, over time or over the whole window; or the names of those it
/// reported.
async fn metrics_of(
    read: Reader<'_>,
    args: Args<'_>,
    scoped: &Scoped,
    window: TimeRange,
) -> Result<ToolOutput, ToolError> {
    let requested = args.string("aggregationType");
    if requested.is_some_and(|requested| !is_aggregation(requested)) {
        return Err(ToolError::bad_data("Invalid aggregationType."));
    }
    let mode = args.string("mode").unwrap_or("trend");
    if !["trend", "summary"].contains(&mode) {
        return Err(ToolError::bad_data("mode must be trend or summary."));
    }
    let asked = attribute_filter(&args)?;
    let group_by = group_by(&args)?;
    let mut query = scoped.metrics_in(read, window, asked.as_ref()).await?;
    let Some(name) = args.string("metricName") else {
        if !group_by.is_empty() {
            return Err(ToolError::bad_data("groupBy needs a metricName. Omit both first to discover the metric names this resource reports."));
        }
        return metric_names(read, scoped, &query, window, limit(&args)).await;
    };
    query.insert("name".to_owned(), json!(name));

    let plan = plan_read(name, asked.as_ref(), group_by);
    let interval = match mode {
        "summary" => Interval::Total,
        _ => Interval::for_trend(window),
    };
    let ReadAggregation {
        aggregation,
        explanation,
    } = choose_aggregation(
        requested,
        name,
        query.get("attributes").and_then(Value::as_object),
        interval,
    );
    const COUNTERS: &str = "Counter Sum is a sum of exported samples, not a rate or increase.";
    let chart = |title: &'static str, by: Option<&str>, lines: &[Series]| {
        (mode == "trend" && !lines.is_empty()).then(|| {
            let mut values = vec![("aggregation", said(&aggregation)), ("metric", said(name))];
            values.extend(by.map(|by| ("groupBy", said(by))));
            ReadWidget::lines_over_time(&Sentence::of(title, values), lines)
                .saying(&window_line(window.start, window.end))
                .with("bucketTimezone", json!(interval.calendar_time_zone()))
        })
    };

    if !plan.group_by.is_empty() {
        let grouped =
            read_grouped(read, &aggregation, &query, plan.group_by, interval, window).await?;
        let note = sentences([
            format!("Metric {aggregation}; {mode}."),
            explanation,
            plan.note,
            grouped.description(),
            interval.calendar_note().unwrap_or_default(),
            COUNTERS.to_owned(),
        ]);
        let by = grouped.by();
        return Ok(scoped.output(
            Telemetry {
                signal: Signal::Metrics,
                window,
                by: Some(&by),
                note,
                is_cut: grouped.is_cut,
                chart: chart(
                    "{{aggregation}} of {{metric}} by {{groupBy}}",
                    Some(&by),
                    &grouped.lines(),
                ),
            },
            &grouped.rows(),
        ));
    }

    let request = json!({
        "aggregationInterval": interval.name(),
        "sort": { "time": "ASC" },
        "limit": 50,
    });
    let values = aggregate(read, &aggregation, &query, window, request.clone()).await?;
    // A distribution nobody observed anything in adds up to zero: how many points there were
    // tells that from a zero that was measured.
    let counts = match aggregation.as_str() {
        "Count" => values.clone(),
        _ => aggregate(read, "Count", &query, window, request).await?,
    };
    let is_cut = [&values, &counts].into_iter().any(was_cut);
    let rows = points(&rows_of(&values, "data"), &rows_of(&counts, "data"));
    let points: Vec<(String, Option<f64>)> = rows
        .iter()
        .filter_map(|row| {
            let at = field(row, "timestamp").as_str()?.to_owned();
            Some((at, field(row, "value").as_f64()))
        })
        .collect();
    let line = match points.is_empty() {
        true => Vec::new(),
        false => vec![Series {
            name: name.to_owned(),
            points,
        }],
    };
    let note = sentences([
        format!(
            "Metric {aggregation}; {mode}; interval {}.",
            interval.name()
        ),
        explanation,
        COUNTERS.to_owned(),
        plan.note,
        interval.calendar_note().unwrap_or_default(),
        cut_note(is_cut),
    ]);
    Ok(scoped.output(
        Telemetry {
            signal: Signal::Metrics,
            window,
            by: None,
            note,
            is_cut,
            chart: chart("{{aggregation}} of {{metric}}", None, &line),
        },
        &rows,
    ))
}

/// The names of the metrics a resource reported, and how many points each has.
async fn metric_names(
    read: Reader<'_>,
    scoped: &Scoped,
    query: &Map<String, Value>,
    window: TimeRange,
    limit: usize,
) -> Result<ToolOutput, ToolError> {
    let names = aggregate(
        read,
        "Count",
        query,
        window,
        json!({
            "aggregationInterval": Interval::Total.name(),
            "groupBy": { "name": true },
            "sort": { "name": "ASC" },
            "limit": limit,
        }),
    )
    .await?;
    let rows: Vec<Row> = rows_of(&names, "data")
        .iter()
        .map(|row| {
            vec![
                ("metricName", json!(text(row, "name"))),
                ("observationCount", json!(number(row, "value"))),
            ]
        })
        .collect();
    let is_cut = was_cut(&names) || rows.len() >= limit;
    Ok(scoped.output(
        Telemetry {
            signal: Signal::Metrics,
            window,
            by: None,
            note: sentences([
                "Names are observed in this resource/window; an empty result does not prove that the resource exports no metrics.".to_owned(),
                cut_note(is_cut),
            ]),
            is_cut,
            chart: None,
        },
        &rows,
    ))
}

fn was_cut(answer: &Value) -> bool {
    answer.get("truncated").and_then(Value::as_bool) == Some(true)
}

fn cut_note(is_cut: bool) -> String {
    match is_cut {
        true => {
            "Result limit reached or query truncated; do not treat this as complete.".to_owned()
        }
        false => String::new(),
    }
}

/// Sentences one after the other, those there are.
fn sentences<const N: usize>(all: [String; N]) -> String {
    let said: Vec<String> = all.into_iter().filter(|one| !one.is_empty()).collect();
    said.join(" ")
}

/// A metric's buckets: each one's value and how many points it has, or that it has no value.
fn points(values: &[Map<String, Value>], counts: &[Map<String, Value>]) -> Vec<Row> {
    let counted: HashMap<String, f64> = counts
        .iter()
        .filter_map(|row| {
            let at = moment_text(row, "timestamp");
            Some((at.as_str()?.to_owned(), number(row, "value")?))
        })
        .collect();
    values
        .iter()
        .map(|row| {
            let at = moment_text(row, "timestamp");
            let count = at.as_str().and_then(|at| counted.get(at)).copied();
            let value = number(row, "value").filter(|_| count.is_some_and(|count| count > 0.0));
            let mut point: Row = vec![
                ("timestamp", at),
                ("value", json!(value)),
                ("observationCount", json!(count)),
            ];
            if value.is_none() {
                point.push((
                    "status",
                    json!(match count {
                        Some(0.0) => "no observations",
                        _ => "aggregate unavailable",
                    }),
                ));
            }
            point
        })
        .collect()
}

/// How many logs of each severity a resource wrote, over time.
async fn logs_of(
    read: Reader<'_>,
    args: Args<'_>,
    scoped: &Scoped,
    window: TimeRange,
) -> Result<ToolOutput, ToolError> {
    let mut body = scoped.request(window);
    if let Some(severity) = args.string("severityText") {
        body.insert("severityTexts".to_owned(), json!([severity]));
    }
    let answer = read
        .post("/api/telemetry/logs/histogram", Value::Object(body))
        .await?;
    let rows = severities_by_time(&rows_of(&answer, "buckets"));
    Ok(scoped.output(
        Telemetry {
            signal: Signal::Logs,
            window,
            by: None,
            note: "Counts are log records by severity, not raw messages or unique failures."
                .to_owned(),
            is_cut: false,
            chart: None,
        },
        &rows,
    ))
}

/// One row per moment, oldest first, with how many logs of each severity it has. A severity is
/// what a service wrote, so it is a value here, hidden as one, and never the name of a field.
fn severities_by_time(buckets: &[Map<String, Value>]) -> Vec<Row> {
    let mut by_time: BTreeMap<String, Vec<(String, f64)>> = BTreeMap::new();
    for bucket in buckets {
        by_time
            .entry(text(bucket, "time").unwrap_or_default())
            .or_default()
            .push((
                text(bucket, "severity").unwrap_or_else(|| "Unspecified".to_owned()),
                number(bucket, "count").unwrap_or(0.0),
            ));
    }
    by_time
        .into_iter()
        .map(|(time, mut severities)| {
            severities.sort_by(|a, b| a.0.cmp(&b.0));
            let severities: Vec<Value> = severities
                .into_iter()
                .map(|(severity, count)| json!({ "severity": severity, "count": count as u64 }))
                .collect();
            vec![("time", json!(time)), ("severities", json!(severities))]
        })
        .collect()
}

/// The operations a resource's spans are of: how many, how many failed, and how long they took.
async fn traces_of(
    read: Reader<'_>,
    args: Args<'_>,
    scoped: &Scoped,
    window: TimeRange,
) -> Result<ToolOutput, ToolError> {
    let limit = limit(&args);
    let mut body = scoped.request(window);
    body.extend([
        ("chartType".to_owned(), json!("table")),
        ("metric".to_owned(), json!("count")),
        ("groupBy".to_owned(), json!(["name"])),
        ("limit".to_owned(), json!(limit)),
    ]);
    if let Some(root_only) = args.boolean("rootOnly") {
        body.insert("rootOnly".to_owned(), json!(root_only));
    }
    let answer = read
        .post("/api/telemetry/traces/analytics", Value::Object(body))
        .await?;
    let rows: Vec<Row> = rows_of(&answer, "data")
        .iter()
        .map(|group| {
            let count = number(group, "count").unwrap_or(0.0);
            let ms = |key: &str| json!(number(group, key).filter(|_| count > 0.0).map(round2));
            let operation = group
                .get("groupValues")
                .and_then(|values| values.get("name"))
                .cloned()
                .unwrap_or(Value::Null);
            vec![
                ("operation", operation),
                ("spanCount", json!(count)),
                (
                    "errorSpanCount",
                    json!(number(group, "errorCount").unwrap_or(0.0)),
                ),
                ("avgMs", ms("avgDurationMs")),
                ("p50Ms", ms("p50DurationMs")),
                ("p95Ms", ms("p95DurationMs")),
                ("p99Ms", ms("p99DurationMs")),
            ]
        })
        .collect();
    let is_cut = rows.len() >= limit;
    let mut note = "Counts are spans, not unique requests. Operations ranked by span volume (the analytics table ordering), not error rate.".to_owned();
    if is_cut {
        note.push_str(
            " Operation limit reached; this is a partial ranking, not the resource total.",
        );
    }
    Ok(scoped.output(
        Telemetry {
            signal: Signal::Traces,
            window,
            by: None,
            note,
            is_cut,
            chart: None,
        },
        &rows,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use ou_db_pg::find_table;

    const ID: &str = "b2222222-2222-4222-8222-222222222222";

    fn kind(name: &str) -> Result<&'static Kind, String> {
        let values = object(json!({ "resourceType": name }));
        Kind::asked(&Args::new(&values, Utc::now())).map_err(|error| error.message)
    }

    fn scoped(name: &str, record: Value, signal: Signal) -> Result<Scoped, String> {
        scope_of(kind(name)?, ID, object(record), signal).map_err(|error| error.message)
    }

    #[test]
    fn what_is_read_of_a_resource_exists_and_is_no_secret() -> Result<(), String> {
        for kind in &KINDS {
            let table = find_table(kind.table).ok_or(kind.table)?;
            for name in kind.columns() {
                let column = table
                    .find_column(name)
                    .ok_or_else(|| format!("{}.{name}", kind.table))?;
                assert!(
                    !column.secret && !column.encrypted && !column.hashed,
                    "{}.{name}",
                    kind.table
                );
            }
            if let Identity::Named(column) = kind.identity {
                assert!(kind.columns().any(|name| name == column), "{}", kind.table);
            }
            assert!(kind.page(Some(ID)) != kind.page(None), "{}", kind.table);
        }
        assert_eq!(
            kind("Toaster").err().as_deref(),
            Some("resourceType must be one of Host, DockerHost, PodmanHost, KubernetesCluster, DockerSwarmCluster, ProxmoxCluster, OpenStackCloud, VMwareVCenter, XcpNgPool, CephCluster, StorageArray, ServerlessFunction, CloudResource, IoTFleet, NetworkDevice, DatabaseServer.")
        );
        Ok(())
    }

    #[test]
    fn a_resource_is_told_by_what_its_telemetry_carries() -> Result<(), String> {
        let docker = json!({ "hostIdentifier": "web-1" });
        let metrics = scoped("DockerHost", docker.clone(), Signal::Metrics)?;
        assert!(metrics.is_by_resource);
        assert_eq!(
            Value::Object(metrics.attributes),
            json!({ "resource.container.runtime": "docker" })
        );
        let traces = scoped("DockerHost", docker, Signal::Traces)?;
        assert!(traces.attributes.is_empty());
        assert!(traces
            .note
            .ends_with("not attributed to a particular container runtime."));

        let device = scoped("NetworkDevice", json!({}), Signal::Logs)?;
        assert!(!device.is_by_resource);
        assert_eq!(
            Value::Object(device.attributes),
            json!({ "networkDevice.id": ID })
        );
        assert!(scoped("NetworkDevice", json!({}), Signal::Metrics)?.is_by_resource);

        let environment = scoped(
            "CloudResource",
            json!({
                "cloudResourceKind": "environment", "cloudPlatform": "aws_ecs",
                "cloudAccountId": "", "cloudRegion": "eu-west-1",
            }),
            Signal::Logs,
        )?;
        assert!(!environment.is_by_resource);
        assert_eq!(
            Value::Object(environment.attributes),
            json!({ "resource.cloud.platform": "aws_ecs", "resource.cloud.region": "eu-west-1" })
        );
        let monitored = scoped(
            "CloudResource",
            json!({
                "cloudResourceKind": "resource", "cloudPlatform": "azure",
                "telemetryAttributes": { "azuremonitor.resource_id": "/subscriptions/1", "n": 5 },
            }),
            Signal::Metrics,
        )?;
        assert_eq!(
            Value::Object(monitored.attributes),
            json!({ "azuremonitor.resource_id": "/subscriptions/1" })
        );
        Ok(())
    }

    #[test]
    fn a_resource_nothing_is_told_by_is_refused() {
        for (name, record) in [
            ("Host", json!({ "hostIdentifier": "" })),
            ("KubernetesCluster", json!({ "name": "prod" })),
            (
                "CloudResource",
                json!({ "cloudResourceKind": "resource", "cloudPlatform": "azure" }),
            ),
            ("CloudResource", json!({ "cloudRegion": "eu-west-1" })),
        ] {
            let refused = scoped(name, record.clone(), Signal::Metrics).err();
            assert!(
                refused
                    .as_deref()
                    .is_some_and(|said| said.ends_with("its telemetry cannot be scoped safely.")),
                "{name} {record}: {refused:?}"
            );
        }
    }

    #[test]
    fn a_filter_narrows_a_resource_and_never_points_it_elsewhere() -> Result<(), String> {
        let docker = scoped(
            "DockerHost",
            json!({ "hostIdentifier": "web-1" }),
            Signal::Metrics,
        )?;
        let with = |asked: Value| {
            docker
                .attributes_with(Some(&object(asked)))
                .map(Value::Object)
                .map_err(|error| error.message)
        };
        assert_eq!(
            with(json!({ "state": "idle" })),
            Ok(json!({ "state": "idle", "resource.container.runtime": "docker" }))
        );
        assert_eq!(
            with(json!({ "resource.container.runtime": "podman" })),
            Err("resource.container.runtime is part of this resource's scope (docker) and cannot be filtered to another value.".to_owned())
        );
        Ok(())
    }

    #[test]
    fn a_function_nobody_called_has_not_lost_its_connection() -> Result<(), String> {
        for (record, wanted) in [
            (
                json!({ "otelCollectorStatus": "Connected", "lastSeenAt": "2026-01-01T00:00:00Z" }),
                "Receiving data",
            ),
            (
                json!({ "otelCollectorStatus": "disconnected", "lastSeenAt": "2026-01-01T00:00:00Z" }),
                "No recent invocations",
            ),
            (
                json!({ "otelCollectorStatus": "disconnected" }),
                "Waiting for data",
            ),
        ] {
            assert_eq!(
                status_on_demand(&object(record.clone())),
                wanted,
                "{record}"
            );
        }
        let row = row_of(
            kind("ServerlessFunction")?,
            &object(json!({ "_id": ID, "name": "resize", "isArchived": false })),
        );
        assert!(!row.iter().any(|(name, _)| *name == "otelCollectorStatus"));
        assert!(row.contains(&("resourceId", json!(ID))));
        assert!(row.contains(&("isArchived", json!(false))));
        assert!(row.contains(&("runtimeName", json!("unknown"))));
        assert!(row.contains(&("status", json!("Waiting for data"))));
        Ok(())
    }

    #[test]
    fn a_bucket_nothing_was_observed_in_has_no_value() {
        let bucket = |minute: u32, value: Value| {
            object(
                json!({ "timestamp": format!("2026-01-01T00:{minute:02}:00.000Z"), "value": value }),
            )
        };
        let rows = points(
            &[
                bucket(0, json!(0)),
                bucket(5, json!(0)),
                bucket(10, json!(4)),
            ],
            &[bucket(0, json!(0)), bucket(5, json!("3"))],
        );
        assert_eq!(
            serialize_rows(&rows, HIDE_ALL).text,
            "- timestamp=2026-01-01T00:00:00.000Z | observationCount=0 | status=no observations\n\
             - timestamp=2026-01-01T00:05:00.000Z | value=0 | observationCount=3\n\
             - timestamp=2026-01-01T00:10:00.000Z | status=aggregate unavailable"
        );
    }

    #[test]
    fn a_moment_lists_its_severities_in_one_order() {
        let bucket = |time: &str, severity: &str, count: u32| {
            object(json!({ "time": time, "severity": severity, "count": count }))
        };
        let rows = severities_by_time(&[
            bucket("2026-01-01 00:05:00", "Error", 2),
            bucket("2026-01-01 00:00:00", "Warning", 1),
            bucket("2026-01-01 00:00:00", "", 3),
        ]);
        assert_eq!(
            rows,
            [
                vec![
                    ("time", json!("2026-01-01 00:00:00")),
                    (
                        "severities",
                        json!([
                            { "severity": "Unspecified", "count": 3 },
                            { "severity": "Warning", "count": 1 },
                        ])
                    ),
                ],
                vec![
                    ("time", json!("2026-01-01 00:05:00")),
                    ("severities", json!([{ "severity": "Error", "count": 2 }])),
                ],
            ]
        );
    }
}
