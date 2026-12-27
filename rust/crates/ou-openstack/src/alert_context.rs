//! WHICH PART OF AN OPENSTACK CLOUD A MONITOR'S SERIES IS ABOUT, AND WHAT IT SAYS IN AN ALERT
//! (the pure part of Node's `Common/Server/Utils/OpenStack/OpenStackAlertContext.ts`).
//!
//! A monitor's series says which part crossed the line: a nova-compute by its binary and host, a
//! router by its ID. Each part it may be about is a candidate for a row to confirm, most likely
//! first; the server reads the rows, and [`alert_context_to_markdown`] writes what the alert or
//! incident adds under [`OPENSTACK_REACH_HEADING`].

use crate::blast_radius::{
    describe_blast_radius, describe_holdings, is_blast_radius_empty, BlastRadius,
    BLAST_RADIUS_PROJECT_LIMIT, OPENSTACK_REACH_HEADING,
};
use crate::check_findings::{check_findings_to_markdown, CheckFindings};
use crate::control_plane::{describe_probable_cause, ProbableCause};
use crate::instance_metrics::BusyInstance;
use crate::links::{
    describe_reach_across_products, is_reach_across_products_empty, ReachAcrossProducts,
};
use ou_kubernetes::js_builtins::number_to_string;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// How many instances on a hypervisor an alert names before ", and N more"
/// (`INSTANCES_NAMED_IN_AN_ALERT`).
const INSTANCES_NAMED_IN_AN_ALERT: usize = 20;

/// How many Kubernetes nodes an alert names (`KUBERNETES_NODES_NAMED_IN_AN_ALERT`).
const KUBERNETES_NODES_NAMED_IN_AN_ALERT: usize = 10;

/// Valid `OpenStackServiceType` values (`OpenStackResourceKind.ts`).
const OPENSTACK_SERVICE_TYPES: [&str; 16] = [
    "identity",
    "compute",
    "placement",
    "network",
    "volume",
    "image",
    "orchestration",
    "container-infra",
    "rating",
    "baremetal",
    "sharev2",
    "load-balancer",
    "database",
    "key-manager",
    "object-store",
    "gnocchi",
];
// `dns` is also a valid OpenStackServiceType (17 total).
fn is_openstack_service_type(name: &str) -> bool {
    name == "dns" || OPENSTACK_SERVICE_TYPES.contains(&name)
}

/// When what failed is a whole region's API rather than one part (`OpenStackRegionWide`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegionWide {
    /// Region name, or `None` when unnamed.
    pub region_name: Option<String>,
    /// OpenStack service type (`compute`, `identity`, `network`, ...).
    pub service: String,
    /// True for Keystone (`identity`), which is global across the whole cloud.
    pub is_whole_cloud: bool,
}

impl RegionWide {
    /// What people call the service of the API that failed (`OPENSTACK_SERVICE_TITLES`).
    pub fn service_title(&self) -> &str {
        match self.service.as_str() {
            "identity" => "Identity (Keystone)",
            "compute" => "Compute (Nova)",
            "placement" => "Placement",
            "network" => "Networking (Neutron)",
            "volume" => "Block Storage (Cinder)",
            "image" => "Images (Glance)",
            "orchestration" => "Orchestration (Heat)",
            "container-infra" => "Kubernetes Clusters (Magnum)",
            "rating" => "Rating (CloudKitty)",
            "baremetal" => "Bare Metal (Ironic)",
            "sharev2" => "Shared File Systems (Manila)",
            "load-balancer" => "Load Balancers (Octavia)",
            "database" => "Databases (Trove)",
            "key-manager" => "Key Manager (Barbican)",
            "object-store" => "Object Storage (Swift)",
            "gnocchi" => "Metrics (Gnocchi)",
            "dns" => "DNS (Designate)",
            other => other,
        }
    }
}

/// `getOpenStackRegionWide`: returns `Some` when the part is an `Api` row whose name is a known
/// `OpenStackServiceType`.
pub fn region_wide_of_part(
    kind: Option<&str>,
    name: Option<&str>,
    region_name: Option<&str>,
) -> Option<RegionWide> {
    if kind != Some("Api") {
        return None;
    }
    let service = name.filter(|n| !n.is_empty() && is_openstack_service_type(n))?;
    Some(RegionWide {
        region_name: region_name.filter(|r| !r.is_empty()).map(str::to_string),
        service: service.to_string(),
        is_whole_cloud: service == "identity",
    })
}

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

/// The services whose workers the inventory has rows of.
const WORKER_FAMILIES: [&str; 8] = [
    "compute",
    "network",
    "volume",
    "orchestration",
    "container-infra",
    "baremetal",
    "sharev2",
    "dns",
];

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
        for family in WORKER_FAMILIES {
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

/// Unwraps a Node `MonitorSteps` / `MonitorStep` JSON container across all stored shapes:
/// Node in-memory (`{ "data": { ... } }`), Postgres JSONB (`{ "_type": "...", "value": { ... } }`),
/// or bare object (`{ "monitorStepsInstanceArray": [...] }`).
fn step_container(value: Option<&Value>) -> Option<&Value> {
    child(value, "data")
        .or_else(|| child(value, "value"))
        .or(value)
}

/// `getOpenStackQueryFiltersOfMonitor`: what an OpenStack monitor's queries filter on, from its
/// steps, each step read for what it holds rather than trusted to hold it. A template's anchor says
/// nothing about what the monitor is about, and is left out.
fn query_filters_of_monitor(monitor_steps: Option<&Value>) -> Vec<&Value> {
    let mut filters = Vec::new();
    let steps = child(step_container(monitor_steps), "monitorStepsInstanceArray");
    for step in steps.and_then(Value::as_array).into_iter().flatten() {
        let queries = child(
            child(
                child(step_container(Some(step)), "openstackMonitor"),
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

/// Pure input for [`alert_context_to_markdown`] (`OpenStackAlertContextResult`).
#[derive(Debug, Clone, Default)]
pub struct AlertContextMarkdown<'a> {
    /// Blast radius of the part, if any.
    pub radius: Option<&'a BlastRadius>,
    /// Project ID named by the series or part.
    pub project_id: Option<&'a str>,
    /// Display name of that project, when known.
    pub project_name: Option<&'a str>,
    /// Domain ID of that project, when known.
    pub domain_id: Option<&'a str>,
    /// Resource kind of the failed part (`Hypervisor`, `Service`, `ContainerCluster`, ...).
    pub part_kind: Option<&'a str>,
    /// Set when the part is a whole region's API.
    pub region_wide: Option<&'a RegionWide>,
    /// Busiest instances on a hypervisor load alert.
    pub busiest_instances: &'a [BusyInstance],
    /// Check findings on an `openstack_check_*` monitor.
    pub check_findings: Option<&'a CheckFindings>,
    /// Control-plane dependencies currently down that probably caused the failure.
    pub probable_causes: &'a [ProbableCause],
}

fn push_reach_across_products_sections(
    sections: &mut Vec<MarkdownText>,
    reach: &ReachAcrossProducts,
) {
    if let Some(instances) = reach.instances.as_deref().filter(|list| !list.is_empty()) {
        let shown = &instances[..instances.len().min(INSTANCES_NAMED_IN_AN_ALERT)];
        let more = reach
            .instance_count
            .unwrap_or(0)
            .saturating_sub(shown.len());
        let name_args: Vec<MarkdownArg<'_>> = shown
            .iter()
            .map(|instance| {
                let label = instance
                    .name
                    .as_deref()
                    .filter(|n| !n.is_empty())
                    .unwrap_or(&instance.id);
                MarkdownArg::Text(label)
            })
            .collect();
        let joined = FeedMarkdown::join(&name_args, ", ");
        let line = if more > 0 {
            let more_text = number_to_string(more as f64);
            FeedMarkdown::builder()
                .lit("**Instances:** ")
                .markdown(&joined)
                .lit(", and ")
                .text(&more_text)
                .lit(" more.")
                .build()
        } else {
            FeedMarkdown::builder()
                .lit("**Instances:** ")
                .markdown(&joined)
                .lit(".")
                .build()
        };
        sections.push(line);
    }

    if !is_reach_across_products_empty(reach) {
        let mut lines: Vec<MarkdownText> = Vec::new();
        for host in &reach.hosts {
            if host.is_hypervisor {
                lines.push(
                    FeedMarkdown::builder()
                        .lit("Host ")
                        .text(&host.name)
                        .lit(": this machine")
                        .build(),
                );
            } else {
                lines.push(
                    FeedMarkdown::builder()
                        .lit("Host ")
                        .text(&host.name)
                        .build(),
                );
            }
        }
        for cluster in &reach.kubernetes_clusters {
            let count_str = number_to_string(cluster.node_count as f64);
            let noun = if cluster.node_count == 1 {
                "node"
            } else {
                "nodes"
            };
            lines.push(
                FeedMarkdown::builder()
                    .lit("Kubernetes cluster ")
                    .text(&cluster.name)
                    .lit(": ")
                    .text(&count_str)
                    .lit(" ")
                    .lit(noun)
                    .build(),
            );
        }
        for node in reach
            .kubernetes_nodes
            .iter()
            .take(KUBERNETES_NODES_NAMED_IN_AN_ALERT)
        {
            lines.push(
                FeedMarkdown::builder()
                    .lit("Kubernetes node ")
                    .text(&node.node_name)
                    .lit(" in ")
                    .text(&node.cluster_name)
                    .build(),
            );
        }
        for service in &reach.services {
            lines.push(
                FeedMarkdown::builder()
                    .lit("Service ")
                    .text(&service.name)
                    .build(),
            );
        }
        let beyond = describe_reach_across_products(reach);
        sections.push(
            FeedMarkdown::builder()
                .lit("**Beyond the cloud:** ")
                .text(&beyond)
                .lit(".")
                .build(),
        );
        if !lines.is_empty() {
            let args: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
            sections.push(FeedMarkdown::bullet_list(&args, None));
        }
    }
}

fn push_blast_radius_sections(
    sections: &mut Vec<MarkdownText>,
    radius: &BlastRadius,
    region_wide: Option<&RegionWide>,
    part_kind: Option<&str>,
) {
    if radius.is_known && !is_blast_radius_empty(radius) {
        let mut project_lines: Vec<MarkdownText> = radius
            .projects
            .iter()
            .map(|project| {
                let label = project
                    .name
                    .as_deref()
                    .filter(|name| !name.is_empty())
                    .unwrap_or(&project.project_id);
                let counts = describe_holdings(&project.holdings);
                let project_code = FeedMarkdown::code(&project.project_id);
                if let Some(domain_id) = project.domain_id.as_deref().filter(|d| !d.is_empty()) {
                    let domain_code = FeedMarkdown::code(domain_id);
                    FeedMarkdown::builder()
                        .text(label)
                        .lit(": ")
                        .text(&counts)
                        .lit(" (OpenStack project ")
                        .markdown(&project_code)
                        .lit(", OpenStack domain ")
                        .markdown(&domain_code)
                        .lit(")")
                        .build()
                } else {
                    FeedMarkdown::builder()
                        .text(label)
                        .lit(": ")
                        .text(&counts)
                        .lit(" (OpenStack project ")
                        .markdown(&project_code)
                        .lit(")")
                        .build()
                }
            })
            .collect();

        if radius.project_count > radius.projects.len() as f64 {
            let remaining = number_to_string(radius.project_count - radius.projects.len() as f64);
            let cap = number_to_string(BLAST_RADIUS_PROJECT_LIMIT as f64);
            project_lines.push(
                FeedMarkdown::builder()
                    .lit("and ")
                    .text(&remaining)
                    .lit(" more, past the ")
                    .text(&cap)
                    .lit(" named here")
                    .build(),
            );
        }

        let summary = describe_blast_radius(radius);
        let heading = match region_wide {
            Some(rw) if rw.is_whole_cloud => FeedMarkdown::builder()
                .lit("**What this affects across the whole cloud:** ")
                .text(&summary)
                .lit(".")
                .build(),
            Some(rw) if rw.region_name.as_deref().is_some_and(|r| !r.is_empty()) => {
                let region = rw.region_name.as_deref().unwrap_or("");
                FeedMarkdown::builder()
                    .lit("**What this affects across region ")
                    .text(region)
                    .lit(":** ")
                    .text(&summary)
                    .lit(".")
                    .build()
            }
            _ => FeedMarkdown::builder()
                .lit("**What this affects:** ")
                .text(&summary)
                .lit(".")
                .build(),
        };
        sections.push(heading);

        if !project_lines.is_empty() {
            let args: Vec<MarkdownArg<'_>> =
                project_lines.iter().map(MarkdownArg::Markdown).collect();
            sections.push(FeedMarkdown::bullet_list(&args, None));
        }
    }

    for owner in radius.belongs_to.as_deref().unwrap_or(&[]) {
        let name = owner
            .name
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or(&owner.external_id);
        let line = if owner.kind == "ContainerCluster" {
            FeedMarkdown::builder()
                .lit("**Part of Kubernetes cluster:** ")
                .text(name)
                .lit(". A failure here is a failure of that cluster, and openstack coe cluster show says which node group failed.")
                .build()
        } else if part_kind == Some("ContainerCluster") {
            FeedMarkdown::builder()
                .lit("**Built with Heat stack:** ")
                .text(name)
                .lit(". openstack stack failures list on it says what failed.")
                .build()
        } else {
            FeedMarkdown::builder()
                .lit("**Part of Heat stack:** ")
                .text(name)
                .lit(". What happens to this happens to that stack.")
                .build()
        };
        sections.push(line);
    }

    if let Some(clusters) = radius.magnum_clusters.as_deref().filter(|c| !c.is_empty()) {
        let names: String = clusters
            .iter()
            .map(|owner| {
                owner
                    .name
                    .as_deref()
                    .filter(|n| !n.is_empty())
                    .unwrap_or(&owner.external_id)
            })
            .collect::<Vec<_>>()
            .join(", ");
        sections.push(
            FeedMarkdown::builder()
                .lit("**Kubernetes clusters with a server on it:** ")
                .text(&names)
                .lit(".")
                .build(),
        );
    }

    if let Some(reach) = radius.across_products.as_ref() {
        push_reach_across_products_sections(sections, reach);
    }
}

fn push_busiest_instances_section(
    sections: &mut Vec<MarkdownText>,
    busiest_instances: &[BusyInstance],
) {
    if busiest_instances.is_empty() {
        return;
    }
    sections.push(
        FeedMarkdown::builder()
            .lit("**Using the most of it:**")
            .build(),
    );
    let lines: Vec<MarkdownText> = busiest_instances
        .iter()
        .map(|instance| {
            let label = instance
                .name
                .as_deref()
                .filter(|n| !n.is_empty())
                .unwrap_or(&instance.reading.instance_id);
            let cores = match instance.reading.cpu_cores {
                None => "no CPU reading".to_string(),
                Some(v) => format!("{v:.1} CPU threads"),
            };
            let waiting = match instance.reading.contention_percent {
                None => String::new(),
                Some(v) => format!(", waiting {}% of its time", number_to_string(v.round())),
            };
            let code = FeedMarkdown::code(&instance.reading.instance_id);
            FeedMarkdown::builder()
                .text(label)
                .lit(": ")
                .text(&cores)
                .text(&waiting)
                .lit(" (OpenStack instance ")
                .markdown(&code)
                .lit(")")
                .build()
        })
        .collect();
    let args: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    sections.push(FeedMarkdown::bullet_list(&args, None));
}

/// `OpenStackAlertContext.toMarkdown`: safe Markdown lines for an alert/incident description or a
/// scheduled maintenance feed item. Returns `""` when there is nothing to say.
pub fn alert_context_to_markdown(context: &AlertContextMarkdown<'_>) -> String {
    let mut sections: Vec<MarkdownText> = Vec::new();

    if let Some(findings) = context.check_findings {
        sections.push(check_findings_to_markdown(findings));
    }

    // First, because it is what whoever this wakes needs before anything else here.
    if !context.probable_causes.is_empty() {
        sections.push(
            FeedMarkdown::builder()
                .lit("**Probably caused by:**")
                .build(),
        );
        let cause_lines: Vec<MarkdownText> = context
            .probable_causes
            .iter()
            .map(|cause| {
                let text = describe_probable_cause(cause);
                FeedMarkdown::builder().text(&text).build()
            })
            .collect();
        let args: Vec<MarkdownArg<'_>> = cause_lines.iter().map(MarkdownArg::Markdown).collect();
        sections.push(FeedMarkdown::bullet_list(&args, None));
    }

    if let Some(project_id) = context.project_id.filter(|id| !id.is_empty()) {
        let project_label = context
            .project_name
            .filter(|name| !name.is_empty())
            .unwrap_or(project_id);
        let project_code = FeedMarkdown::code(project_id);
        let line = if let Some(domain_id) = context.domain_id.filter(|d| !d.is_empty()) {
            let domain_code = FeedMarkdown::code(domain_id);
            FeedMarkdown::builder()
                .lit("**Project:** ")
                .text(project_label)
                .lit(" (OpenStack project ")
                .markdown(&project_code)
                .lit(", OpenStack domain ")
                .markdown(&domain_code)
                .lit(").")
                .build()
        } else {
            FeedMarkdown::builder()
                .lit("**Project:** ")
                .text(project_label)
                .lit(" (OpenStack project ")
                .markdown(&project_code)
                .lit(").")
                .build()
        };
        sections.push(line);
    }

    if let Some(radius) = context.radius {
        push_blast_radius_sections(
            &mut sections,
            radius,
            context.region_wide,
            context.part_kind,
        );
    }

    push_busiest_instances_section(&mut sections, context.busiest_instances);

    if sections.is_empty() {
        String::new()
    } else {
        let args: Vec<MarkdownArg<'_>> = sections.iter().map(MarkdownArg::Markdown).collect();
        FeedMarkdown::join(&args, "\n\n").into_string()
    }
}

/// Appends `alert_context_markdown` to `description` under `OPENSTACK_REACH_HEADING`
/// (`OpenStackAlertContext.describeSeries`).
pub fn append_alert_context_to_description(
    description: Option<&str>,
    alert_context_markdown: &str,
) -> Option<String> {
    if alert_context_markdown.is_empty() {
        return description.map(str::to_string);
    }
    match description.filter(|d| !d.is_empty()) {
        Some(existing) => Some(format!(
            "{existing}\n\n{OPENSTACK_REACH_HEADING}\n\n{alert_context_markdown}"
        )),
        None => Some(format!(
            "{OPENSTACK_REACH_HEADING}\n\n{alert_context_markdown}"
        )),
    }
}

/// Feed item Markdown written when a scheduled maintenance event is created on OpenStack hosts
/// or availability zones (`OpenStackMaintenanceReach.nameInFeed`).
pub fn maintenance_reach_feed_markdown(radius: &BlastRadius) -> String {
    if is_blast_radius_empty(radius) {
        FeedMarkdown::builder()
            .lit(
                "**What this affects:** OpenStack holds nothing of any project on these parts now.",
            )
            .build()
            .into_string()
    } else {
        alert_context_to_markdown(&AlertContextMarkdown {
            radius: Some(radius),
            part_kind: Some("Hypervisor"),
            ..AlertContextMarkdown::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blast_radius::{BlastRadiusOwner, BlastRadiusProject, Holdings};
    use crate::control_plane::OpenStackDependency;
    use crate::instance_metrics::InstanceUsageReading;
    use crate::links::{
        LinkedHost, LinkedInstance, LinkedKubernetesCluster, LinkedKubernetesNode, LinkedService,
        ReachAcrossProducts,
    };

    fn sample_radius() -> BlastRadius {
        BlastRadius {
            holdings: Holdings {
                instance_count: 3.0,
                ..Holdings::default()
            },
            project_count: 2.0,
            projects: vec![
                BlastRadiusProject {
                    project_id: "f3a1c0d2e4b64f7c8a9d0e1f2a3b4c5d".to_string(),
                    name: Some("ou-payments".to_string()),
                    domain_id: Some("default".to_string()),
                    holdings: Holdings {
                        instance_count: 2.0,
                        ..Holdings::default()
                    },
                },
                BlastRadiusProject {
                    project_id: "9bc2d1e0f4a64b3c8d7e6f5a4b3c2d1e".to_string(),
                    name: Some("ou-research".to_string()),
                    domain_id: None,
                    holdings: Holdings {
                        instance_count: 1.0,
                        ..Holdings::default()
                    },
                },
            ],
            every_project: None,
            is_known: true,
            across_products: None,
            belongs_to: None,
            magnum_clusters: None,
            amphorae: None,
            load_balancers: None,
        }
    }

    #[test]
    fn to_markdown_renders_all_sections_and_escapes_untrusted_names() {
        let mut r = sample_radius();
        r.belongs_to = Some(vec![BlastRadiusOwner {
            kind: "Stack".to_string(),
            external_id: "stk-1".to_string(),
            name: Some("app-stack".to_string()),
            status: None,
        }]);
        r.magnum_clusters = Some(vec![BlastRadiusOwner {
            kind: "ContainerCluster".to_string(),
            external_id: "cl-1".to_string(),
            name: Some("k8s-prod".to_string()),
            status: None,
        }]);
        r.across_products = Some(ReachAcrossProducts {
            instance_count: Some(2),
            instances: Some(vec![
                LinkedInstance {
                    id: "i-1".to_string(),
                    name: Some("web-1".to_string()),
                },
                LinkedInstance {
                    id: "i-2".to_string(),
                    name: Some("web-2".to_string()),
                },
            ]),
            host_count: 1,
            hosts: vec![LinkedHost {
                id: "h-1".to_string(),
                name: "compute-01".to_string(),
                is_hypervisor: true,
            }],
            kubernetes_node_count: 1,
            kubernetes_nodes: vec![LinkedKubernetesNode {
                cluster_id: "kc-1".to_string(),
                cluster_name: "prod-k8s".to_string(),
                node_name: "worker-0".to_string(),
                instance_id: "i-1".to_string(),
            }],
            kubernetes_clusters: vec![LinkedKubernetesCluster {
                id: "kc-1".to_string(),
                name: "prod-k8s".to_string(),
                node_count: 1,
            }],
            service_count: 1,
            services: vec![LinkedService {
                id: "s-1".to_string(),
                name: "checkout".to_string(),
            }],
        });

        let causes = vec![ProbableCause {
            dependency: OpenStackDependency::RabbitMq,
            region_name: Some("RegionOne".to_string()),
            host: None,
        }];
        let busiest = vec![BusyInstance {
            reading: InstanceUsageReading {
                instance_id: "i-1".to_string(),
                cpu_cores: Some(3.5),
                cpu_percent: Some(88.0),
                contention_percent: Some(12.4),
                memory_resident_bytes: None,
            },
            name: Some("web-1".to_string()),
        }];

        let md = alert_context_to_markdown(&AlertContextMarkdown {
            radius: Some(&r),
            project_id: Some("p-1"),
            project_name: Some("[click](http://evil.example) **now**"),
            domain_id: Some("default"),
            part_kind: Some("Hypervisor"),
            region_wide: None,
            busiest_instances: &busiest,
            check_findings: None,
            probable_causes: &causes,
        });

        assert!(md.contains("**Probably caused by:**"), "{md}");
        assert!(md.contains("RabbitMQ is down in RegionOne."), "{md}");
        assert!(md.contains("**Project:**"), "{md}");
        assert!(!md.contains("[click](http://evil.example)"), "{md}");
        assert!(!md.contains("**now**"), "{md}");
        assert!(
            md.contains("**What this affects:** 3 instances in 2 projects."),
            "{md}"
        );
        assert!(
            md.contains(
                "OpenStack project `f3a1c0d2e4b64f7c8a9d0e1f2a3b4c5d`, OpenStack domain `default`"
            ),
            "{md}"
        );
        assert!(md.contains("**Part of Heat stack:** app-stack."), "{md}");
        assert!(
            md.contains("**Kubernetes clusters with a server on it:** k8s-prod."),
            "{md}"
        );
        assert!(md.contains("**Instances:** web-1, web-2."), "{md}");
        assert!(
            md.contains("**Beyond the cloud:** 1 host, 1 Kubernetes node in 1 cluster, 1 service."),
            "{md}"
        );
        assert!(md.contains("- Host compute-01: this machine"), "{md}");
        assert!(md.contains("- Kubernetes cluster prod-k8s: 1 node"), "{md}");
        assert!(
            md.contains("- Kubernetes node worker-0 in prod-k8s"),
            "{md}"
        );
        assert!(md.contains("- Service checkout"), "{md}");
        assert!(md.contains("**Using the most of it:**"), "{md}");
        assert!(
            md.contains(
                "- web-1: 3.5 CPU threads, waiting 12% of its time (OpenStack instance `i-1`)"
            ),
            "{md}"
        );
    }

    /// A worker often shares its machine with a hypervisor: its alert is about the worker.
    #[test]
    fn a_worker_of_every_service_comes_before_the_hypervisor_of_its_host() {
        for (family, worker) in [
            ("compute", "nova-compute"),
            ("network", "neutron-l3-agent"),
            ("volume", "cinder-volume"),
            ("orchestration", "heat-engine"),
            ("container-infra", "magnum-conductor"),
            ("baremetal", "ironic-conductor"),
            ("sharev2", "manila-share"),
            ("dns", "designate-worker"),
        ] {
            let labels = serde_json::json!({
                "openstack.region.name": "RegionOne",
                "hostname": "compute-01",
                "service": worker,
            });
            let parts = part_of_series(labels.as_object(), &[]);
            let place_of = |kind: &str, id: &str| {
                let mut parts = parts.iter();
                parts.position(|part| part.kind == kind && part.external_id == id)
            };
            let own = place_of(
                "Service",
                &format!("RegionOne/{family}/compute-01/{worker}"),
            );
            let host = place_of("Hypervisor", "RegionOne/compute-01");
            assert!(own.is_some() && own < host, "{family}: {parts:?}");
        }
    }

    #[test]
    fn region_wide_and_maintenance_empty_match_node() {
        let r = sample_radius();
        let region = region_wide_of_part(Some("Api"), Some("compute"), Some("RegionTwo"));
        assert_eq!(
            region,
            Some(RegionWide {
                region_name: Some("RegionTwo".to_string()),
                service: "compute".to_string(),
                is_whole_cloud: false,
            })
        );
        let md = alert_context_to_markdown(&AlertContextMarkdown {
            radius: Some(&r),
            region_wide: region.as_ref(),
            ..AlertContextMarkdown::default()
        });
        assert!(
            md.contains(
                "**What this affects across region RegionTwo:** 3 instances in 2 projects."
            ),
            "{md}"
        );

        let whole = region_wide_of_part(Some("Api"), Some("identity"), Some("RegionTwo"));
        let md_whole = alert_context_to_markdown(&AlertContextMarkdown {
            radius: Some(&r),
            region_wide: whole.as_ref(),
            ..AlertContextMarkdown::default()
        });
        assert!(
            md_whole.contains(
                "**What this affects across the whole cloud:** 3 instances in 2 projects."
            ),
            "{md_whole}"
        );

        assert_eq!(
            maintenance_reach_feed_markdown(&BlastRadius::empty(true)),
            "**What this affects:** OpenStack holds nothing of any project on these parts now."
        );
    }

    #[test]
    fn metric_names_reads_postgres_value_wrapped_monitor_steps() {
        let steps = serde_json::json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [{
                    "_type": "MonitorStep",
                    "value": {
                        "openstackMonitor": {
                            "metricViewConfig": {
                                "queryConfigs": [
                                    {
                                        "metricAliasData": { "metricVariable": "a" },
                                        "metricQueryData": {
                                            "filterData": { "metricName": "openstack_nova_up" }
                                        }
                                    },
                                    {
                                        "metricAliasData": { "metricVariable": ANCHOR_METRIC_ALIAS },
                                        "metricQueryData": {
                                            "filterData": { "metricName": "openstack_identity_up" }
                                        }
                                    }
                                ]
                            }
                        }
                    }
                }]
            }
        });
        assert_eq!(
            metric_names_of_monitor(Some(&steps)),
            vec!["openstack_nova_up".to_string()]
        );
    }

    #[test]
    fn alert_context_markdown_covers_more_instances_projects_owners_findings_and_description() {
        assert!(is_check_monitor(&[
            "openstack_check_api_success".to_string()
        ]));
        assert!(!is_check_monitor(&["openstack_nova_up".to_string()]));
        assert_eq!(
            append_alert_context_to_description(Some("Base"), ""),
            Some("Base".to_string())
        );
        assert_eq!(
            append_alert_context_to_description(None, "**Project:** p1"),
            Some(format!("{OPENSTACK_REACH_HEADING}\n\n**Project:** p1"))
        );
        assert_eq!(
            append_alert_context_to_description(Some("Base"), "**Project:** p1"),
            Some(format!(
                "Base\n\n{OPENSTACK_REACH_HEADING}\n\n**Project:** p1"
            ))
        );
        assert_eq!(
            alert_context_to_markdown(&AlertContextMarkdown::default()),
            ""
        );

        let mut radius = sample_radius();
        radius.project_count = 30.0;
        radius.belongs_to = Some(vec![
            BlastRadiusOwner {
                kind: "ContainerCluster".to_string(),
                external_id: "k8s-ext".to_string(),
                name: Some("prod-k8s".to_string()),
                status: None,
            },
            BlastRadiusOwner {
                kind: "Stack".to_string(),
                external_id: "stack-ext".to_string(),
                name: Some("app-stack".to_string()),
                status: None,
            },
        ]);
        radius.across_products = Some(ReachAcrossProducts {
            instances: Some(vec![LinkedInstance {
                id: "inst-1".to_string(),
                name: Some("web-1".to_string()),
            }]),
            instance_count: Some(5),
            hosts: vec![LinkedHost {
                id: "h-1".to_string(),
                name: "vm-host-1".to_string(),
                is_hypervisor: false,
            }],
            host_count: 1,
            kubernetes_clusters: vec![LinkedKubernetesCluster {
                id: "c-1".to_string(),
                name: "k8s-one".to_string(),
                node_count: 2,
            }],
            kubernetes_nodes: vec![LinkedKubernetesNode {
                cluster_id: "c-1".to_string(),
                cluster_name: "k8s-one".to_string(),
                node_name: "node-a".to_string(),
                instance_id: "inst-1".to_string(),
            }],
            kubernetes_node_count: 2,
            services: vec![LinkedService {
                id: "s-1".to_string(),
                name: "billing".to_string(),
            }],
            service_count: 1,
        });

        let findings = CheckFindings {
            lines: vec![crate::check_findings::CheckFaultFinding {
                title: "Keystone issues a token".to_string(),
                fault: None,
            }],
            finished_at: None,
            trace_id: None,
            region_name: Some("RegionOne".to_string()),
        };
        let busiest = vec![BusyInstance {
            name: None,
            reading: InstanceUsageReading {
                instance_id: "inst-2".to_string(),
                cpu_cores: None,
                cpu_percent: None,
                contention_percent: None,
                memory_resident_bytes: None,
            },
        }];

        let md = alert_context_to_markdown(&AlertContextMarkdown {
            radius: Some(&radius),
            project_id: Some("proj-9"),
            project_name: None,
            domain_id: None,
            part_kind: Some("ContainerCluster"),
            region_wide: None,
            busiest_instances: &busiest,
            check_findings: Some(&findings),
            probable_causes: &[],
        });
        assert!(md.contains("**What the check met in RegionOne:**"), "{md}");
        assert!(
            md.contains("**Project:** proj-9 (OpenStack project `proj-9`)."),
            "{md}"
        );
        assert!(md.contains("and 28 more, past the 50 named here"), "{md}");
        assert!(
            md.contains("**Part of Kubernetes cluster:** prod-k8s."),
            "{md}"
        );
        assert!(md.contains("**Built with Heat stack:** app-stack."), "{md}");
        assert!(md.contains("**Instances:** web-1, and 4 more."), "{md}");
        assert!(md.contains("Host vm-host-1"), "{md}");
        assert!(md.contains("2 nodes"), "{md}");
        assert!(md.contains("no CPU reading"), "{md}");

        let maint_md = maintenance_reach_feed_markdown(&radius);
        assert!(
            maint_md.contains("**Part of Heat stack:** app-stack."),
            "{maint_md}"
        );
    }

    #[test]
    fn region_wide_service_title_maps_all_known_services_and_passes_through_unknown() {
        for (service, expected) in [
            ("identity", "Identity (Keystone)"),
            ("compute", "Compute (Nova)"),
            ("placement", "Placement"),
            ("network", "Networking (Neutron)"),
            ("volume", "Block Storage (Cinder)"),
            ("image", "Images (Glance)"),
            ("orchestration", "Orchestration (Heat)"),
            ("container-infra", "Kubernetes Clusters (Magnum)"),
            ("rating", "Rating (CloudKitty)"),
            ("baremetal", "Bare Metal (Ironic)"),
            ("sharev2", "Shared File Systems (Manila)"),
            ("load-balancer", "Load Balancers (Octavia)"),
            ("database", "Databases (Trove)"),
            ("key-manager", "Key Manager (Barbican)"),
            ("object-store", "Object Storage (Swift)"),
            ("gnocchi", "Metrics (Gnocchi)"),
            ("dns", "DNS (Designate)"),
            ("custom-service", "custom-service"),
        ] {
            let rw = RegionWide {
                region_name: Some("RegionOne".to_string()),
                service: service.to_string(),
                is_whole_cloud: service == "identity",
            };
            assert_eq!(rw.service_title(), expected, "service={service}");
        }
    }
}
