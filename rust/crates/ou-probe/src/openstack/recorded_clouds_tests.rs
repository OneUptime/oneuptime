//! What a probe sends for a cloud is what the OpenStack agent sends for it, so a page, a monitor and
//! an alert read either one alike. Both halves were recorded from real clouds at one moment
//! (`Tests/Ops/openstack-e2e`): what each API answered, and what the agent's exporter said of it.

use super::rating_regions_tests::{answer, deps_of, job_of};
use super::*;
use crate::openstack::transport::{OpenStackHttpRequest, OpenStackHttpResponse};
use async_trait::async_trait;
use ou_testkit::ExportedSeries;
use serde_json::json;
use std::collections::BTreeSet;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::{fs, io};
use url::Url;

const COMMON: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../packages/Common");

/// The services of a recording: how the names of its scenes begin, and each service's type in
/// Keystone's catalog with the files of the exporter that speak of it.
type Recording = (&'static str, &'static [(&'static str, &'static str)]);

const RECORDINGS: [Recording; 14] = [
    ("epoxy-ovn/healthy", WHOLE_CLOUD),
    ("flamingo-ovn/healthy", WHOLE_CLOUD),
    ("gazpacho-ovn/healthy", WHOLE_CLOUD),
    ("gazpacho-ovs/", WHOLE_CLOUD),
    ("hibiscus-ovn/", WHOLE_CLOUD),
    ("services-octavia/", &[("load-balancer", "load-balancer")]),
    ("services-manila/", &[("sharev2", "sharev2")]),
    (
        "services-heat-magnum/heat-",
        &[("orchestration", "orchestration")],
    ),
    (
        "services-heat-magnum/magnum-",
        &[("container-infra", "container-infra")],
    ),
    ("services-trove/", &[("database", "database")]),
    (
        "services-designate-barbican-swift/designate-",
        &[("dns", "dns")],
    ),
    (
        "services-designate-barbican-swift/swift-",
        &[("object-store", "object-store")],
    ),
    ("services-gnocchi/", &[("metric", "gnocchi")]),
    ("services-ironic/", &[("baremetal", "baremetal")]),
];

const WHOLE_CLOUD: &[(&str, &str)] = &[
    ("identity", "identity"),
    ("compute", "compute"),
    ("placement", "placement"),
    ("network", "network"),
    ("block-storage", "volume"),
    ("image", "image"),
];

/// The end of a list's address, the call that recorded it, and its name in the answer.
const LISTS: [(&str, &str, &str); 45] = [
    ("/v3/projects", "keystone-projects", "projects"),
    ("/v3/domains", "keystone-domains", "domains"),
    ("/v3/regions", "keystone-regions", "regions"),
    ("/v3/users", "keystone-users", "users"),
    ("/v3/groups", "keystone-groups", "groups"),
    ("/compute/", "nova-versions", "versions"),
    ("/compute/v2.1/os-services", "nova-services", "services"),
    (
        "/compute/v2.1/os-hypervisors/detail",
        "nova-hypervisors",
        "hypervisors",
    ),
    (
        "/compute/v2.1/os-aggregates",
        "nova-aggregates",
        "aggregates",
    ),
    (
        "/compute/v2.1/os-availability-zone",
        "nova-azs-list",
        "availabilityZoneInfo",
    ),
    ("/compute/v2.1/servers/detail", "nova-servers", "servers"),
    ("/compute/v2.1/flavors/detail", "nova-flavors", "flavors"),
    ("/compute/v2.1/limits", "nova-limits", "limits"),
    (
        "/placement/resource_providers",
        "placement-providers",
        "resource_providers",
    ),
    ("/networking/v2.0/agents", "neutron-agents", "agents"),
    ("/networking/v2.0/networks", "neutron-networks", "networks"),
    ("/networking/v2.0/subnets", "neutron-subnets", "subnets"),
    ("/networking/v2.0/routers", "neutron-routers", "routers"),
    (
        "/networking/v2.0/floatingips",
        "neutron-floatingips",
        "floatingips",
    ),
    (
        "/v2.0/network-ip-availabilities",
        "neutron-ip-availabilities",
        "network_ip_availabilities",
    ),
    (
        "/v2.0/security-groups",
        "neutron-security-groups",
        "security_groups",
    ),
    ("/v2.0/extensions", "neutron-extensions", "extensions"),
    ("/volume/v3/os-services", "cinder-services", "services"),
    (
        "/volume/v3/scheduler-stats/get_pools",
        "cinder-pools",
        "pools",
    ),
    ("/volume/v3/volumes/detail", "cinder-volumes", "volumes"),
    (
        "/volume/v3/snapshots/detail",
        "cinder-snapshots",
        "snapshots",
    ),
    ("/volume/v3/backups/detail", "cinder-backups", "backups"),
    ("/image/v2/images", "glance-images", "images"),
    ("/baremetal/v1/nodes", "ironic-nodes", "nodes"),
    (
        "/baremetal/v1/conductors",
        "ironic-conductors",
        "conductors",
    ),
    ("/orchestration/stacks", "heat-stacks-own", "stacks"),
    ("/orchestration/services", "heat-services", "services"),
    ("/container-infra/clusters", "magnum-clusters", "clusters"),
    (
        "/container-infra/clustertemplates",
        "magnum-clustertemplates",
        "clustertemplates",
    ),
    ("/container-infra/mservices", "magnum-services", "mservices"),
    (
        "/sharev2/shares/detail",
        "manila-shares-versioned",
        "shares",
    ),
    ("/sharev2/services", "manila-services", "services"),
    (
        "/v2/lbaas/loadbalancers",
        "octavia-loadbalancers",
        "loadbalancers",
    ),
    ("/v2/lbaas/pools", "octavia-pools", "pools"),
    ("/v2/lbaas/listeners", "octavia-listeners", "listeners"),
    ("/v2/octavia/amphorae", "octavia-amphorae", "amphorae"),
    (
        "/database/mgmt/instances",
        "trove-mgmt-instances",
        "instances",
    ),
    ("/dns/v2/zones", "designate-zones", "zones"),
    (
        "/dns/v2/service_statuses",
        "designate-service-statuses",
        "service_statuses",
    ),
    ("/metric/v1/status", "gnocchi-status", ""),
];

/// The series that stand on an answer that the older recordings do not hold.
const STANDS_ON: [(&str, &str); 4] = [
    ("openstack_identity_users", "keystone-users"),
    ("openstack_identity_groups", "keystone-groups"),
    ("openstack_nova_availability_zones", "nova-azs-list"),
    (
        "openstack_placement_resource_provider_allocations",
        "placement-allocations",
    ),
];

/// Labels that the exporter leaves empty and a probe fills in; and the one of Cinder's services,
/// which have none, so that the exporter makes one up at every reading.
const FILLED_IN: [(&str, &str); 8] = [
    ("openstack_nova_server_status", "address_ipv4"),
    ("openstack_nova_server_status", "address_ipv6"),
    ("openstack_cinder_agent_state", "uuid"),
    ("openstack_container_infra_cluster_status", "project_id"),
    ("openstack_container_infra_cluster_masters", "project_id"),
    ("openstack_container_infra_cluster_nodes", "project_id"),
    ("openstack_sharev2_share_gb", "share_type_name"),
    ("openstack_sharev2_share_status", "share_type_name"),
];

/// Of the zones that are active, a probe does not read the records: a request for each of them.
const NOT_OF_EVERY_ZONE: [&str; 2] = [
    "openstack_designate_recordsets",
    "openstack_designate_recordsets_status",
];

/// The load balancer and its pool that changed over between the two readings of these scenes.
const CHANGED_OVER: [(&str, &str); 4] = [
    ("lb-error", "ou-lb-ha"),
    ("lb-error", "ou-lb-ha-pool"),
    ("recovered", "ou-lb-ha"),
    ("recovered", "ou-lb-ha-pool"),
];

/// The project of the probe's credential, where no recording says which one.
const OWN_PROJECT: &str = "own";

/// What the exporter answered of `service`, as the agent's collector sends it on.
fn exported(text: &str, service: &str) -> Result<Vec<ExportedSeries>, Box<dyn Error>> {
    let mut all = ExportedSeries::read(text)?;
    for series in &mut all {
        let labels = [
            ("openstack.region.name", "RegionOne"),
            ("openstack_service", service),
        ];
        let labels = labels.map(|(key, value)| (key.to_string(), value.to_string()));
        series.labels.extend(labels);
    }
    Ok(all)
}

/// What the probe's report says of the cloud's parts.
fn sent(report: &OpenStackCollectionReport) -> Result<Vec<ExportedSeries>, Box<dyn Error>> {
    let told = serde_json::to_value(&report.resource_metrics)?;
    let list = |of: &Value| of.as_array().cloned().unwrap_or_default();
    let metrics = list(&told)
        .into_iter()
        .flat_map(|resource| list(&resource["scopeMetrics"]));
    let metrics = metrics.flat_map(|scope| list(&scope["metrics"]));
    let mut series = Vec::new();
    for metric in metrics {
        let name = metric["name"].as_str().ok_or("a metric without a name")?;
        for point in list(&metric["gauge"]["dataPoints"]) {
            let labels = list(&point["attributes"]).into_iter().filter_map(|label| {
                let value = label["value"]["stringValue"].as_str()?;
                Some((label["key"].as_str()?.to_string(), value.to_string()))
            });
            series.push(ExportedSeries {
                metric: name.to_string(),
                labels: labels.collect(),
                value: point["asDouble"]
                    .as_f64()
                    .ok_or("a point without a value")?,
            });
        }
    }
    Ok(series)
}

/// What the catalogue of metrics marks of one.
#[derive(Debug, Default)]
struct Marks {
    off_by_default: bool,
    only_from_probe: bool,
    probes_labels: Vec<String>,
}

fn catalogue() -> Result<BTreeMap<String, Marks>, Box<dyn Error>> {
    let path = format!("{COMMON}/Types/Monitor/OpenStackMetricCatalog.ts");
    let text = fs::read_to_string(path)?;
    let quoted = |list: &str| {
        let words = list.split(']').next().unwrap_or_default().split('"');
        words.skip(1).step_by(2).map(str::to_string).collect()
    };
    let mut marks = BTreeMap::new();
    for metric in text.split("metricName: \"").skip(1) {
        let (name, rest) = metric.split_once('"').ok_or("a metric without a name")?;
        let labels = rest
            .split_once("probeOnlyAttributes: ")
            .map(|(_, list)| list);
        let labels = labels.map(|list| match list.split_once(',') {
            // The name of a list that several metrics share.
            Some((shared, _)) if !list.starts_with('[') => {
                let (_, shared) = text
                    .split_once(&format!("const {shared}:"))
                    .unwrap_or_default();
                quoted(shared.split_once('=').unwrap_or_default().1)
            }
            _ => quoted(list),
        });
        marks.insert(
            name.to_string(),
            Marks {
                off_by_default: rest.contains("offByDefault: "),
                only_from_probe: rest.contains("onlyFromProbe: true"),
                probes_labels: labels.unwrap_or_default(),
            },
        );
    }
    // `OCTAVIA_TRAFFIC_SERIES` builds its ten probe-only metric names dynamically from
    // `prefix` + `suffix`, so `metricName: "` above does not match them.
    if let Some((_, section)) = text.split_once("const OCTAVIA_TRAFFIC_SERIES:") {
        if let Some((body, _)) = section.split_once("\n];") {
            let only_from_probe = text
                .split_once("metricName: `${where.prefix}${traffic.suffix}`")
                .is_some_and(|(_, after)| {
                    after
                        .split_once("});")
                        .is_some_and(|(block, _)| block.contains("onlyFromProbe: true"))
                });
            for entry in body.split("suffix: \"").skip(1) {
                if let Some((suffix, _)) = entry.split_once('"') {
                    for prefix in [
                        "openstack_loadbalancer_stats_",
                        "openstack_loadbalancer_listener_stats_",
                    ] {
                        marks.insert(
                            format!("{prefix}{suffix}"),
                            Marks {
                                off_by_default: false,
                                only_from_probe,
                                probes_labels: Vec::new(),
                            },
                        );
                    }
                }
            }
        }
    }
    Ok(marks)
}

/// A cloud that answers what one scene recorded, in pages as its services do.
#[derive(Debug)]
struct RecordedCloud {
    scene: String,
    folder: PathBuf,
    statuses: BTreeMap<String, u16>,
    catalog: Value,
    project: String,
    exported: Vec<ExportedSeries>,
}

impl RecordedCloud {
    fn load(scene: &str, services: &[(&str, &str)]) -> Result<Self, Box<dyn Error>> {
        let folder = Path::new(COMMON)
            .join("Tests/Fixtures/OpenStack")
            .join(scene);
        let mut statuses = BTreeMap::new();
        for line in fs::read_to_string(folder.join("api-status.txt"))?.lines() {
            let (status, call) = line.split_once(' ').ok_or(line)?;
            statuses.insert(call.to_string(), status.parse()?);
        }
        let mut series = Vec::new();
        for (_, file) in services {
            // Of an API that is stopped, some of the exporter's services say nothing at all.
            match fs::read_to_string(folder.join(format!("exporter/{file}.prom"))) {
                Ok(text) => series.extend(exported(&text, file)?),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        let mut cloud = Self {
            scene: scene.to_string(),
            folder,
            statuses,
            catalog: Value::Null,
            project: OWN_PROJECT.to_string(),
            exported: series,
        };
        let projects = cloud.answer_of("keystone-projects");
        let mut own = projects["projects"].as_array().into_iter().flatten();
        if let Some(own) = own.find(|project| project["name"] == "admin") {
            cloud.project = own["id"].as_str().unwrap_or_default().to_string();
        }
        cloud.catalog = cloud.catalog_of(services);
        Ok(cloud)
    }

    /// The catalog that Keystone makes of the recorded endpoints, or of the one service.
    fn catalog_of(&self, services: &[(&str, &str)]) -> Value {
        let endpoints = self.answer_of("keystone-endpoints");
        let recorded = self.answer_of("keystone-services");
        let entry = |(kind, _): &(&str, &str)| {
            let mut service = recorded["services"].as_array().into_iter().flatten();
            let service = service.find(|service| service["type"] == *kind);
            let endpoint = endpoints["endpoints"].as_array().into_iter().flatten();
            let url = service
                .and_then(|service| {
                    let mut of = endpoint.filter(|one| one["service_id"] == service["id"]);
                    of.next()?["url"].as_str().map(str::to_string)
                })
                .unwrap_or_else(|| match *kind {
                    "object-store" => {
                        format!("https://openstack.example/object-store/v1/AUTH_{OWN_PROJECT}")
                    }
                    kind => format!("https://openstack.example/{kind}"),
                });
            json!({ "type": kind, "name": kind, "endpoints": [
                { "interface": "public", "region_id": "RegionOne", "url": url },
            ] })
        };
        services.iter().map(entry).collect()
    }

    /// What was recorded of `call`, as JSON.
    fn answer_of(&self, call: &str) -> Value {
        let text = fs::read_to_string(self.folder.join(format!("api/{call}.json")));
        text.ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// The name of the item `id` of a recorded list.
    fn name_of(&self, call: &str, key: &str, id: &str) -> String {
        let answer = self.answer_of(call);
        let mut items = answer[key].as_array().into_iter().flatten();
        let item = items.find(|item| item["id"] == id || item["uuid"] == id);
        let name = item.and_then(|item| item["name"].as_str());
        name.unwrap_or_default().to_string()
    }

    /// The call that recorded what `path` is answered with, and its list's name in the answer.
    fn call(&self, request: &OpenStackHttpRequest, path: &str) -> Option<(String, &'static str)> {
        if let Some((_, call, key)) = LISTS.iter().find(|(end, ..)| path.ends_with(end)) {
            let version = request.headers.get("OpenStack-API-Version");
            let is_older = version.is_some_and(|version| version == "compute 2.87");
            return Some(match (*call, is_older) {
                ("nova-hypervisors", true) => ("nova-hypervisors-before-2-88".to_string(), key),
                _ => ((*call).to_string(), key),
            });
        }
        let parts: Vec<&str> = path.split('/').collect();
        let named = |call: &str, list: (&str, &str), id: &str| {
            format!("{call}-{}", self.name_of(list.0, list.1, id))
        };
        Some(match parts.as_slice() {
            [.., "resource_providers", _, what] => (format!("placement-{what}"), ""),
            [.., "agents", _, "dhcp-networks"] => {
                ("neutron-agent-dhcp-networks".to_string(), "networks")
            }
            [.., "stacks", name, _, "resources"] => {
                (format!("heat-stack-resources-{name}"), "resources")
            }
            [.., "clusters", id] => (
                named("magnum-cluster", ("magnum-clusters", "clusters"), id),
                "",
            ),
            [.., "pools", id, "members"] => (
                named("octavia-members", ("octavia-pools", "pools"), id),
                "members",
            ),
            [.., "loadbalancers", id, "stats"] => {
                let list = ("octavia-loadbalancers", "loadbalancers");
                (named("octavia-lb-stats", list, id), "")
            }
            [.., "listeners", id, "stats"] => (
                named(
                    "octavia-listener-stats",
                    ("octavia-listeners", "listeners"),
                    id,
                ),
                "",
            ),
            [.., "zones", id, "recordsets"] => {
                let list = ("designate-zones", "zones");
                (named("designate-recordsets", list, id), "recordsets")
            }
            [.., "object-store", "v1", _] => ("swift-account".to_string(), "containers"),
            _ => return None,
        })
    }

    /// The agents that hold a router, as the exporter named them: one router's were recorded.
    fn agents_of(&self, router: &str) -> Value {
        let agents = self.exported.iter().filter(|series| {
            series.metric == "openstack_neutron_l3_agent_of_router"
                && series
                    .labels
                    .get("router_id")
                    .is_some_and(|id| id == router)
        });
        let agents = agents.map(|series| {
            let label = |key: &str| series.labels.get(key);
            json!({
                "id": label("l3_agent_id"),
                "host": label("agent_host"),
                "ha_state": label("ha_state"),
                "alive": label("agent_alive").is_some_and(|said| said == "true"),
                "admin_state_up": label("agent_admin_up").is_some_and(|said| said == "true"),
            })
        });
        json!({ "agents": agents.collect::<Vec<Value>>() })
    }

    /// The series of `all` by their metric, without what only a probe can say.
    fn comparable(
        &self,
        all: &[ExportedSeries],
        catalogue: &BTreeMap<String, Marks>,
    ) -> BTreeMap<String, Vec<String>> {
        let mut by_metric: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for series in all
            .iter()
            .filter(|series| series.metric.starts_with("openstack_"))
        {
            let metric = series.metric.as_str();
            let marks = catalogue.get(metric);
            let is_unrecorded = STANDS_ON
                .iter()
                .any(|(name, call)| *name == metric && !self.statuses.contains_key(*call));
            let has_changed_over = CHANGED_OVER.iter().any(|(scene, name)| {
                self.scene.ends_with(scene)
                    && metric.starts_with("openstack_loadbalancer_")
                    && series.labels.get("name").is_some_and(|said| said == name)
            });
            if is_unrecorded || has_changed_over || marks.is_some_and(|marks| marks.off_by_default)
            {
                continue;
            }
            let labels = series.labels.iter().filter(|(key, _)| {
                !marks.is_some_and(|marks| marks.probes_labels.contains(key))
                    && !FILLED_IN.contains(&(metric, key.as_str()))
            });
            let labels: Vec<String> = labels
                .map(|(key, value)| format!("{key}={value}"))
                .collect();
            let text = format!("{{{}}} {}", labels.join(","), series.value);
            by_metric.entry(metric.to_string()).or_default().push(text);
        }
        for series in by_metric.values_mut() {
            series.sort();
        }
        by_metric
    }

    /// Where what a probe sends of this cloud is not what the exporter said of it.
    fn differences(
        &self,
        told: &[ExportedSeries],
        catalogue: &BTreeMap<String, Marks>,
    ) -> Vec<String> {
        let said = self.comparable(&self.exported, catalogue);
        let told = self.comparable(told, catalogue);
        let mut differences = Vec::new();
        for metric in said.keys().chain(told.keys()).collect::<BTreeSet<_>>() {
            let none = Vec::new();
            let (said, told) = (said.get(metric), told.get(metric));
            let marks = catalogue.get(metric);
            let is_told_alone = said.is_none()
                && marks.is_some_and(|marks| {
                    // A stopped API, of which the exporter says nothing, reads as down.
                    let is_down = metric.ends_with("_up")
                        && told
                            .into_iter()
                            .flatten()
                            .all(|series| series.ends_with(" 0"));
                    marks.only_from_probe || is_down
                });
            if is_told_alone {
                continue;
            }
            let (said, told) = (said.unwrap_or(&none), told.unwrap_or(&none));
            let without = |of: &[String], other: &[String]| {
                let mut other = other.to_vec();
                let mut left = of.to_vec();
                left.retain(|one| match other.iter().position(|two| one == two) {
                    Some(at) => {
                        other.remove(at);
                        false
                    }
                    None => true,
                });
                left
            };
            let only_told = without(told, said);
            let mut only_said = without(said, told);
            if NOT_OF_EVERY_ZONE.contains(&metric.as_str()) {
                only_said.clear();
            }
            if !only_told.is_empty() || !only_said.is_empty() {
                let scene = &self.scene;
                differences.push(format!(
                    "{scene}: {metric}\n  exporter: {only_said:?}\n  probe: {only_told:?}"
                ));
            }
        }
        differences
    }
}

/// The page of a recorded list that its service would answer `url` with. As services do, a full page
/// offers another one, whether anything follows or not.
fn page(mut body: Value, key: &str, url: &Url) -> Value {
    let query: BTreeMap<String, String> = url.query_pairs().into_owned().collect();
    let limit = query
        .get("limit")
        .and_then(|limit| limit.parse::<usize>().ok());
    let is_bare = body.is_array();
    let list = if is_bare {
        body.as_array_mut()
    } else {
        body[key].as_array_mut()
    };
    let (Some(limit), Some(list)) = (limit, list) else {
        return body;
    };
    let is_at = |item: &Value, marker: &str| {
        ["id", "uuid", "hostname", "name", "network_id"]
            .iter()
            .any(|field| item[*field] == marker)
    };
    let start = match (query.get("marker"), query.get("offset")) {
        (Some(marker), _) => list
            .iter()
            .position(|item| is_at(item, marker))
            .map_or(list.len(), |at| at + 1),
        (None, Some(offset)) => offset.parse().unwrap_or(list.len()),
        (None, None) => 0,
    };
    let items: Vec<Value> = list.iter().skip(start).take(limit).cloned().collect();
    if is_bare {
        return Value::Array(items);
    }
    let next = (items.len() == limit).then_some("https://internal.example/next");
    body[format!("{key}_links")] = json!(next.map(|next| [json!({ "rel": "next", "href": next })]));
    body["next"] = json!(next);
    body["links"] = json!({ "next": next });
    body[key] = Value::Array(items);
    body
}

#[async_trait]
impl OpenStackTransport for RecordedCloud {
    async fn send(
        &self,
        request: OpenStackHttpRequest,
    ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
        let not_found = || answer(404, &json!({ "itemNotFound": { "message": "Not found." } }));
        let Ok(url) = Url::parse(&request.url) else {
            return Ok(not_found());
        };
        let path = url.path();
        if path.ends_with("/v3/auth/tokens") {
            let token = json!({ "token": {
                "expires_at": "2099-01-01T00:00:00.000000Z",
                "project": { "id": self.project, "name": "admin" },
                "roles": [{ "id": "role-admin", "name": "admin" }],
                "catalog": self.catalog,
            } });
            return Ok(answer(201, &token));
        }
        if let ["l3-agents", router, "routers"] = path.rsplit('/').take(3).collect::<Vec<_>>()[..] {
            return Ok(answer(200, &self.agents_of(router)));
        }
        let Some((call, key)) = self.call(&request, path) else {
            return Ok(not_found());
        };
        let Ok(text) = fs::read_to_string(self.folder.join(format!("api/{call}.json"))) else {
            return Ok(not_found());
        };
        match self.statuses.get(&call).copied().unwrap_or(200) {
            0 => Err(OpenStackTransportError::ConnectionRefused(
                "connection refused".to_string(),
            )),
            status => match serde_json::from_str(&text) {
                Ok(body) => Ok(answer(status, &page(body, key, &url))),
                // The page of a server in front of an API that is down.
                Err(_) => Ok(OpenStackHttpResponse {
                    body: text,
                    ..answer(status, &Value::Null)
                }),
            },
        }
    }
}

/// The scenes whose name begins with `prefix`, for which the APIs' answers were recorded.
fn scenes(prefix: &str) -> Result<Vec<String>, Box<dyn Error>> {
    let (folder, start) = prefix.split_once('/').ok_or(prefix)?;
    let mut scenes = Vec::new();
    for entry in fs::read_dir(
        Path::new(COMMON)
            .join("Tests/Fixtures/OpenStack")
            .join(folder),
    )? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(start) && entry.path().join("api-status.txt").exists() {
            scenes.push(format!("{folder}/{name}"));
        }
    }
    scenes.sort();
    Ok(scenes)
}

#[tokio::test(start_paused = true)]
async fn a_probe_says_of_a_cloud_what_the_exporter_says() -> Result<(), Box<dyn Error>> {
    let catalogue = catalogue()?;
    let mut differences = Vec::new();
    let mut compared = 0;
    for (prefix, services) in RECORDINGS {
        let scenes = scenes(prefix)?;
        assert!(!scenes.is_empty(), "{prefix} is recorded");
        for scene in scenes {
            let cloud = Arc::new(RecordedCloud::load(&scene, services)?);
            // In pages of two, so that every list is read past its first page.
            let deps = OpenStackCollectorDeps {
                page_size: Some(2),
                ..deps_of(&cloud)
            };
            let report = collect_openstack(&job_of(&[]), &deps).await;
            let has_identity = services.iter().any(|(kind, _)| *kind == "identity");
            let is_down_scene = scene.ends_with("api-down") || scene.ends_with("heat-engine-down");
            let expected_status = if is_down_scene {
                if has_identity {
                    "PartiallySucceeded"
                } else {
                    "Failed"
                }
            } else if has_identity {
                "Succeeded"
            } else {
                // Single-service recordings carry no Keystone lists, so Identity answers 404
                // while the recorded service itself succeeds without an error message.
                "PartiallySucceeded"
            };
            assert_eq!(
                report.status, expected_status,
                "{scene}: {:?}",
                report.error_message
            );
            if !is_down_scene {
                assert_eq!(report.error_message, None, "{scene}");
            }

            // What the clouds say of their insides, for whoever has the rights: never in a report.
            let text = serde_json::to_string(&report)?;
            for secret in ["n0t-in-any-report!", "Traceback", "a-token"] {
                assert!(!text.contains(secret), "{scene} reports {secret}");
            }
            differences.extend(cloud.differences(&sent(&report)?, &catalogue));
            compared += cloud.exported.len();
        }
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));
    assert!(compared > 2_500, "{compared} series were compared");
    Ok(())
}
