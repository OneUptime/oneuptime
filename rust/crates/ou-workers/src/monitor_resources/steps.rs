//! What a monitor's own configuration names (`MonitorStepResourceIdentity`), the step-config
//! twin of a series' labels: a host monitor names its host, a Kubernetes monitor its cluster, a
//! log monitor its telemetry services, a Database or SQL Query monitor the database it
//! connects to, and any metric query can name a resource by its attribute filters - none of it
//! depending on the criteria being grouped, as most monitors are not. And each infrastructure
//! step on the current value of the resource it is bound to
//! (`InfrastructureResourceBinding.resolveMonitorSteps`), so a cluster renamed since the
//! monitor was saved is still the one its records are about.

use super::kinds::ResourceKind;
use super::refs::{
    attribute_refs, database_endpoint, database_endpoints, database_server_ids, is_valid_uuid,
    js_number_text, ResourceRefs,
};
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// A class's data, as its JSON holds it: under `value` beside its `_type`, or as it is.
pub(crate) fn data_of(value: &Value) -> &Value {
    match value.get("_type") {
        Some(_) => value.get("value").unwrap_or(&Value::Null),
        None => value,
    }
}

/// The same, to change.
fn data_of_mut(value: &mut Value) -> Option<&mut Value> {
    if value.get("_type").is_some() {
        value.get_mut("value")
    } else {
        Some(value)
    }
}

/// The steps of a monitor, each's data (`monitorSteps.data.monitorStepsInstanceArray`).
pub fn steps_of(monitor_steps: Option<&Value>) -> Vec<&Value> {
    monitor_steps
        .map(data_of)
        .and_then(|steps| steps.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(data_of)
        .collect()
}

/// A value as an attribute map, or none (`asAttributeRecord`): step JSON is not checked.
fn as_record(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

/// An id held as an `ObjectID` or as text, as text: `""` for an empty one.
pub(crate) fn id_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Object(_)) => value
            .and_then(|value| value.get("value"))
            .and_then(Value::as_str)
            .map(|text| text.trim().to_string())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// An infrastructure monitor type: the kind of resource its step names, the step's config and
/// the field naming the resource in it (`getDeclaredIdentifier`,
/// `InfrastructureResourceBinding.RESOURCE_KEYS`). The resource's telemetry is matched on its
/// kind's name column.
#[derive(Debug, Clone, Copy)]
struct InfrastructureType {
    monitor_type: &'static str,
    kind: ResourceKind,
    step_key: &'static str,
    identifier_field: &'static str,
    /// A host name: ingest stores it trimmed and lower-cased (`canonicalizeEntityValue`).
    is_canonical_host_name: bool,
}

const fn infrastructure(
    monitor_type: &'static str,
    kind: ResourceKind,
    step_key: &'static str,
    identifier_field: &'static str,
    is_canonical_host_name: bool,
) -> InfrastructureType {
    InfrastructureType {
        monitor_type,
        kind,
        step_key,
        identifier_field,
        is_canonical_host_name,
    }
}

/// Every infrastructure monitor type.
const INFRASTRUCTURE_TYPES: [InfrastructureType; 12] = [
    infrastructure(
        "Host",
        ResourceKind::Host,
        "hostMonitor",
        "hostIdentifier",
        true,
    ),
    infrastructure(
        "Docker",
        ResourceKind::DockerHost,
        "dockerMonitor",
        "hostIdentifier",
        true,
    ),
    infrastructure(
        "Podman",
        ResourceKind::PodmanHost,
        "podmanMonitor",
        "hostIdentifier",
        true,
    ),
    infrastructure(
        "Kubernetes",
        ResourceKind::KubernetesCluster,
        "kubernetesMonitor",
        "clusterIdentifier",
        false,
    ),
    infrastructure(
        "Docker Swarm",
        ResourceKind::DockerSwarmCluster,
        "dockerSwarmMonitor",
        "clusterIdentifier",
        false,
    ),
    infrastructure(
        "Proxmox",
        ResourceKind::ProxmoxCluster,
        "proxmoxMonitor",
        "clusterIdentifier",
        false,
    ),
    infrastructure(
        "OpenStack",
        ResourceKind::OpenStackCloud,
        "openstackMonitor",
        "cloudIdentifier",
        false,
    ),
    infrastructure(
        "VMware",
        ResourceKind::VMwareVCenter,
        "vmwareMonitor",
        "vcenterIdentifier",
        false,
    ),
    infrastructure(
        "XCP-ng",
        ResourceKind::XcpNgPool,
        "xcpNgMonitor",
        "poolIdentifier",
        false,
    ),
    infrastructure(
        "Ceph",
        ResourceKind::CephCluster,
        "cephMonitor",
        "clusterIdentifier",
        false,
    ),
    infrastructure(
        "Storage Array",
        ResourceKind::StorageArray,
        "storageArrayMonitor",
        "arrayIdentifier",
        false,
    ),
    infrastructure(
        "IoT Device",
        ResourceKind::IoTFleet,
        "iotMonitor",
        "fleetIdentifier",
        false,
    ),
];

fn infrastructure_type(monitor_type: &str) -> Option<&'static InfrastructureType> {
    INFRASTRUCTURE_TYPES
        .iter()
        .find(|known| known.monitor_type == monitor_type)
}

impl InfrastructureType {
    /// A step's value as the worker filters on it (`normalize`).
    fn normalize(&self, identifier: &str) -> String {
        if self.is_canonical_host_name {
            identifier.trim().to_lowercase()
        } else {
            identifier.trim().to_string()
        }
    }

    /// The column the resource's telemetry is matched on (`matchColumn`).
    fn match_column(&self) -> &'static str {
        self.kind.name_column().unwrap_or("name")
    }
}

/// The value of the resource a step watches now (`currentValue`, by its bound id only): its
/// bound resource's, when the project still has it with a value, else its own - host names
/// canonical either way. A read that fails leaves it on its own value.
async fn current_value(
    pool: &PgPool,
    project: Uuid,
    infrastructure: &InfrastructureType,
    identifier: &str,
    resource_id: Option<&str>,
) -> String {
    let own = infrastructure.normalize(identifier);
    let Some(resource_id) = resource_id.and_then(|id| Uuid::parse_str(id).ok()) else {
        return own;
    };
    let read = sqlx::query_scalar::<_, Option<String>>(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{column}" FROM "{table}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
        column = infrastructure.match_column(),
        table = infrastructure.kind.table(),
    )))
    .bind(resource_id)
    .bind(project)
    .fetch_optional(pool)
    .await;
    match read {
        Ok(Some(Some(value))) if !value.is_empty() => infrastructure.normalize(&value),
        Ok(_) => own,
        Err(error) => {
            tracing::warn!(
                "InfrastructureResourceBinding: could not read the resource of a {} step: {error}",
                infrastructure.step_key
            );
            own
        }
    }
}

/// A monitor's steps on their resources' current values (`withCurrentResourceValues`,
/// `InfrastructureResourceBinding.resolveMonitorSteps`): each step bound to a resource names it
/// by the value it has now, so a cluster renamed since the monitor was saved is still the one
/// its records are about. `None` when nothing changes.
pub async fn steps_on_current_values(
    pool: &PgPool,
    project: Uuid,
    monitor_type: &str,
    monitor_steps: Option<&Value>,
) -> Option<Value> {
    let infrastructure = infrastructure_type(monitor_type)?;
    let mut steps = monitor_steps?.clone();
    let mut changed = false;
    let array = data_of_mut(&mut steps)
        .and_then(|steps| steps.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut)?;
    for step in array.iter_mut() {
        let Some(config) = data_of_mut(step)
            .and_then(|data| data.get_mut(infrastructure.step_key))
            .and_then(Value::as_object_mut)
        else {
            continue;
        };
        let identifier = config
            .get(infrastructure.identifier_field)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if identifier.trim().is_empty() {
            continue;
        }
        let resource_id = config
            .get("resourceId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_string);
        let current = current_value(
            pool,
            project,
            infrastructure,
            &identifier,
            resource_id.as_deref(),
        )
        .await;
        if current != identifier {
            config.insert(
                infrastructure.identifier_field.to_string(),
                Value::String(current),
            );
            changed = true;
        }
    }
    changed.then_some(steps)
}

/// The steps' sub-configs that hold a metric view (`getMetricViewConfigs`).
const METRIC_VIEW_CONFIG_KEYS: [&str; 13] = [
    "metricMonitor",
    "hostMonitor",
    "kubernetesMonitor",
    "dockerMonitor",
    "podmanMonitor",
    "proxmoxMonitor",
    "openstackMonitor",
    "vmwareMonitor",
    "xcpNgMonitor",
    "cephMonitor",
    "storageArrayMonitor",
    "dockerSwarmMonitor",
    "iotMonitor",
];

/// The steps' sub-configs that name telemetry services (`getTelemetryServiceIds`): all of
/// them are read, so a step written with a mismatched type still resolves.
const TELEMETRY_SERVICE_KEYS: [&str; 7] = [
    "logMonitor",
    "securityEventsMonitor",
    "llmMonitor",
    "traceMonitor",
    "exceptionMonitor",
    "profileMonitor",
    "metricMonitor",
];

/// Every query config of every metric view a step holds, in order.
fn query_configs(step: &Value) -> Vec<&Value> {
    METRIC_VIEW_CONFIG_KEYS
        .iter()
        .filter_map(|config_key| {
            step.get(*config_key)
                .and_then(|config| config.get("metricViewConfig"))
                .and_then(|view| view.get("queryConfigs"))
                .and_then(Value::as_array)
        })
        .flatten()
        .collect()
}

/// The texts a metric query is filtered by (`collectMetricFilterAttributes`): only a text names
/// anything - a Search or Includes filter names no one row.
fn filters_of_query(query_config: &Value) -> Map<String, Value> {
    let attributes = as_record(query_config.pointer("/metricQueryData/filterData/attributes"));
    attributes
        .into_iter()
        .flatten()
        .filter(|(_, value)| value.as_str().is_some_and(|text| !text.is_empty()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// The telemetry services a step names, by id (`getTelemetryServiceIds`): every sub-config's
/// list, an id an `ObjectID` or the text itself; an object that is no id names none.
fn telemetry_service_ids(step: &Value) -> Vec<String> {
    let mut ids = Vec::new();
    for config_key in TELEMETRY_SERVICE_KEYS {
        let list = step
            .get(config_key)
            .and_then(|config| config.get("telemetryServiceIds"))
            .and_then(Value::as_array);
        for id in list.into_iter().flatten() {
            let text = match id {
                Value::String(text) => text.trim().to_string(),
                Value::Object(object)
                    if object.get("_type").and_then(Value::as_str) == Some("ObjectID") =>
                {
                    id_text(Some(id))
                }
                Value::Number(number) => js_number_text(number).unwrap_or_default(),
                Value::Bool(flag) => flag.to_string(),
                _ => String::new(),
            };
            if !text.is_empty() {
                ids.push(text);
            }
        }
    }
    ids
}

/// The engine of a SQL Query or Database monitor's connection (`getSqlDatabaseSystem`).
fn sql_database_system(database_type: Option<&Value>) -> Option<&'static str> {
    match database_type.and_then(Value::as_str)? {
        "PostgreSQL" => Some("postgresql"),
        "MySQL" => Some("mysql"),
        "Microsoft SQL Server" => Some("microsoft.sql_server"),
        _ => None,
    }
}

/// Whether a SQL Server probe connects to a named instance (`host\instance`), whose driver
/// asks SQL Browser for its port: the form's port names nothing then
/// (`isSqlServerNamedInstance`).
fn is_sql_server_named_instance(host: &str, system: Option<&str>) -> bool {
    system == Some("microsoft.sql_server")
        && host
            .rfind('\\')
            .is_some_and(|at| !host[at + 1..].trim().is_empty())
}

/// The canonical endpoint a Database Health or SQL Query monitor connects to
/// (`getProbeDatabaseEndpoint`): none for a host that is a `{{monitorSecrets.x}}` reference,
/// which is no address until a probe is handed the step.
fn probe_database_endpoint(monitor_type: &str, step: &Value) -> Option<String> {
    let connection = match monitor_type {
        "Database" => step.get("databaseMonitor"),
        "SQL Query" => step.get("sqlMonitor"),
        _ => None,
    }
    .and_then(Value::as_object)?;
    let host = connection
        .get("host")
        .and_then(Value::as_str)
        .filter(|host| !host.trim().is_empty() && !host.contains("{{"))?;
    let system = sql_database_system(connection.get("databaseType"));
    let port = if is_sql_server_named_instance(host, system) {
        None
    } else {
        match connection.get("port") {
            Some(Value::Number(number)) => js_number_text(number),
            Some(Value::String(port)) if !port.contains("{{") => Some(port.clone()),
            _ => None,
        }
    };
    database_endpoint(host, port.as_deref(), system, None, None)
}

/// The kinds a Logs monitor's attribute filter names a cluster of
/// (`collectClustersFromLogFilters`): its services, hosts and databases are read elsewhere.
const LOG_FILTER_CLUSTER_KINDS: [ResourceKind; 9] = [
    ResourceKind::KubernetesCluster,
    ResourceKind::DockerSwarmCluster,
    ResourceKind::ProxmoxCluster,
    ResourceKind::OpenStackCloud,
    ResourceKind::VMwareVCenter,
    ResourceKind::XcpNgPool,
    ResourceKind::CephCluster,
    ResourceKind::StorageArray,
    ResourceKind::IoTFleet,
];

/// What a step names itself, whatever its metric queries are filtered by (`collectFromStep`):
/// 1. the resource its form names for its type;
/// 2. its telemetry services;
/// 3. the database a Database or SQL Query monitor connects to, and those that a trace query's
///    filter names by `server.address`, or a log query's by the `oneuptime.database.server.id`
///    stamp that a database's own lines carry;
/// 4. a Network Device monitor's device;
/// 5. the clusters a Logs monitor's filter names.
fn refs_of_step(monitor_type: &str, step: &Value) -> ResourceRefs {
    let mut refs = ResourceRefs::default();
    if let Some(infrastructure) = infrastructure_type(monitor_type) {
        let identifier = step
            .get(infrastructure.step_key)
            .and_then(|config| config.get(infrastructure.identifier_field))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|identifier| !identifier.is_empty());
        if let Some(identifier) = identifier {
            refs.add_name(infrastructure.kind, identifier.to_string());
        }
    }
    for id in telemetry_service_ids(step) {
        refs.add_id(ResourceKind::Service, id);
    }
    if let Some(endpoint) = probe_database_endpoint(monitor_type, step) {
        refs.add_database_endpoints(vec![endpoint]);
    }
    if let Some(attributes) = as_record(step.pointer("/traceMonitor/attributes")) {
        refs.add_database_endpoints(database_endpoints(attributes, None));
    }
    if monitor_type == "Network Device" {
        let device = step
            .get("networkDeviceMonitor")
            .and_then(|monitor| monitor.get("networkDeviceId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| is_valid_uuid(id));
        if let Some(device) = device {
            refs.add_id(ResourceKind::NetworkDevice, device.to_lowercase());
        }
    }
    if let Some(attributes) = as_record(step.pointer("/logMonitor/attributes")) {
        for id in database_server_ids(attributes) {
            refs.add_id(ResourceKind::DatabaseServer, id);
        }
        let texts: Map<String, Value> = attributes
            .iter()
            .filter_map(|(key, value)| {
                let text = value.as_str()?.trim();
                (!text.is_empty()).then(|| (key.clone(), Value::String(text.to_string())))
            })
            .collect();
        let named = attribute_refs(&texts);
        for kind in LOG_FILTER_CLUSTER_KINDS {
            refs.extend_kind(kind, &named);
        }
    }
    refs
}

/// What a metric query names: what `filters`, its own, do - a Docker or Podman monitor's host
/// filter names its own host, never a Host -, the databases at the addresses it filters by, whose
/// port and engine only mean something beside them, and the cloud resource of its event scope.
fn refs_of_query(
    monitor_type: &str,
    query_config: &Value,
    filters: &Map<String, Value>,
) -> ResourceRefs {
    let mut refs = attribute_refs(filters);
    if matches!(monitor_type, "Docker" | "Podman") {
        refs.clear(ResourceKind::Host);
    }
    let filter_data = query_config.pointer("/metricQueryData/filterData");
    if let Some(attributes) = as_record(filter_data.and_then(|data| data.get("attributes"))) {
        let metric_name = filter_data
            .and_then(|data| data.get("metricName"))
            .and_then(Value::as_str);
        refs.add_database_endpoints(database_endpoints(attributes, metric_name));
    }
    let cloud_resource = query_config
        .pointer("/eventScope/cloudResourceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| is_valid_uuid(id));
    if let Some(cloud_resource) = cloud_resource {
        refs.add_id(ResourceKind::CloudResource, cloud_resource.to_lowercase());
    }
    refs
}

/// One of the things that a monitor watches: a metric query, or a step that has none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WatchedPart {
    /// What it names: what its step does, and what the query does.
    pub refs: ResourceRefs,
    /// The texts the query is filtered by.
    pub filters: Map<String, Value>,
}

/// Each of the things that a monitor watches, in the order of its steps. None for a monitor with
/// no type.
pub fn watched_parts(monitor_type: &str, monitor_steps: Option<&Value>) -> Vec<WatchedPart> {
    if monitor_type.is_empty() {
        return Vec::new();
    }
    let mut parts = Vec::new();
    for step in steps_of(monitor_steps) {
        let of_step = refs_of_step(monitor_type, step);
        let queries = query_configs(step);
        if queries.is_empty() {
            parts.push(WatchedPart {
                refs: of_step,
                filters: Map::new(),
            });
            continue;
        }
        parts.extend(queries.into_iter().map(|query_config| {
            let filters = filters_of_query(query_config);
            let mut refs = of_step.clone();
            refs.extend(refs_of_query(monitor_type, query_config, &filters));
            WatchedPart { refs, filters }
        }));
    }
    parts
}

/// Every resource a monitor's steps name, all steps' each once
/// (`MonitorStepResourceIdentity.extractResourceRefsFromMonitor`): a monitor with three host
/// steps names three hosts - what opens does not know which step fired. None for a monitor
/// with no type.
pub(super) fn step_refs(monitor_type: &str, monitor_steps: Option<&Value>) -> ResourceRefs {
    let mut refs = ResourceRefs::default();
    for part in watched_parts(monitor_type, monitor_steps) {
        refs.extend(part.refs);
    }
    refs.dedupe();
    refs
}

/// The network device a monitor's step watches (`getDeviceIdForMonitor`): the step's own -
/// the one the check was made for - else the first step's that watches one. `""` for a monitor
/// that watches none.
pub fn device_id_for_monitor(monitor_steps: Option<&Value>, monitor_step_id: &str) -> String {
    let steps = steps_of(monitor_steps);
    let device_of = |step: &Value| -> String {
        step.get("networkDeviceMonitor")
            .map(data_of)
            .and_then(|monitor| monitor.get("networkDeviceId"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_default()
    };
    if !monitor_step_id.is_empty() {
        if let Some(step) = steps
            .iter()
            .find(|step| id_text(step.get("id")) == monitor_step_id)
        {
            let device = device_of(step);
            if !device.is_empty() {
                return device;
            }
        }
    }
    steps
        .iter()
        .map(|step| device_of(step))
        .find(|device| !device.is_empty())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SERVICE_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const SERVICE_B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    const DEVICE: &str = "CCCCCCCC-CCCC-4CCC-8CCC-CCCCCCCCCCCC";

    /// Steps of these data, as the Dashboard saves them.
    fn steps(data: &[Value]) -> Value {
        json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": data
                    .iter()
                    .map(|data| json!({ "_type": "MonitorStep", "value": data }))
                    .collect::<Vec<_>>()
            }
        })
    }

    /// A metric view of one query filtered by `attributes`.
    fn metric_view(attributes: Value) -> Value {
        json!({
            "queryConfigs": [{
                "metricQueryData": {
                    "filterData": { "metricName": "cpu", "attributes": attributes }
                }
            }],
            "formulaConfigs": []
        })
    }

    fn refs(monitor_type: &str, data: &[Value]) -> ResourceRefs {
        step_refs(monitor_type, Some(&steps(data)))
    }

    #[test]
    fn a_metric_monitor_filtered_by_a_service_name_names_that_service() {
        for key in [
            "service.name",
            "resource.service.name",
            "oneuptime.service.name",
            "resource.oneuptime.service.name",
        ] {
            let named = refs(
                "Metrics",
                &[
                    json!({ "metricMonitor": { "metricViewConfig": metric_view(json!({ key: "checkout-api" })) } }),
                ],
            );
            assert_eq!(
                named.names(ResourceKind::Service),
                ["checkout-api"],
                "{key}"
            );
        }
        // An attribute that names no resource, or a filter that is no text, names nothing.
        for attributes in [
            json!({ "http.response.status_code": "500" }),
            json!({ "service.name": { "_type": "Search", "value": "prod" } }),
            json!({ "service.name": "" }),
        ] {
            let named = refs(
                "Metrics",
                &[json!({ "metricMonitor": { "metricViewConfig": metric_view(attributes) } })],
            );
            assert!(named.is_empty());
        }
    }

    #[test]
    fn telemetry_service_ids_name_their_services_however_they_are_held() {
        for config in TELEMETRY_SERVICE_KEYS {
            let named = refs(
                "Logs",
                &[json!({ config: { "telemetryServiceIds": [
                    { "_type": "ObjectID", "value": SERVICE_A },
                    SERVICE_B
                ] } })],
            );
            assert_eq!(
                named.ids(ResourceKind::Service),
                [SERVICE_A, SERVICE_B],
                "{config}"
            );
        }
        // A list that is none, an entry that is no id, and an empty list name nothing.
        for list in [
            json!({}),
            json!(123),
            json!("not-a-list"),
            Value::Null,
            json!([]),
        ] {
            let named = refs(
                "Logs",
                &[json!({ "logMonitor": { "telemetryServiceIds": list } })],
            );
            assert!(named.is_empty());
        }
        let named = refs(
            "Logs",
            &[
                json!({ "logMonitor": { "telemetryServiceIds": [{ "nested": "object" }, null, "  "] } }),
            ],
        );
        assert!(named.is_empty(), "no object is made an id of");
    }

    #[test]
    fn every_infrastructure_monitor_names_the_resource_its_form_names_of_its_own_kind_only() {
        for infrastructure in INFRASTRUCTURE_TYPES {
            let named = refs(
                infrastructure.monitor_type,
                &[
                    json!({ infrastructure.step_key: { infrastructure.identifier_field: "  prod-01  " } }),
                ],
            );
            assert_eq!(
                named.names(infrastructure.kind),
                ["prod-01"],
                "{}",
                infrastructure.monitor_type
            );
            for other in ResourceKind::ALL {
                if other != infrastructure.kind {
                    assert!(
                        named.names(other).is_empty() && named.ids(other).is_empty(),
                        "{} names no {other:?}",
                        infrastructure.monitor_type
                    );
                }
            }
            assert_eq!(
                infrastructure.match_column(),
                infrastructure.kind.name_column().unwrap_or_default(),
                "{}",
                infrastructure.monitor_type
            );
        }
        // A blank identifier, or one that is no text, names nothing; another type's config is
        // not read.
        for identifier in [
            json!("   "),
            json!(12345),
            json!({ "name": "prod-01" }),
            Value::Null,
        ] {
            let named = refs(
                "Host",
                &[json!({ "hostMonitor": { "hostIdentifier": identifier } })],
            );
            assert!(named.is_empty());
        }
        let named = refs(
            "Host",
            &[json!({ "kubernetesMonitor": { "clusterIdentifier": "prod" } })],
        );
        assert!(named.is_empty());
    }

    #[test]
    fn a_docker_or_podman_monitor_s_host_filter_names_its_own_host_never_a_host() {
        for (monitor_type, config, kind) in [
            ("Docker", "dockerMonitor", ResourceKind::DockerHost),
            ("Podman", "podmanMonitor", ResourceKind::PodmanHost),
        ] {
            let named = refs(
                monitor_type,
                &[json!({ config: {
                    "hostIdentifier": "box-01",
                    "metricViewConfig": metric_view(json!({ "resource.host.name": "box-01" }))
                } })],
            );
            assert!(named.names(ResourceKind::Host).is_empty());
            assert_eq!(named.names(kind), ["box-01"]);
        }
        let named = refs(
            "Host",
            &[json!({ "hostMonitor": {
                "hostIdentifier": "prod-01",
                "metricViewConfig": metric_view(json!({
                    "resource.host.name": "prod-01",
                    "oneuptime.host.id": SERVICE_A
                }))
            } })],
        );
        assert_eq!(named.names(ResourceKind::Host), ["prod-01"]);
        assert_eq!(named.ids(ResourceKind::Host), [SERVICE_A]);
    }

    #[test]
    fn a_monitor_of_a_type_naming_no_resource_or_with_no_steps_or_type_names_none() {
        for monitor_type in [
            "Website",
            "API",
            "Ping",
            "IP",
            "Port",
            "SSL Certificate",
            "Domain",
            "DNS",
            "SQL Query",
            "Database",
            "Synthetic Monitor",
            "Custom JavaScript Code",
            "Incoming Request",
            "Incoming Email",
            "Server",
            "Manual",
            "Network Device",
            "Proxmox",
        ] {
            assert!(
                refs(monitor_type, &[json!({})]).is_empty(),
                "{monitor_type}"
            );
        }
        assert!(step_refs("Host", None).is_empty());
        let named = refs(
            "",
            &[json!({ "hostMonitor": { "hostIdentifier": "prod-01" } })],
        );
        assert!(named.is_empty(), "a monitor with no type names nothing");
    }

    #[test]
    fn every_query_of_every_step_is_read_and_each_name_kept_once() {
        let two_queries = json!({
            "queryConfigs": [
                { "metricQueryData": { "filterData": { "attributes": { "oneuptime.service.name": "checkout-api" } } } },
                { "metricQueryData": { "filterData": { "attributes": { "oneuptime.service.name": "payments-api" } } } },
                { "metricQueryData": "malformed" }
            ]
        });
        let named = refs(
            "Kubernetes",
            &[
                json!({ "kubernetesMonitor": {
                    "clusterIdentifier": "prod-cluster",
                    "metricViewConfig": two_queries
                } }),
                json!({ "kubernetesMonitor": {
                    "clusterIdentifier": "prod-cluster",
                    "metricViewConfig": metric_view(json!({ "service.name": "checkout-api" }))
                } }),
                json!({ "kubernetesMonitor": { "clusterIdentifier": "staging-cluster" } }),
                json!({ "metricMonitor": { "metricViewConfig": { "queryConfigs": "nope" } } }),
            ],
        );
        assert_eq!(
            named.names(ResourceKind::KubernetesCluster),
            ["prod-cluster", "staging-cluster"]
        );
        assert_eq!(
            named.names(ResourceKind::Service),
            ["checkout-api", "payments-api"]
        );
    }

    #[test]
    fn each_query_and_each_step_without_one_is_watched_for_itself() {
        let watched = |monitor_type: &str, data: &[Value]| {
            let parts = watched_parts(monitor_type, Some(&steps(data)));
            let parts = parts.into_iter().map(|part| {
                let clusters = part.refs.names(ResourceKind::KubernetesCluster).join(", ");
                let databases = part.refs.ids(ResourceKind::DatabaseServer).join(", ");
                (clusters, databases, Value::Object(part.filters))
            });
            parts.collect::<Vec<_>>()
        };
        let part = |cluster: &str, database: &str, filters: Value| {
            (cluster.to_string(), database.to_string(), filters)
        };
        let of_database = json!({ "oneuptime.database.server.id": SERVICE_A });
        let query = |filter: &Value| json!({ "metricQueryData": { "filterData": { "attributes": filter } } });
        // What the step names is named by each of its queries.
        let step = json!({ "kubernetesMonitor": {
            "clusterIdentifier": "prod",
            "metricViewConfig": { "queryConfigs": [query(&of_database), query(&json!({}))] }
        } });
        assert_eq!(
            watched("Kubernetes", &[step]),
            [
                part("prod", SERVICE_A, of_database.clone()),
                part("prod", "", json!({})),
            ]
        );
        assert_eq!(
            watched(
                "Logs",
                &[
                    json!({ "logMonitor": { "attributes": of_database } }),
                    json!({ "logMonitor": {} })
                ]
            ),
            [part("", SERVICE_A, json!({})), part("", "", json!({}))]
        );
    }

    #[test]
    fn a_logs_monitor_s_filter_names_its_clusters_and_its_databases_by_their_stamp() {
        let named = refs(
            "Logs",
            &[json!({ "logMonitor": { "attributes": {
                "resource.k8s.cluster.name": " prod-cluster ",
                "oneuptime.kubernetes.cluster.id": SERVICE_A,
                "resource.proxmox.cluster.name": "pve-a",
                "docker.swarm.cluster.name": "swarm-a",
                "ceph.cluster.name": "ceph-a",
                "oneuptime.database.server.id": SERVICE_B,
                "service.name": "checkout-api",
                "host.name": "web-01"
            } } })],
        );
        assert_eq!(
            named.names(ResourceKind::KubernetesCluster),
            ["prod-cluster"]
        );
        assert_eq!(named.ids(ResourceKind::KubernetesCluster), [SERVICE_A]);
        assert_eq!(named.names(ResourceKind::ProxmoxCluster), ["pve-a"]);
        assert_eq!(named.names(ResourceKind::DockerSwarmCluster), ["swarm-a"]);
        assert_eq!(named.names(ResourceKind::CephCluster), ["ceph-a"]);
        assert_eq!(named.ids(ResourceKind::DatabaseServer), [SERVICE_B]);
        // Its services and hosts are named by its telemetry services, not its filter.
        assert!(named.names(ResourceKind::Service).is_empty());
        assert!(named.names(ResourceKind::Host).is_empty());
        for value in [json!(3), json!(true), json!("  ")] {
            let named = refs(
                "Logs",
                &[json!({ "logMonitor": { "attributes": { "k8s.cluster.name": value } } })],
            );
            assert!(named.is_empty());
        }
    }

    #[test]
    fn a_database_or_sql_query_monitor_names_the_database_it_connects_to() {
        for (monitor_type, config) in [("Database", "databaseMonitor"), ("SQL Query", "sqlMonitor")]
        {
            let named = refs(
                monitor_type,
                &[
                    json!({ config: { "databaseType": "PostgreSQL", "host": "DB.Prod", "port": 5432 } }),
                ],
            );
            assert_eq!(
                named.database_endpoints(),
                ["db.prod:5432"],
                "{monitor_type}"
            );
            // A secret's reference is no address yet; another type's connection is not read.
            let named = refs(
                monitor_type,
                &[
                    json!({ config: { "databaseType": "MySQL", "host": "{{monitorSecrets.db}}", "port": 3306 } }),
                ],
            );
            assert!(named.is_empty(), "{monitor_type}");
        }
        let named = refs(
            "Website",
            &[
                json!({ "sqlMonitor": { "databaseType": "MySQL", "host": "db.prod", "port": 3306 } }),
            ],
        );
        assert!(named.is_empty());
        // The engine's port when the form says none; a port held as a reference names none.
        let named = refs(
            "SQL Query",
            &[
                json!({ "sqlMonitor": { "databaseType": "MySQL", "host": "db.prod", "port": "{{monitorSecrets.port}}" } }),
            ],
        );
        assert_eq!(named.database_endpoints(), ["db.prod:3306"]);
        // A SQL Server named instance: the form's port names the default instance, not it.
        let named = refs(
            "Database",
            &[json!({ "databaseMonitor": {
                "databaseType": "Microsoft SQL Server",
                "host": "sql.prod\\REPORTING",
                "port": 1433
            } })],
        );
        assert_eq!(named.database_endpoints(), ["sql.prod\\reporting"]);
        // A metric or trace query's `server.address` filter, per query.
        let named = refs(
            "Metrics",
            &[json!({ "metricMonitor": { "metricViewConfig": {
                "queryConfigs": [
                    { "metricQueryData": { "filterData": { "metricName": "postgresql.backends", "attributes": { "server.address": "orders-db.prod" } } } },
                    { "metricQueryData": { "filterData": { "metricName": "db.client.operation.duration", "attributes": { "server.address": "cache.prod", "server.port": "6380" } } } }
                ]
            } } })],
        );
        assert_eq!(
            named.database_endpoints(),
            ["orders-db.prod:5432", "cache.prod:6380"]
        );
        let named = refs(
            "Traces",
            &[
                json!({ "traceMonitor": { "attributes": { "server.address": "orders-db.prod", "db.system.name": "mysql" } } }),
            ],
        );
        assert_eq!(named.database_endpoints(), ["orders-db.prod:3306"]);
    }

    #[test]
    fn a_network_device_monitor_names_its_device_and_a_query_its_cloud_resource() {
        let named = refs(
            "Network Device",
            &[json!({ "networkDeviceMonitor": { "networkDeviceId": format!(" {DEVICE} ") } })],
        );
        assert_eq!(
            named.ids(ResourceKind::NetworkDevice),
            [DEVICE.to_lowercase()]
        );
        // Only a Network Device monitor's step, and only an id.
        let named = refs(
            "Ping",
            &[json!({ "networkDeviceMonitor": { "networkDeviceId": DEVICE } })],
        );
        assert!(named.is_empty());
        let named = refs(
            "Network Device",
            &[json!({ "networkDeviceMonitor": { "networkDeviceId": "core-switch" } })],
        );
        assert!(named.is_empty());
        let named = refs(
            "Metrics",
            &[
                json!({ "metricMonitor": { "metricViewConfig": { "queryConfigs": [
                { "eventScope": { "cloudResourceId": DEVICE }, "metricQueryData": { "filterData": { "metricName": "CPUUtilization" } } },
                { "eventScope": { "cloudResourceId": "i-0abc" } },
                { "eventScope": "nope" }
            ] } } }),
            ],
        );
        assert_eq!(
            named.ids(ResourceKind::CloudResource),
            [DEVICE.to_lowercase()]
        );
    }

    #[test]
    fn steps_held_without_their_class_names_are_read_alike() {
        let bare = json!({
            "monitorStepsInstanceArray": [{ "hostMonitor": { "hostIdentifier": "prod-01" } }]
        });
        let named = step_refs("Host", Some(&bare));
        assert_eq!(named.names(ResourceKind::Host), ["prod-01"]);
        assert!(step_refs("Host", Some(&json!({ "monitorStepsInstanceArray": {} }))).is_empty());
    }

    #[test]
    fn the_network_device_a_monitor_watches_is_its_step_s_else_the_first_step_s_that_watches_one() {
        let steps = json!({
            "_type": "MonitorSteps",
            "value": { "monitorStepsInstanceArray": [
                { "_type": "MonitorStep", "value": { "id": "s1" } },
                { "_type": "MonitorStep", "value": { "id": "s2", "networkDeviceMonitor": { "networkDeviceId": "device-2" } } },
                { "_type": "MonitorStep", "value": { "id": "s3", "networkDeviceMonitor": { "networkDeviceId": "device-3" } } }
            ] }
        });
        assert_eq!(device_id_for_monitor(Some(&steps), "s3"), "device-3");
        assert_eq!(device_id_for_monitor(Some(&steps), "s1"), "device-2");
        assert_eq!(device_id_for_monitor(Some(&steps), ""), "device-2");
        assert_eq!(device_id_for_monitor(None, "s3"), "");
    }
}
