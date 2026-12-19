//! WHICH PART OF AN OPENSTACK CLOUD A MONITOR'S SERIES IS ABOUT (the pure part of Node's
//! `Common/Server/Utils/OpenStack/OpenStackAlertContext.ts` that the notices read).
//!
//! A monitor's series says which part crossed the line: a nova-compute by its binary and host, a
//! router by its ID. Each part it may be about is a candidate for a row to confirm, most likely
//! first; the server reads the rows. What the alert context adds to a description is not here
//! (#15543).

use serde::Serialize;
use serde_json::{Map, Value};

/// What a template's anchor query is called: it reads an API's `_up` only to tell a part that went
/// away from a cloud that went quiet (`OPENSTACK_ANCHOR_METRIC_ALIAS`).
pub const ANCHOR_METRIC_ALIAS: &str = "service_reporting";

/// The attribute an instance's own series name it by (`OPENSTACK_INSTANCE_ID_ATTRIBUTE`).
pub const INSTANCE_ID_ATTRIBUTE: &str = "openstack.instance.id";

/// `OPENSTACK_API_UP_METRIC_NAMES`: the service each "is its API answering" series is of.
pub fn api_up_service(metric: &str) -> Option<&'static str> {
    Some(match metric {
        "openstack_identity_up" => "identity",
        "openstack_nova_up" => "compute",
        "openstack_placement_up" => "placement",
        "openstack_neutron_up" => "network",
        "openstack_cinder_up" => "volume",
        "openstack_glance_up" => "image",
        "openstack_cloudkitty_up" => "rating",
        "openstack_ironic_up" => "baremetal",
        "openstack_heat_up" => "orchestration",
        "openstack_container_infra_up" => "container-infra",
        "openstack_sharev2_up" => "sharev2",
        "openstack_loadbalancer_up" => "load-balancer",
        "openstack_designate_up" => "dns",
        "openstack_gnocchi_up" => "gnocchi",
        "openstack_object_store_up" => "object-store",
        "openstack_barbican_up" => "key-manager",
        "openstack_trove_up" => "database",
        _ => return None,
    })
}

/// One part a series may be about (`OpenStackSeriesPart`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeriesPart {
    /// Its kind.
    pub kind: &'static str,
    /// Its row's id.
    pub external_id: String,
}

/// `readLabel`: one series label, in either spelling ingest and the exporter write it, when it is
/// text with more than white space.
pub fn read_label(labels: Option<&Map<String, Value>>, key: &str) -> Option<String> {
    let labels = labels?;
    [key.to_string(), format!("resource.{key}")]
        .iter()
        .filter_map(|candidate| labels.get(candidate).and_then(Value::as_str))
        .map(ou_kubernetes::js_builtins::trim)
        .find(|value| !value.is_empty())
        .map(str::to_string)
}

/// `getOpenStackPartOfSeries`: the parts one series may be about, most likely first. A series names
/// its part by labels, and `id` means an instance on one series and a router on another, so each is
/// a candidate for a row to confirm. A series that names none of these is about a whole region,
/// and the metric it came from says which service's API that is.
pub fn part_of_series(
    labels: Option<&Map<String, Value>>,
    metric_names: &[String],
) -> Vec<SeriesPart> {
    let region =
        read_label(labels, "openstack.region.name").unwrap_or_else(|| "default".to_string());
    let service = read_label(labels, "service");
    let host = read_label(labels, "hostname");
    let mut parts = Vec::new();
    let mut part =
        |kind: &'static str, external_id: String| parts.push(SeriesPart { kind, external_id });

    if let (Some(service), Some(host)) = (&service, &host) {
        for family in [
            "compute",
            "network",
            "volume",
            "orchestration",
            "container-infra",
        ] {
            part("Service", format!("{region}/{family}/{host}/{service}"));
        }
    }
    if let Some(host) = &host {
        part("Hypervisor", format!("{region}/{host}"));
    }
    if let Some(hypervisor) = read_label(labels, "hypervisor_hostname") {
        if host.is_none() {
            part("Hypervisor", format!("{region}/{hypervisor}"));
        }
    }
    if let Some(router) = read_label(labels, "router_id") {
        part("Router", router);
    }
    let id = read_label(labels, "uuid")
        .or_else(|| read_label(labels, "id"))
        .or_else(|| read_label(labels, INSTANCE_ID_ATTRIBUTE));
    if let Some(id) = id {
        for kind in ["Router", "Instance", "Volume", "Stack", "ContainerCluster"] {
            part(kind, id.clone());
        }
    }
    // Cinder writes a pool as host@backend#pool, and nothing else takes that shape.
    if let Some(name) = read_label(labels, "name").filter(|name| name.contains('@')) {
        part("StoragePool", format!("{region}/{name}"));
    }
    // Only a monitor of nothing but those APIs: one that also reads instances in ERROR per region
    // is about those instances, and must not say it takes the whole region with it.
    let apis: Vec<Option<&str>> = metric_names
        .iter()
        .map(|name| api_up_service(name))
        .collect();
    if parts.is_empty() && !apis.is_empty() && apis.iter().all(Option::is_some) {
        for api in apis.into_iter().flatten() {
            parts.push(SeriesPart {
                kind: "Api",
                external_id: format!("{region}/{api}"),
            });
        }
    }
    parts
}

/// `value?.[name]` of what a step holds, which is not schema-checked.
fn child<'a>(value: Option<&'a Value>, name: &str) -> Option<&'a Value> {
    value
        .and_then(Value::as_object)
        .and_then(|object| object.get(name))
}

/// `getOpenStackQueryFiltersOfMonitor`: what an OpenStack monitor's queries filter on, from its
/// steps, each step read for what it holds rather than trusted to hold it. A template's anchor says
/// nothing about what the monitor is about, and is left out.
fn query_filters_of_monitor(monitor_steps: Option<&Value>) -> Vec<&Value> {
    let mut filters = Vec::new();
    let steps = child(child(monitor_steps, "data"), "monitorStepsInstanceArray");
    for step in steps.and_then(Value::as_array).into_iter().flatten() {
        let queries = child(
            child(
                child(child(Some(step), "data"), "openstackMonitor"),
                "metricViewConfig",
            ),
            "queryConfigs",
        );
        for query in queries.and_then(Value::as_array).into_iter().flatten() {
            let alias = child(child(Some(query), "metricAliasData"), "metricVariable");
            if alias.and_then(Value::as_str) == Some(ANCHOR_METRIC_ALIAS) {
                continue;
            }
            // `filterData && typeof filterData === "object"`: a list is one too.
            if let Some(filter) = child(child(Some(query), "metricQueryData"), "filterData")
                .filter(|filter| filter.is_object() || filter.is_array())
            {
                filters.push(filter);
            }
        }
    }
    filters
}

/// `getOpenStackMetricNamesOfMonitor`: the series an OpenStack monitor reads, from its steps.
pub fn metric_names_of_monitor(monitor_steps: Option<&Value>) -> Vec<String> {
    query_filters_of_monitor(monitor_steps)
        .into_iter()
        .filter_map(|filter| child(Some(filter), "metricName").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

/// `isOpenStackMonitorOfDisabledWorkers`: whether all a monitor asks is which workers are disabled.
/// Nothing a project already runs stops for that: only new work stops landing there.
pub fn is_monitor_of_disabled_workers(monitor_steps: Option<&Value>) -> bool {
    let filters = query_filters_of_monitor(monitor_steps);
    !filters.is_empty()
        && filters.iter().all(|filter| {
            child(child(Some(filter), "attributes"), "adminState").and_then(Value::as_str)
                == Some("disabled")
        })
}

/// `getOpenStackProjectOfSeries`: the project a series names for itself, which needs no radius to
/// find.
pub fn project_of_series(labels: Option<&Map<String, Value>>) -> Option<String> {
    read_label(labels, "tenant_id").or_else(|| read_label(labels, "project_id"))
}

/// `isOpenStackCheckMonitor`: a check's series name a region and no part of it.
pub fn is_check_monitor(metric_names: &[String]) -> bool {
    metric_names
        .iter()
        .any(|name| name.starts_with("openstack_check_"))
}
