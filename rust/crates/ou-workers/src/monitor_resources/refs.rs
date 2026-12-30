//! The identifiers an attribute map names of each kind of resource (`SeriesResourceLabels`):
//! a breaching series' labels, a metric query's filter, a log or trace query's attributes.
//! One key map for every reader, so a filter and a group-by on the same attribute name the
//! same row, and what links a record and what silences it never drift apart.

use super::kinds::{ResourceKind, KIND_COUNT};
use ou_databases::endpoint::{canonicalize, Address, CallerContext, Purpose};
use ou_databases::system::{normalize, of_receiver_metric};
use serde_json::{Map, Value};

/// The identifiers one series, filter or configuration names, of each kind, by id and by name
/// (`SeriesResourceRefs`): ids are OneUptime's (`oneuptime.*.id`), names the identifiers
/// telemetry carries (`host.name`, `k8s.cluster.name`, `service.name`), matched on a kind's
/// name column. A database is also named by an endpoint it owns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResourceRefs {
    ids: [Vec<String>; KIND_COUNT],
    names: [Vec<String>; KIND_COUNT],
    /// Canonical endpoints (`db.prod:5432`) a configuration names a database by: a Database
    /// or SQL Query monitor's target, or a `server.address` filter. Never a series'.
    database_endpoints: Vec<String>,
}

impl ResourceRefs {
    /// The ids it names of a kind.
    pub fn ids(&self, kind: ResourceKind) -> &[String] {
        &self.ids[kind.index()]
    }

    /// The names it names of a kind.
    pub fn names(&self, kind: ResourceKind) -> &[String] {
        &self.names[kind.index()]
    }

    /// The database endpoints it names.
    pub fn database_endpoints(&self) -> &[String] {
        &self.database_endpoints
    }

    /// It names nothing (`isEmpty`): no lookup is made.
    pub fn is_empty(&self) -> bool {
        self.ids.iter().all(Vec::is_empty)
            && self.names.iter().all(Vec::is_empty)
            && self.database_endpoints.is_empty()
    }

    pub(crate) fn add_id(&mut self, kind: ResourceKind, id: String) {
        self.ids[kind.index()].push(id);
    }

    pub(crate) fn add_name(&mut self, kind: ResourceKind, name: String) {
        self.names[kind.index()].push(name);
    }

    pub(crate) fn add_database_endpoints(&mut self, endpoints: Vec<String>) {
        self.database_endpoints.extend(endpoints);
    }

    /// Forgets what it names of a kind, by id and by name.
    pub(crate) fn clear(&mut self, kind: ResourceKind) {
        self.ids[kind.index()].clear();
        self.names[kind.index()].clear();
    }

    /// Adds everything `other` names after what it names (`mergeRefs`).
    pub(crate) fn extend(&mut self, other: Self) {
        for (held, more) in self.ids.iter_mut().zip(other.ids) {
            held.extend(more);
        }
        for (held, more) in self.names.iter_mut().zip(other.names) {
            held.extend(more);
        }
        self.database_endpoints.extend(other.database_endpoints);
    }

    /// Adds what `other` names of a kind, by id and by name.
    pub(crate) fn extend_kind(&mut self, kind: ResourceKind, other: &Self) {
        self.ids[kind.index()].extend(other.ids(kind).iter().cloned());
        self.names[kind.index()].extend(other.names(kind).iter().cloned());
    }

    /// Each list's values once, in their order (`dedupeRefs`).
    pub(crate) fn dedupe(&mut self) {
        for list in self.ids.iter_mut().chain(self.names.iter_mut()) {
            *list = once(std::mem::take(list));
        }
        self.database_endpoints = once(std::mem::take(&mut self.database_endpoints));
    }
}

/// Each value once, as written, in its order (a JavaScript `Set` of them).
pub(crate) fn once(values: Vec<String>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::with_capacity(values.len());
    for value in values {
        if !kept.contains(&value) {
            kept.push(value);
        }
    }
    kept
}

/// Whether `text` is an id as `ObjectID.isValidUUID` reads one: five groups of 8, 4, 4, 4 and
/// 12 hex digits, in either case.
pub fn is_valid_uuid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups.iter().zip([8, 4, 4, 4, 12]).all(|(group, length)| {
            group.len() == length && group.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}

/// Every text an attribute map holds at any of `keys`, each once, in the keys' order
/// (`collectLabelValues`): a text, or each text of a list; an empty one names nothing.
pub fn label_values(attributes: &Map<String, Value>, keys: &[&str]) -> Vec<String> {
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

/// The `oneuptime.database.server.id` values an attribute map holds, UUID shaped only
/// (`extractDatabaseServerIds`): a user can type the `resource.`-prefixed one, and a malformed
/// one would fail the lookup.
pub fn database_server_ids(attributes: &Map<String, Value>) -> Vec<String> {
    label_values(attributes, ResourceKind::DatabaseServer.id_keys())
        .into_iter()
        .filter(|id| is_valid_uuid(id))
        .collect()
}

/// What an attribute map names of each kind (`SeriesResourceLabels.extractResourceRefs`): never
/// a database's endpoint, a network device or a cloud resource, which no attribute names.
pub fn attribute_refs(attributes: &Map<String, Value>) -> ResourceRefs {
    let mut refs = ResourceRefs::default();
    for kind in ResourceKind::ALL {
        let ids = match kind {
            ResourceKind::DatabaseServer => database_server_ids(attributes),
            _ => label_values(attributes, kind.id_keys()),
        };
        refs.ids[kind.index()] = ids;
        refs.names[kind.index()] = label_values(attributes, kind.name_keys());
    }
    refs
}

/// What a breaching series names (`SeriesResourceLinker.seriesRefsOf`): its labels' resources,
/// but no Host on a Docker or Podman monitor, whose agent stamps the container runtime's host
/// under `host.name` - the step's own host names that monitor's Docker or Podman host.
pub fn series_refs(labels: &Map<String, Value>, monitor_type: &str) -> ResourceRefs {
    let mut refs = attribute_refs(labels);
    if matches!(monitor_type, "Docker" | "Podman") {
        refs.clear(ResourceKind::Host);
    }
    refs
}

/// The attributes that name a database by the endpoint it listens on, its engine, and the
/// Kubernetes namespace and cluster a cluster-local name needs (`DatabaseServerAddressLabelKeys`
/// and the lists beside it). Read from a monitor's own configuration only.
const ADDRESS_KEYS: [&str; 2] = ["resource.server.address", "server.address"];
const PORT_KEYS: [&str; 2] = ["resource.server.port", "server.port"];
const SYSTEM_KEYS: [&str; 4] = [
    "resource.db.system.name",
    "db.system.name",
    "resource.db.system",
    "db.system",
];
const NAMESPACE_KEYS: [&str; 2] = ["resource.k8s.namespace.name", "k8s.namespace.name"];
const CLUSTER_KEYS: [&str; 2] = ["resource.k8s.cluster.name", "k8s.cluster.name"];

/// A number as JavaScript's `String` writes it: an integer without a fraction.
pub(crate) fn js_number_text(number: &serde_json::Number) -> Option<String> {
    if let Some(whole) = number.as_i64() {
        return Some(whole.to_string());
    }
    if let Some(whole) = number.as_u64() {
        return Some(whole.to_string());
    }
    let value = number.as_f64().filter(|value| value.is_finite())?;
    if value.fract() == 0.0 && value.abs() < 1e21 {
        return Some(format!("{value:.0}"));
    }
    Some(value.to_string())
}

/// Every scalar an attribute map holds at any of `keys`, each once (`collectScalarValues`): a
/// text trimmed, a number written as text; a Search or Includes matcher names no single server.
fn scalar_values(attributes: &Map<String, Value>, keys: &[&str]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut add = |value: &Value| {
        let text = match value {
            Value::String(text) => Some(text.trim().to_string()).filter(|text| !text.is_empty()),
            Value::Number(number) => js_number_text(number),
            _ => None,
        };
        if let Some(text) = text {
            if !found.contains(&text) {
                found.push(text);
            }
        }
    };
    for key in keys {
        match attributes.get(*key) {
            Some(Value::Array(items)) => items.iter().for_each(&mut add),
            Some(value) => add(value),
            None => {}
        }
    }
    found
}

/// The canonical endpoint an address, port and engine name, as a database's endpoint rows hold
/// it (`buildDatabaseEndpointRef`): canonicalized as ingest canonicalizes what a client's call
/// saw, so the lookup is an exact match. None for what names no one server - `localhost:5432`
/// is a different server for every caller.
pub fn database_endpoint(
    address: &str,
    port: Option<&str>,
    system: Option<&str>,
    kubernetes_namespace: Option<&str>,
    kubernetes_cluster_name: Option<&str>,
) -> Option<String> {
    if address.trim().is_empty() {
        return None;
    }
    let system = system.and_then(normalize).unwrap_or_default();
    let caller = CallerContext {
        kubernetes_namespace: kubernetes_namespace
            .filter(|name| !name.is_empty())
            .map(str::to_string),
        kubernetes_cluster_name: kubernetes_cluster_name
            .filter(|name| !name.is_empty())
            .map(str::to_string),
        host_name: None,
        is_ephemeral: true,
        runs_in_kubernetes: false,
    };
    let address = Address {
        system: &system,
        address,
        port,
        instance: None,
    };
    canonicalize(&address, &caller, Purpose::ClientCall).map(|endpoint| endpoint.format())
}

/// Every database endpoint one query's attribute filter names (`extractDatabaseEndpoints`):
/// each `server.address`, with each port the filter gives - else the default port of the
/// engine it names, or failing that the engine whose receiver emits `metric_name`. One query's
/// filter, as a port and an engine only mean something beside the address they were written
/// with.
pub fn database_endpoints(
    attributes: &Map<String, Value>,
    metric_name: Option<&str>,
) -> Vec<String> {
    let addresses = scalar_values(attributes, &ADDRESS_KEYS);
    if addresses.is_empty() {
        return Vec::new();
    }
    let ports = scalar_values(attributes, &PORT_KEYS);
    let system = scalar_values(attributes, &SYSTEM_KEYS)
        .into_iter()
        .next()
        .or_else(|| metric_name.and_then(of_receiver_metric).map(str::to_string));
    let namespace = scalar_values(attributes, &NAMESPACE_KEYS)
        .into_iter()
        .next();
    let cluster = scalar_values(attributes, &CLUSTER_KEYS).into_iter().next();
    let ports: Vec<Option<&str>> = if ports.is_empty() {
        vec![None]
    } else {
        ports.iter().map(|port| Some(port.as_str())).collect()
    };
    let mut endpoints: Vec<String> = Vec::new();
    for address in &addresses {
        for port in &ports {
            if let Some(endpoint) = database_endpoint(
                address,
                *port,
                system.as_deref(),
                namespace.as_deref(),
                cluster.as_deref(),
            ) {
                if !endpoints.contains(&endpoint) {
                    endpoints.push(endpoint);
                }
            }
        }
    }
    endpoints
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

    fn map(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_series_labels_name_each_kind_by_every_spelling_of_its_keys() {
        let refs = attribute_refs(&map(json!({
            "resource.host.name": "web-01",
            "oneuptime.host.name": ["web-01", "web-02", 7, ""],
            "oneuptime.host.id": ID,
            "resource.oneuptime.docker.host.name": "dock-01",
            "oneuptime.podman.host.id": ID,
            "k8s.cluster.name": "prod-east",
            "service.name": "checkout-api",
            "resource.oneuptime.service.id": ID,
            "proxmox.cluster.name": "pve",
            "resource.openstack.cloud.name": "openstack-a",
            "vmware.vcenter.name": "vc-01",
            "xcp_ng.pool.id": "4f8d6c1a",
            "ceph.cluster.name": "ceph-a",
            "resource.docker.swarm.cluster.name": "swarm-a",
            "iot.fleet.name": "fleet-a",
            "storage.array.name": "array-a",
            "oneuptime.database.server.id": [ID, "not-an-id"],
            "server.address": "db.prod"
        })));
        assert_eq!(refs.names(ResourceKind::Host), ["web-01", "web-02"]);
        assert_eq!(refs.ids(ResourceKind::Host), [ID]);
        assert_eq!(refs.names(ResourceKind::DockerHost), ["dock-01"]);
        assert_eq!(refs.ids(ResourceKind::PodmanHost), [ID]);
        assert_eq!(refs.names(ResourceKind::KubernetesCluster), ["prod-east"]);
        assert_eq!(refs.names(ResourceKind::Service), ["checkout-api"]);
        assert_eq!(refs.ids(ResourceKind::Service), [ID]);
        assert_eq!(refs.names(ResourceKind::ProxmoxCluster), ["pve"]);
        assert_eq!(refs.names(ResourceKind::OpenStackCloud), ["openstack-a"]);
        assert_eq!(refs.names(ResourceKind::VMwareVCenter), ["vc-01"]);
        assert_eq!(refs.names(ResourceKind::XcpNgPool), ["4f8d6c1a"]);
        assert_eq!(refs.names(ResourceKind::CephCluster), ["ceph-a"]);
        assert_eq!(refs.names(ResourceKind::DockerSwarmCluster), ["swarm-a"]);
        assert_eq!(refs.names(ResourceKind::IoTFleet), ["fleet-a"]);
        assert_eq!(refs.names(ResourceKind::StorageArray), ["array-a"]);
        // A database by its UUID-shaped id stamp only; never by an endpoint a series carries.
        assert_eq!(refs.ids(ResourceKind::DatabaseServer), [ID]);
        assert!(refs.database_endpoints().is_empty());
        for kind in [ResourceKind::CloudResource, ResourceKind::NetworkDevice] {
            assert!(refs.ids(kind).is_empty() && refs.names(kind).is_empty());
        }
        // A Docker or Podman host is named by its own stamps only.
        let stamps = attribute_refs(&map(json!({ "host.name": "box-01" })));
        assert!(stamps.names(ResourceKind::DockerHost).is_empty());
        assert!(stamps.names(ResourceKind::PodmanHost).is_empty());
        assert!(attribute_refs(&map(json!({ "http.route": "/pay" }))).is_empty());
    }

    #[test]
    fn a_docker_or_podman_monitor_s_series_names_no_host() {
        let labels = map(json!({
            "resource.host.name": "box-01",
            "oneuptime.host.id": ID,
            "oneuptime.docker.host.name": "box-01"
        }));
        for monitor_type in ["Docker", "Podman"] {
            let refs = series_refs(&labels, monitor_type);
            assert!(refs.names(ResourceKind::Host).is_empty(), "{monitor_type}");
            assert!(refs.ids(ResourceKind::Host).is_empty(), "{monitor_type}");
            assert_eq!(refs.names(ResourceKind::DockerHost), ["box-01"]);
        }
        let refs = series_refs(&labels, "Metrics");
        assert_eq!(refs.names(ResourceKind::Host), ["box-01"]);
        assert_eq!(refs.ids(ResourceKind::Host), [ID]);
    }

    #[test]
    fn a_filter_names_a_database_by_its_address_port_and_engine_canonically() {
        let endpoints =
            |attributes: Value, metric: Option<&str>| database_endpoints(&map(attributes), metric);
        // The engine's default port when the filter gives none, from the filter's engine or
        // the metric's receiver.
        assert_eq!(
            endpoints(
                json!({ "server.address": "DB.Prod", "db.system.name": "postgresql" }),
                None
            ),
            ["db.prod:5432"]
        );
        assert_eq!(
            endpoints(
                json!({ "server.address": "db.prod" }),
                Some("postgresql.backends")
            ),
            ["db.prod:5432"]
        );
        // A port written as a number or a text; each address with each port.
        assert_eq!(
            endpoints(
                json!({ "resource.server.address": ["db-a", "db-b"], "server.port": [6543, "6544"] }),
                None
            ),
            ["db-a:6543", "db-a:6544", "db-b:6543", "db-b:6544"]
        );
        // A cluster-local name is told apart by its namespace and cluster.
        assert_eq!(
            endpoints(
                json!({
                    "server.address": "orders-db",
                    "server.port": 5432,
                    "k8s.namespace.name": "shop",
                    "k8s.cluster.name": "prod-east"
                }),
                None
            ),
            ["orders-db.shop.svc.cluster.local:5432@prod-east"]
        );
        // What names no one server names none: no address, a loopback, a matcher.
        assert!(endpoints(json!({ "server.port": 5432 }), None).is_empty());
        assert!(endpoints(
            json!({ "server.address": "localhost", "server.port": 5432 }),
            None
        )
        .is_empty());
        assert!(endpoints(
            json!({ "server.address": { "_type": "Search", "value": "db" } }),
            None
        )
        .is_empty());
        assert_eq!(
            database_endpoint("  ", Some("5432"), None, None, None),
            None
        );
    }

    #[test]
    fn a_number_is_written_as_javascript_writes_it() {
        for (value, text) in [
            (json!(5432), "5432"),
            (json!(5432.0), "5432"),
            (json!(1.5), "1.5"),
            (json!(-3), "-3"),
        ] {
            let Value::Number(number) = value else {
                continue;
            };
            assert_eq!(js_number_text(&number).as_deref(), Some(text));
        }
    }

    #[test]
    fn an_id_is_one_when_it_has_the_shape_of_one() {
        assert!(is_valid_uuid(ID));
        assert!(is_valid_uuid(&ID.to_uppercase()));
        for text in [
            "",
            "not-an-id",
            "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa",
            "{aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa}",
        ] {
            assert!(!is_valid_uuid(text), "{text}");
        }
        let mut refs = ResourceRefs::default();
        refs.add_name(ResourceKind::Host, "a".to_string());
        refs.add_name(ResourceKind::Host, "a".to_string());
        refs.add_database_endpoints(vec!["db:1".to_string(), "db:1".to_string()]);
        refs.dedupe();
        assert_eq!(refs.names(ResourceKind::Host), ["a"]);
        assert_eq!(refs.database_endpoints(), ["db:1"]);
    }
}
