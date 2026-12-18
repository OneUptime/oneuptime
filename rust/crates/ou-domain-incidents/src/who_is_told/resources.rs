//! What an incident or alert a monitor's criteria would open is about besides its monitor, as
//! its create attaches it (`WhoIsToldService.attachResources`, `MonitorResourceContext`), for
//! the owner and label rules that inherit from it:
//!
//! - what the monitor's configuration names (`resolveResourceContextForMonitor`): each step on
//!   the current value of the resource it is bound to (`InfrastructureResourceBinding
//!   .resolveMonitorSteps`), the identifiers its steps name
//!   (`MonitorStepResourceIdentity.extractResourceRefsFromMonitor`), and the project's rows they
//!   name, a name in any case (`SeriesResourceLinker.resolveResourceRefs`);
//! - what someone linked the monitor to by hand (`resolveLinkedResourcesForMonitor`,
//!   [`ou_workers::affected_resources::read_for_monitors`]).
//!
//! Only the kinds an owner or label rule inherits from are read: hosts, Kubernetes clusters,
//! Docker and Podman hosts, and services. What else a record is linked to - a Proxmox or Ceph
//! cluster, an OpenStack cloud, a vCenter, an XCP-ng pool, a storage array, a Docker Swarm, an
//! IoT fleet, a database, a cloud resource, a network device - no rule inherits anything from,
//! so nothing a resolve works out reads it.
//!
//! Neither path ever fails a resolve: a read that fails links nothing from that path, as the
//! create links nothing and creates the record (Node logs it and goes on).

use super::criteria::id_text;
use super::record_rules::InheritSource;
use crate::state::DomainError;
use ou_workers::affected_resources::{read_for_monitors, LinkedAffectedResourceType};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

/// How many rows one lookup reads (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// One kind of resource a rule inherits from besides the monitor, as a lookup reads it
/// (`SeriesResourceLinker.resourceKinds`, `SeriesResourceLabels`).
#[derive(Debug, Clone, Copy)]
struct ResourceKind {
    source: InheritSource,
    table: &'static str,
    /// The column a name is matched on.
    name_column: &'static str,
    /// The attribute keys that name one by id, and by name, in the order they are read.
    id_keys: &'static [&'static str],
    name_keys: &'static [&'static str],
}

/// The kinds, in the order their lookups are sent.
const KINDS: [ResourceKind; 5] = [
    ResourceKind {
        source: InheritSource::Hosts,
        table: "Host",
        name_column: "hostIdentifier",
        id_keys: &["resource.oneuptime.host.id", "oneuptime.host.id"],
        name_keys: &[
            "resource.oneuptime.host.name",
            "oneuptime.host.name",
            "resource.host.name",
            "host.name",
        ],
    },
    // A Docker or Podman host is named by its own stamps only: `host.name` is a Host's.
    ResourceKind {
        source: InheritSource::DockerHosts,
        table: "DockerHost",
        name_column: "hostIdentifier",
        id_keys: &[
            "resource.oneuptime.docker.host.id",
            "oneuptime.docker.host.id",
        ],
        name_keys: &[
            "resource.oneuptime.docker.host.name",
            "oneuptime.docker.host.name",
        ],
    },
    ResourceKind {
        source: InheritSource::PodmanHosts,
        table: "PodmanHost",
        name_column: "hostIdentifier",
        id_keys: &[
            "resource.oneuptime.podman.host.id",
            "oneuptime.podman.host.id",
        ],
        name_keys: &[
            "resource.oneuptime.podman.host.name",
            "oneuptime.podman.host.name",
        ],
    },
    ResourceKind {
        source: InheritSource::KubernetesClusters,
        table: "KubernetesCluster",
        name_column: "clusterIdentifier",
        id_keys: &[
            "resource.oneuptime.kubernetes.cluster.id",
            "oneuptime.kubernetes.cluster.id",
        ],
        name_keys: &[
            "resource.oneuptime.kubernetes.cluster.name",
            "oneuptime.kubernetes.cluster.name",
            "resource.k8s.cluster.name",
            "k8s.cluster.name",
        ],
    },
    ResourceKind {
        source: InheritSource::Services,
        table: "Service",
        name_column: "name",
        id_keys: &["resource.oneuptime.service.id", "oneuptime.service.id"],
        name_keys: &[
            "resource.oneuptime.service.name",
            "oneuptime.service.name",
            "resource.service.name",
            "service.name",
        ],
    },
];

/// The ids and names of one kind a monitor's configuration names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KindRefs {
    pub ids: Vec<String>,
    pub names: Vec<String>,
}

/// The identifiers a monitor's configuration names, of each kind a rule inherits from
/// (`SeriesResourceRefs`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResourceRefs {
    by_source: HashMap<InheritSource, KindRefs>,
}

impl ResourceRefs {
    /// What it names of one kind.
    pub fn of(&self, source: InheritSource) -> KindRefs {
        self.by_source.get(&source).cloned().unwrap_or_default()
    }

    fn entry(&mut self, source: InheritSource) -> &mut KindRefs {
        self.by_source.entry(source).or_default()
    }

    /// It names nothing (`isEmpty`): no lookup is made.
    pub fn is_empty(&self) -> bool {
        self.by_source
            .values()
            .all(|refs| refs.ids.is_empty() && refs.names.is_empty())
    }

    /// Each list's values once, in their order (`dedupeRefs`).
    fn dedupe(&mut self) {
        for refs in self.by_source.values_mut() {
            refs.ids = once(std::mem::take(&mut refs.ids));
            refs.names = once(std::mem::take(&mut refs.names));
        }
    }
}

/// Each value once, as written, in its order (a JavaScript `Set` of them).
fn once(values: Vec<String>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for value in values {
        if !kept.contains(&value) {
            kept.push(value);
        }
    }
    kept
}

/// The resources a record is about, of each kind a rule inherits from, each once: what the
/// monitor's configuration names, then what it was linked to by hand (`attachResolvedResources`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordResources {
    by_source: HashMap<InheritSource, Vec<String>>,
}

impl RecordResources {
    /// Its resources of one kind, by id; none for the monitor, which a resolve holds itself.
    pub fn ids(&self, source: InheritSource) -> &[String] {
        self.by_source.get(&source).map_or(&[], Vec::as_slice)
    }

    /// Adds the ids it does not hold yet, after those it holds (`mergeById`).
    fn merge(&mut self, source: InheritSource, ids: &[String]) {
        let held = self.by_source.entry(source).or_default();
        for id in ids {
            if !held.contains(id) {
                held.push(id.clone());
            }
        }
    }

    /// It is about nothing besides its monitor.
    pub fn is_empty(&self) -> bool {
        self.by_source.values().all(Vec::is_empty)
    }
}

/// A class's data, as its JSON holds it: under `value` beside its `_type`, or as it is.
fn data_of(value: &Value) -> &Value {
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

/// A value as an attribute map, or none (`asAttributeRecord`): step JSON is not checked.
fn as_record(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

/// The steps of a monitor, each's data (`monitorSteps.data.monitorStepsInstanceArray`).
fn steps_of(monitor_steps: Option<&Value>) -> Vec<&Value> {
    monitor_steps
        .map(data_of)
        .and_then(|steps| steps.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(data_of)
        .collect()
}

/// Where a monitor type's step names its resource by value, and what that value is matched on
/// (`InfrastructureResourceBinding.RESOURCE_KEYS`) - of the types whose resource a rule
/// inherits from.
#[derive(Debug, Clone, Copy)]
struct BoundKey {
    source: InheritSource,
    /// The step's config, and the field naming the resource in it.
    step_key: &'static str,
    identifier_field: &'static str,
    /// The resource's table, and the column its telemetry is matched on.
    table: &'static str,
    match_column: &'static str,
    /// A host name: ingest stores it trimmed and lower-cased (`canonicalizeEntityValue`).
    is_canonical_host_name: bool,
}

fn bound_key(monitor_type: &str) -> Option<BoundKey> {
    let key = |source, step_key, identifier_field, table, is_canonical_host_name| BoundKey {
        source,
        step_key,
        identifier_field,
        table,
        match_column: identifier_field,
        is_canonical_host_name,
    };
    Some(match monitor_type {
        "Host" => key(
            InheritSource::Hosts,
            "hostMonitor",
            "hostIdentifier",
            "Host",
            true,
        ),
        "Docker" => key(
            InheritSource::DockerHosts,
            "dockerMonitor",
            "hostIdentifier",
            "DockerHost",
            true,
        ),
        "Podman" => key(
            InheritSource::PodmanHosts,
            "podmanMonitor",
            "hostIdentifier",
            "PodmanHost",
            true,
        ),
        "Kubernetes" => key(
            InheritSource::KubernetesClusters,
            "kubernetesMonitor",
            "clusterIdentifier",
            "KubernetesCluster",
            false,
        ),
        _ => return None,
    })
}

impl BoundKey {
    /// A step's value as the worker filters on it (`normalize`).
    fn normalize(&self, identifier: &str) -> String {
        if self.is_canonical_host_name {
            identifier.trim().to_lowercase()
        } else {
            identifier.trim().to_string()
        }
    }
}

/// The value of the resource a step watches now (`currentValue`, by its bound id only): its
/// bound resource's, when the project still has it with a value, else its own - host names
/// canonical either way. A read that fails leaves it on its own value.
async fn current_value(
    pool: &PgPool,
    project: Uuid,
    key: &BoundKey,
    identifier: &str,
    resource_id: Option<&str>,
) -> String {
    let own = key.normalize(identifier);
    let Some(resource_id) = resource_id.and_then(|id| Uuid::parse_str(id).ok()) else {
        return own;
    };
    let read = sqlx::query_scalar::<_, Option<String>>(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{column}" FROM "{table}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
        column = key.match_column,
        table = key.table,
    )))
    .bind(resource_id)
    .bind(project)
    .fetch_optional(pool)
    .await;
    match read {
        Ok(Some(Some(value))) if !value.is_empty() => key.normalize(&value),
        Ok(_) => own,
        Err(error) => {
            tracing::warn!(
                "WhoIsTold: could not read the resource of a {} step: {error}",
                key.step_key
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
    let key = bound_key(monitor_type)?;
    let mut steps = monitor_steps?.clone();
    let mut changed = false;
    let array = data_of_mut(&mut steps)
        .and_then(|steps| steps.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut)?;
    for step in array.iter_mut() {
        let Some(config) = data_of_mut(step)
            .and_then(|data| data.get_mut(key.step_key))
            .and_then(Value::as_object_mut)
        else {
            continue;
        };
        let identifier = config
            .get(key.identifier_field)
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
        let current = current_value(pool, project, &key, &identifier, resource_id.as_deref()).await;
        if current != identifier {
            config.insert(key.identifier_field.to_string(), Value::String(current));
            changed = true;
        }
    }
    changed.then_some(steps)
}

/// Every value of the keys, each once, in the keys' order (`collectLabelValues`): a text, or
/// each text of a list.
fn collect_values(attributes: &Map<String, Value>, keys: &[&str]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut add = |text: &str| {
        if !text.is_empty() && !found.iter().any(|seen| seen == text) {
            found.push(text.to_string());
        }
    };
    for key in keys {
        match attributes.get(*key) {
            Some(Value::String(text)) => add(text),
            Some(Value::Array(items)) => {
                for item in items {
                    if let Some(text) = item.as_str() {
                        add(text);
                    }
                }
            }
            _ => {}
        }
    }
    found
}

/// What an attribute map names of each kind (`SeriesResourceLabels.extractResourceRefs`).
fn refs_of_attributes(attributes: &Map<String, Value>) -> ResourceRefs {
    let mut refs = ResourceRefs::default();
    for kind in KINDS {
        let entry = refs.entry(kind.source);
        entry.ids = collect_values(attributes, kind.id_keys);
        entry.names = collect_values(attributes, kind.name_keys);
    }
    refs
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

/// The steps' sub-configs that name telemetry services (`getTelemetryServiceIds`).
const TELEMETRY_SERVICE_KEYS: [&str; 7] = [
    "logMonitor",
    "securityEventsMonitor",
    "llmMonitor",
    "traceMonitor",
    "exceptionMonitor",
    "profileMonitor",
    "metricMonitor",
];

/// The attribute filters of every metric query of a step, merged, each key's texts once in
/// their order (`collectMetricFilterAttributes`): only a text names anything - a Search or
/// Includes filter names no one row.
fn metric_filter_attributes(step: &Value) -> Map<String, Value> {
    let mut values_by_key: Vec<(String, Vec<String>)> = Vec::new();
    for config_key in METRIC_VIEW_CONFIG_KEYS {
        let query_configs = step
            .get(config_key)
            .and_then(|config| config.get("metricViewConfig"))
            .and_then(|view| view.get("queryConfigs"))
            .and_then(Value::as_array);
        for query_config in query_configs.into_iter().flatten() {
            let attributes = query_config
                .get("metricQueryData")
                .and_then(|data| data.get("filterData"))
                .and_then(|filter| filter.get("attributes"))
                .and_then(Value::as_object);
            for (key, value) in attributes.into_iter().flatten() {
                let Some(text) = value.as_str().filter(|text| !text.is_empty()) else {
                    continue;
                };
                let at = match values_by_key.iter().position(|(held, _)| held == key) {
                    Some(at) => at,
                    None => {
                        values_by_key.push((key.clone(), Vec::new()));
                        values_by_key.len() - 1
                    }
                };
                let values = &mut values_by_key[at].1;
                if !values.iter().any(|held| held == text) {
                    values.push(text.to_string());
                }
            }
        }
    }
    values_by_key
        .into_iter()
        .map(|(key, values)| {
            let value = match values.as_slice() {
                [one] => Value::String(one.clone()),
                _ => Value::Array(values.into_iter().map(Value::String).collect()),
            };
            (key, value)
        })
        .collect()
}

/// The telemetry services a step names, by id (`getTelemetryServiceIds`): every sub-config's
/// list, an id an `ObjectID` or the text itself; anything else names none.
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
                Value::Object(object) if object.get("_type") == Some(&json!("ObjectID")) => {
                    id_text(Some(id))
                }
                Value::Number(number) => number.to_string(),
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

/// The resource a step's form names for its monitor type (`getDeclaredIdentifier`), trimmed:
/// a host's, a Docker or Podman host's, a Kubernetes cluster's.
fn declared_identifier(monitor_type: &str, step: &Value) -> Option<(InheritSource, String)> {
    let key = bound_key(monitor_type)?;
    let identifier = step
        .get(key.step_key)
        .and_then(|config| config.get(key.identifier_field))
        .and_then(Value::as_str)?
        .trim();
    (!identifier.is_empty()).then(|| (key.source, identifier.to_string()))
}

/// What one step names (`collectFromStep`): the resource its form names, its telemetry
/// services, what its metric queries' filters name - a Docker or Podman monitor's host filter
/// names its own host, never a Host - and the Kubernetes cluster a Logs monitor's filter names.
fn collect_from_step(refs: &mut ResourceRefs, monitor_type: &str, step: &Value) {
    if !step.is_object() {
        return;
    }
    if let Some((source, identifier)) = declared_identifier(monitor_type, step) {
        refs.entry(source).names.push(identifier);
    }
    refs.entry(InheritSource::Services)
        .ids
        .extend(telemetry_service_ids(step));
    let filters = metric_filter_attributes(step);
    if !filters.is_empty() {
        let mut named = refs_of_attributes(&filters);
        if matches!(monitor_type, "Docker" | "Podman") {
            named.by_source.remove(&InheritSource::Hosts);
        }
        for kind in KINDS {
            let from = named.of(kind.source);
            let into = refs.entry(kind.source);
            into.ids.extend(from.ids);
            into.names.extend(from.names);
        }
    }
    if let Some(attributes) =
        as_record(step.get("logMonitor").and_then(|log| log.get("attributes")))
    {
        let texts: Map<String, Value> = attributes
            .iter()
            .filter_map(|(key, value)| {
                let text = value.as_str()?.trim();
                (!text.is_empty()).then(|| (key.clone(), Value::String(text.to_string())))
            })
            .collect();
        let clusters = refs_of_attributes(&texts).of(InheritSource::KubernetesClusters);
        let into = refs.entry(InheritSource::KubernetesClusters);
        into.ids.extend(clusters.ids);
        into.names.extend(clusters.names);
    }
}

/// Every resource a monitor's steps name, of the kinds a rule inherits from, all steps' each
/// once (`MonitorStepResourceIdentity.extractResourceRefsFromMonitor`): a monitor with three
/// host steps names three hosts - what opens does not know which step fired. None for a
/// monitor with no type.
pub fn step_resource_refs(monitor_type: &str, monitor_steps: Option<&Value>) -> ResourceRefs {
    let mut refs = ResourceRefs::default();
    if monitor_type.is_empty() {
        return refs;
    }
    for step in steps_of(monitor_steps) {
        collect_from_step(&mut refs, monitor_type, step);
    }
    refs.dedupe();
    refs
}

/// The project's rows of one kind with these ids or names, each once, the rows of the ids first
/// (`resolveResourceIds`, a name in any case): each read newest first, as the services read. An
/// id Postgres does not read as one, or a name it cannot hold, fails the read, as it fails
/// Node's.
async fn resolve_kind(
    pool: &PgPool,
    project: Uuid,
    kind: &ResourceKind,
    refs: &KindRefs,
) -> Result<Vec<String>, sqlx::Error> {
    let mut resolved: Vec<String> = Vec::new();
    if !refs.ids.is_empty() {
        let rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id"::text FROM "{table}"
               WHERE "projectId" = $1 AND "_id" = ANY($2::text[]::uuid[])
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $3"#,
            table = kind.table,
        )))
        .bind(project)
        .bind(&refs.ids)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(pool)
        .await?;
        resolved.extend(rows);
    }
    if !refs.names.is_empty() {
        let names: Vec<String> = refs
            .names
            .iter()
            .map(|name| name.to_lowercase().trim().to_string())
            .collect();
        let rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id"::text FROM "{table}"
               WHERE "projectId" = $1 AND LOWER("{column}") = ANY($2)
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $3"#,
            table = kind.table,
            column = kind.name_column,
        )))
        .bind(project)
        .bind(&names)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(pool)
        .await?;
        resolved.extend(rows);
    }
    Ok(once(resolved))
}

/// The project's rows the identifiers name, of each kind (`SeriesResourceLinker
/// .resolveResourceRefs` with names in any case): only rows of the monitor's own project, so an
/// identifier can never pull in another project's resource.
pub async fn resolve_refs(
    pool: &PgPool,
    project: Uuid,
    refs: &ResourceRefs,
) -> Result<RecordResources, sqlx::Error> {
    let mut resolved = RecordResources::default();
    for kind in KINDS {
        let of_kind = refs.of(kind.source);
        if of_kind.ids.is_empty() && of_kind.names.is_empty() {
            continue;
        }
        let ids = resolve_kind(pool, project, &kind, &of_kind).await?;
        resolved.merge(kind.source, &ids);
    }
    Ok(resolved)
}

/// What a monitor's configuration names (`resolveResourceContextForMonitor`): its steps on
/// their resources' current values, the identifiers they name, and the project's rows those
/// are. None for a monitor whose configuration names nothing, without a read; none when a
/// lookup fails - linking is no reason to fail what opens.
pub async fn configured_resources(
    pool: &PgPool,
    project: Uuid,
    monitor_id: &str,
    monitor_type: &str,
    monitor_steps: Option<&Value>,
) -> RecordResources {
    let current = steps_on_current_values(pool, project, monitor_type, monitor_steps).await;
    let refs = step_resource_refs(monitor_type, current.as_ref().or(monitor_steps));
    if refs.is_empty() {
        return RecordResources::default();
    }
    match resolve_refs(pool, project, &refs).await {
        Ok(resolved) => resolved,
        Err(error) => {
            tracing::error!(
                "WhoIsTold: could not resolve the affected resources of monitor {monitor_id}: {error}"
            );
            RecordResources::default()
        }
    }
}

/// The source a kind of linked resource is held as, of those a rule inherits from
/// (`LINKED_RESOURCE_KEYS`).
fn linked_source(kind: LinkedAffectedResourceType) -> Option<InheritSource> {
    Some(match kind {
        LinkedAffectedResourceType::Host => InheritSource::Hosts,
        LinkedAffectedResourceType::KubernetesCluster => InheritSource::KubernetesClusters,
        LinkedAffectedResourceType::DockerHost => InheritSource::DockerHosts,
        LinkedAffectedResourceType::PodmanHost => InheritSource::PodmanHosts,
        LinkedAffectedResourceType::Service => InheritSource::Services,
        _ => return None,
    })
}

/// What someone linked the monitor to by hand (`resolveLinkedResourcesForMonitor`, Monitor >
/// Overview > Linked Resources): what a website, API or synthetic monitor watches, which its
/// configuration cannot name. None when the read fails.
pub async fn linked_resources(pool: &PgPool, project: Uuid, monitor_id: &str) -> RecordResources {
    let mut linked = RecordResources::default();
    let Ok(monitor) = Uuid::parse_str(monitor_id) else {
        return linked;
    };
    match read_for_monitors(pool, project, &[monitor]).await {
        Ok(resources) => {
            for resource in resources {
                if let Some(source) = linked_source(resource.resource_type) {
                    linked.merge(source, &[resource.id.to_string()]);
                }
            }
            linked
        }
        Err(error) => {
            tracing::error!(
                "WhoIsTold: could not read the linked resources of monitor {monitor_id}: {error}"
            );
            RecordResources::default()
        }
    }
}

/// What an incident or alert a monitor opens is about besides the monitor, read once per
/// monitor however many records its criteria open (`attachResources`): what its configuration
/// names, then what it was linked to by hand, each once.
#[derive(Debug, Default)]
pub struct ResourcesRead {
    by_monitor: HashMap<String, RecordResources>,
}

impl ResourcesRead {
    /// The resources what `monitor` opens is about, read the first time they are asked for.
    pub async fn of(
        &mut self,
        pool: &PgPool,
        project: Uuid,
        monitor_id: &str,
        monitor_type: &str,
        monitor_steps: Option<&Value>,
    ) -> RecordResources {
        let key = monitor_id.trim().to_lowercase();
        if let Some(known) = self.by_monitor.get(&key) {
            return known.clone();
        }
        let configured =
            configured_resources(pool, project, monitor_id, monitor_type, monitor_steps).await;
        let linked = linked_resources(pool, project, monitor_id).await;
        let mut about = RecordResources::default();
        for kind in KINDS {
            about.merge(kind.source, configured.ids(kind.source));
            about.merge(kind.source, linked.ids(kind.source));
        }
        self.by_monitor.insert(key, about.clone());
        about
    }
}

/// A source's label table, the column it names a resource by, and the resource's table
/// (`HostLabel`, ... - the `labels` relation the engines read).
fn label_table(source: InheritSource) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match source {
        InheritSource::Monitors => return None,
        InheritSource::Hosts => ("HostLabel", "hostId", "Host"),
        InheritSource::KubernetesClusters => (
            "KubernetesClusterLabel",
            "kubernetesClusterId",
            "KubernetesCluster",
        ),
        InheritSource::DockerHosts => ("DockerHostLabel", "dockerHostId", "DockerHost"),
        InheritSource::PodmanHosts => ("PodmanHostLabel", "podmanHostId", "PodmanHost"),
        InheritSource::Services => ("ServiceLabel", "serviceId", "Service"),
    })
}

/// The labels of a source's resources, each resource's in turn (`readInheritedLabels`, one
/// `findOneById` with its labels per resource): a resource that is gone has none. Whether each
/// is the project's own is the plan's to say.
pub async fn labels_of(
    pool: &PgPool,
    source: InheritSource,
    resources: &[String],
) -> Result<Vec<String>, DomainError> {
    let Some((table, column, resource_table)) = label_table(source) else {
        return Ok(Vec::new());
    };
    let mut labels: Vec<String> = Vec::new();
    for resource in resources {
        let Ok(id) = Uuid::parse_str(resource) else {
            continue;
        };
        let of_resource: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT l."labelId"::text FROM "{table}" l
               JOIN "{resource_table}" r ON r."_id" = l."{column}" AND r."deletedAt" IS NULL
               WHERE l."{column}" = $1
               ORDER BY l."labelId" ASC"#
        )))
        .bind(id)
        .fetch_all(pool)
        .await
        .map_err(|error| {
            DomainError::Internal(format!(
                "Who is told could not read the labels of a {resource_table}: {error}"
            ))
        })?;
        labels.extend(of_resource);
    }
    Ok(labels)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVICE_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const SERVICE_B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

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
        step_resource_refs(monitor_type, Some(&steps(data)))
    }

    fn names(refs: &ResourceRefs, source: InheritSource) -> Vec<String> {
        refs.of(source).names
    }

    fn ids(refs: &ResourceRefs, source: InheritSource) -> Vec<String> {
        refs.of(source).ids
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
                names(&named, InheritSource::Services),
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
        for config in [
            "logMonitor",
            "securityEventsMonitor",
            "llmMonitor",
            "traceMonitor",
            "exceptionMonitor",
            "profileMonitor",
            "metricMonitor",
        ] {
            let named = refs(
                "Logs",
                &[json!({ config: { "telemetryServiceIds": [
                    { "_type": "ObjectID", "value": SERVICE_A },
                    SERVICE_B
                ] } })],
            );
            assert_eq!(
                ids(&named, InheritSource::Services),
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
    fn a_declared_identifier_names_its_resource_of_its_own_kind_only() {
        for (monitor_type, config, field, source) in [
            (
                "Host",
                "hostMonitor",
                "hostIdentifier",
                InheritSource::Hosts,
            ),
            (
                "Docker",
                "dockerMonitor",
                "hostIdentifier",
                InheritSource::DockerHosts,
            ),
            (
                "Podman",
                "podmanMonitor",
                "hostIdentifier",
                InheritSource::PodmanHosts,
            ),
            (
                "Kubernetes",
                "kubernetesMonitor",
                "clusterIdentifier",
                InheritSource::KubernetesClusters,
            ),
        ] {
            let named = refs(monitor_type, &[json!({ config: { field: "  prod-01  " } })]);
            assert_eq!(names(&named, source), ["prod-01"], "{monitor_type}");
            for other in InheritSource::ALL {
                if other != source {
                    assert_eq!(named.of(other), KindRefs::default(), "{monitor_type}");
                }
            }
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
        for (monitor_type, config, source) in [
            ("Docker", "dockerMonitor", InheritSource::DockerHosts),
            ("Podman", "podmanMonitor", InheritSource::PodmanHosts),
        ] {
            let named = refs(
                monitor_type,
                &[json!({ config: {
                    "hostIdentifier": "box-01",
                    "metricViewConfig": metric_view(json!({ "resource.host.name": "box-01" }))
                } })],
            );
            assert_eq!(named.of(InheritSource::Hosts), KindRefs::default());
            assert_eq!(names(&named, source), ["box-01"]);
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
        assert_eq!(names(&named, InheritSource::Hosts), ["prod-01"]);
        assert_eq!(ids(&named, InheritSource::Hosts), [SERVICE_A]);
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
        assert!(step_resource_refs("Host", None).is_empty());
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
            names(&named, InheritSource::KubernetesClusters),
            ["prod-cluster", "staging-cluster"]
        );
        assert_eq!(
            names(&named, InheritSource::Services),
            ["checkout-api", "payments-api"]
        );
    }

    #[test]
    fn a_logs_monitor_s_filter_names_its_kubernetes_cluster_and_nothing_else() {
        let named = refs(
            "Logs",
            &[json!({ "logMonitor": { "attributes": {
                "resource.k8s.cluster.name": " prod-cluster ",
                "oneuptime.kubernetes.cluster.id": SERVICE_A,
                "service.name": "checkout-api",
                "host.name": "web-01"
            } } })],
        );
        assert_eq!(
            names(&named, InheritSource::KubernetesClusters),
            ["prod-cluster"]
        );
        assert_eq!(ids(&named, InheritSource::KubernetesClusters), [SERVICE_A]);
        assert_eq!(named.of(InheritSource::Services), KindRefs::default());
        assert_eq!(named.of(InheritSource::Hosts), KindRefs::default());
        for value in [json!(3), json!(true), json!("  ")] {
            let named = refs(
                "Logs",
                &[json!({ "logMonitor": { "attributes": { "k8s.cluster.name": value } } })],
            );
            assert!(named.is_empty());
        }
    }

    #[test]
    fn steps_held_without_their_class_names_are_read_alike() {
        let bare = json!({
            "monitorStepsInstanceArray": [{ "hostMonitor": { "hostIdentifier": "prod-01" } }]
        });
        let named = step_resource_refs("Host", Some(&bare));
        assert_eq!(names(&named, InheritSource::Hosts), ["prod-01"]);
        assert!(
            step_resource_refs("Host", Some(&json!({ "monitorStepsInstanceArray": {} })))
                .is_empty()
        );
    }

    #[test]
    fn what_a_record_is_about_holds_each_resource_once_in_the_order_attached() {
        let mut about = RecordResources::default();
        about.merge(InheritSource::Hosts, &["h1".to_string(), "h2".to_string()]);
        about.merge(InheritSource::Hosts, &["h2".to_string(), "h3".to_string()]);
        assert_eq!(about.ids(InheritSource::Hosts), ["h1", "h2", "h3"]);
        assert!(about.ids(InheritSource::Services).is_empty());
        assert!(about.ids(InheritSource::Monitors).is_empty());
        assert!(!about.is_empty());
        assert!(RecordResources::default().is_empty());
    }
}
