//! Connection-test access check: probes every OpenStack service read, detects silent
//! own-project scoping on Neutron/Cinder, checks project holdings, and classifies the
//! credential's access level (`OpenStackAccessCheck.ts` at `9d77202ce4e`).

use crate::openstack::client::{
    OpenStackGetOptions, OpenStackQuery, OpenStackQueryValue, OpenStackServiceClient,
};
use crate::openstack::keystone::{
    find_openstack_endpoint, to_openstack_service_base_url, OpenStackCatalogService,
};
use crate::openstack::transport::{
    classify_openstack_error, OpenStackApiErrorKind, OpenStackTransportError,
};
use crate::openstack::types::{
    get_catalog_url_refusal, OpenStackAccessRead, OpenStackServiceType, SERVICES_IN_ORDER,
};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessTells {
    Infrastructure,
    Projects,
    AdminOnly,
}

#[derive(Debug, Clone)]
pub struct OpenStackAccessReadDef {
    pub service: OpenStackServiceType,
    pub read: &'static str,
    pub path: &'static str,
    pub query: OpenStackQuery,
    pub key: &'static str,
    pub is_bare_list: bool,
    pub project_field: &'static str,
    pub goes_without: &'static str,
    pub fix: String,
    pub tells: Option<AccessTells>,
}

const USE_FULL_VIEW: &str = "use a full-view credential (see \"Full view\" in the docs)";
const OPENSTACK_REFUSED_ENDPOINT_FIX: &str =
    "Turn on TLS for this API, pick another endpoint interface, or use the OpenStack agent for this cloud.";

fn policy_fix(file: &str, line: &str) -> String {
    format!(
        "To read it: {USE_FULL_VIEW}, or give this account the oneuptime_monitoring role and add this to {file}'s policy file on every controller: {line}"
    )
}

fn in_code_fix(service: &str) -> String {
    format!(
        "{service} scopes this list to the credential's own project in its code, so no policy line opens it. To read every project: {USE_FULL_VIEW}, or give this account a role on each project you want seen."
    )
}

fn cinder_admin_only_fix() -> String {
    format!(
        "Cinder's own code asks for an admin here, after policy has already passed, so no policy line opens it. To read it: {USE_FULL_VIEW}."
    )
}

fn full_view_fix(prefix: &str) -> String {
    format!("{prefix}: {USE_FULL_VIEW}.")
}

fn q_str(k: &str, v: &str) -> (String, OpenStackQueryValue) {
    (k.to_string(), OpenStackQueryValue::str(v))
}

fn q_list(k: &str, vals: &[&str]) -> (String, OpenStackQueryValue) {
    (
        k.to_string(),
        OpenStackQueryValue::list(vals.iter().map(|s| (*s).to_string()).collect()),
    )
}

/// All 36 access reads checked during a connection test (`OPENSTACK_ACCESS_READS`).
pub fn openstack_access_reads() -> Vec<OpenStackAccessReadDef> {
    let mut reads = core_openstack_access_reads();
    reads.extend(extended_openstack_access_reads());
    reads
}

fn core_openstack_access_reads() -> Vec<OpenStackAccessReadDef> {
    vec![
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Identity,
            read: "projects",
            path: "/projects",
            query: Vec::new(),
            key: "projects",
            is_bare_list: false,
            project_field: "-",
            goes_without: "the Projects page, and project names on instances, volumes and networks.",
            fix: policy_fix(
                "keystone",
                "\"identity:list_projects\": \"rule:admin_required or role:oneuptime_monitoring\"",
            ),
            tells: None,
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Identity,
            read: "domains",
            path: "/domains",
            query: Vec::new(),
            key: "domains",
            is_bare_list: false,
            project_field: "-",
            goes_without: "domains on the Projects page.",
            fix: policy_fix(
                "keystone",
                "\"identity:list_domains\": \"rule:admin_required or role:oneuptime_monitoring\"",
            ),
            tells: None,
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Identity,
            read: "regions",
            path: "/regions",
            query: Vec::new(),
            key: "regions",
            is_bare_list: false,
            project_field: "-",
            goes_without: "region names.",
            fix: "Any credential may read this, so look at this application credential's access rules.".to_string(),
            tells: None,
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Compute,
            read: "servers, all projects",
            path: "/servers/detail",
            query: vec![q_str("all_tenants", "1"), q_str("limit", "100")],
            key: "servers",
            is_bare_list: false,
            project_field: "tenant_id",
            goes_without: "instances in other projects on the Instances page, instance counts per hypervisor and project, and the alerts on instances.",
            fix: policy_fix(
                "nova",
                "\"os_compute_api:servers:detail:get_all_tenants\": \"rule:context_is_admin or role:oneuptime_monitoring\"",
            ),
            tells: Some(AccessTells::Projects),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Compute,
            read: "services",
            path: "/os-services",
            query: Vec::new(),
            key: "services",
            is_bare_list: false,
            project_field: "-",
            goes_without: "Nova's services on the Services page and Needs attention, and the alerts on them.",
            fix: policy_fix(
                "nova",
                "\"os_compute_api:os-services:list\": \"rule:context_is_admin or role:oneuptime_monitoring\"",
            ),
            tells: Some(AccessTells::Infrastructure),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Compute,
            read: "hypervisors",
            path: "/os-hypervisors/detail",
            query: Vec::new(),
            key: "hypervisors",
            is_bare_list: false,
            project_field: "-",
            goes_without: "the Hypervisors page, capacity, and the alerts on hypervisors.",
            fix: policy_fix(
                "nova",
                "\"os_compute_api:os-hypervisors:list-detail\": \"rule:context_is_admin or role:oneuptime_monitoring\"",
            ),
            tells: Some(AccessTells::Infrastructure),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Compute,
            read: "aggregates",
            path: "/os-aggregates",
            query: Vec::new(),
            key: "aggregates",
            is_bare_list: false,
            project_field: "-",
            goes_without: "host aggregates on the Hypervisors page.",
            fix: policy_fix(
                "nova",
                "\"os_compute_api:os-aggregates:index\": \"rule:context_is_admin or role:oneuptime_monitoring\"",
            ),
            tells: None,
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Compute,
            read: "flavors",
            path: "/flavors/detail",
            query: vec![q_str("is_public", "None"), q_str("limit", "100")],
            key: "flavors",
            is_bare_list: false,
            project_field: "-",
            goes_without: "flavors, and how many more of one fit.",
            fix: "Any credential may read this, so look at this application credential's access rules.".to_string(),
            tells: None,
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Placement,
            read: "resource providers",
            path: "/resource_providers",
            query: Vec::new(),
            key: "resource_providers",
            is_bare_list: false,
            project_field: "-",
            goes_without: "how full the cloud really is, on the capacity pages and their alerts.",
            fix: policy_fix(
                "placement",
                "\"placement:resource_providers:list\": \"rule:admin_api or role:oneuptime_monitoring\"",
            ),
            tells: Some(AccessTells::Infrastructure),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Network,
            read: "agents",
            path: "/agents",
            query: Vec::new(),
            key: "agents",
            is_bare_list: false,
            project_field: "*",
            goes_without: "network agents on the Services page and Needs attention, and the alerts on them.",
            fix: policy_fix(
                "neutron",
                "\"get_agent\": \"role:admin or role:oneuptime_monitoring\"",
            ),
            tells: Some(AccessTells::Infrastructure),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Network,
            read: "networks",
            path: "/networks",
            query: vec![
                q_str("limit", "100"),
                q_list("fields", &["project_id", "shared", "router:external"]),
            ],
            key: "networks",
            is_bare_list: false,
            project_field: "project_id",
            goes_without: "networks in other projects on the Networks page.",
            fix: in_code_fix("Neutron"),
            tells: Some(AccessTells::Projects),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Network,
            read: "subnets",
            path: "/subnets",
            query: vec![q_str("limit", "100"), q_list("fields", &["project_id"])],
            key: "subnets",
            is_bare_list: false,
            project_field: "project_id",
            goes_without: "subnets in other projects on the Networks page.",
            fix: in_code_fix("Neutron"),
            tells: None,
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Network,
            read: "routers",
            path: "/routers",
            query: vec![q_str("limit", "100"), q_list("fields", &["project_id"])],
            key: "routers",
            is_bare_list: false,
            project_field: "project_id",
            goes_without: "routers in other projects on the Routers page, and the alerts on them.",
            fix: in_code_fix("Neutron"),
            tells: Some(AccessTells::Projects),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Network,
            read: "floating IPs",
            path: "/floatingips",
            query: vec![q_str("limit", "100"), q_list("fields", &["project_id"])],
            key: "floatingips",
            is_bare_list: false,
            project_field: "project_id",
            goes_without: "floating IPs in other projects.",
            fix: in_code_fix("Neutron"),
            tells: Some(AccessTells::Projects),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Network,
            read: "IP availabilities",
            path: "/network-ip-availabilities",
            query: Vec::new(),
            key: "network_ip_availabilities",
            is_bare_list: false,
            project_field: "project_id",
            goes_without: "address pools, and the alerts on running out of addresses.",
            fix: policy_fix(
                "neutron",
                "\"get_network_ip_availability\": \"role:admin or role:oneuptime_monitoring\"",
            ),
            tells: None,
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Volume,
            read: "volumes, all projects",
            path: "/volumes/detail",
            query: vec![q_str("all_tenants", "1"), q_str("limit", "100")],
            key: "volumes",
            is_bare_list: false,
            project_field: "os-vol-tenant-attr:tenant_id",
            goes_without: "volumes in other projects on the Volumes page, and the alerts on them.",
            fix: in_code_fix("Cinder"),
            tells: Some(AccessTells::Projects),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Volume,
            read: "services",
            path: "/os-services",
            query: Vec::new(),
            key: "services",
            is_bare_list: false,
            project_field: "-",
            goes_without: "cinder-volume and cinder-scheduler state on the Services page and Needs attention, and the alerts on them.",
            fix: cinder_admin_only_fix(),
            tells: Some(AccessTells::AdminOnly),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Volume,
            read: "pools",
            path: "/scheduler-stats/get_pools",
            query: vec![q_str("detail", "true")],
            key: "pools",
            is_bare_list: false,
            project_field: "-",
            goes_without: "storage pools, and the alerts on a filling pool.",
            fix: cinder_admin_only_fix(),
            tells: Some(AccessTells::AdminOnly),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Volume,
            read: "snapshots, all projects",
            path: "/snapshots/detail",
            query: vec![q_str("all_tenants", "1"), q_str("limit", "100")],
            key: "snapshots",
            is_bare_list: false,
            project_field: "os-extended-snapshot-attributes:project_id",
            goes_without: "snapshots in other projects.",
            fix: in_code_fix("Cinder"),
            tells: None,
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Volume,
            read: "backups, all projects",
            path: "/backups/detail",
            query: vec![q_str("all_tenants", "1"), q_str("limit", "100")],
            key: "backups",
            is_bare_list: false,
            project_field: "os-backup-project-attr:project_id",
            goes_without: "backups in other projects.",
            fix: in_code_fix("Cinder"),
            tells: None,
        },
    ]
}

fn extended_openstack_access_reads() -> Vec<OpenStackAccessReadDef> {
    vec![
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Image,
            read: "images",
            path: "/images",
            query: vec![q_str("limit", "100")],
            key: "images",
            is_bare_list: false,
            project_field: "owner",
            goes_without: "private images in other projects.",
            fix: format!("Glance shows any credential the public images and its own. To read every project's: {USE_FULL_VIEW}."),
            tells: None,
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::BareMetal,
            read: "nodes",
            path: "/v1/nodes/detail",
            query: vec![q_str("limit", "100")],
            key: "nodes",
            is_bare_list: false,
            project_field: "owner?",
            goes_without: "bare metal nodes other projects own.",
            fix: "Ironic shows a project only the nodes it owns. To read them all, a credential needs baremetal:node:list_all in Ironic's policy.".to_string(),
            tells: None,
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Orchestration,
            read: "stacks",
            path: "/stacks",
            query: Vec::new(),
            key: "stacks",
            is_bare_list: false,
            project_field: "project",
            goes_without: "other projects' stacks, and whose each one is. Heat shows anything less its own project's with no project on them, or refuses.",
            fix: full_view_fix("To read every project's"),
            tells: Some(AccessTells::AdminOnly),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Orchestration,
            read: "services",
            path: "/services",
            query: Vec::new(),
            key: "services",
            is_bare_list: false,
            project_field: "-",
            goes_without: "Heat's engines on the Services page.",
            fix: full_view_fix("To read them"),
            tells: Some(AccessTells::AdminOnly),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Metric,
            read: "status",
            path: "/v1/status",
            query: vec![q_str("details", "true")],
            key: "storage",
            is_bare_list: false,
            project_field: "-",
            goes_without: "Gnocchi's backlog and what is processing it, and the alerts on them. Its API goes on answering without any processor, so nothing else says so.",
            fix: full_view_fix("To read this"),
            tells: Some(AccessTells::AdminOnly),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Dns,
            read: "zones, all projects",
            path: "/v2/zones",
            query: Vec::new(),
            key: "zones",
            is_bare_list: false,
            project_field: "project_id",
            goes_without: "zones and recordsets in other projects, and the alerts on them. Designate refuses anything less a list of every project's zones.",
            fix: full_view_fix("To read them"),
            tells: Some(AccessTells::AdminOnly),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::ObjectStore,
            read: "own account",
            path: "",
            query: vec![q_str("format", "json"), q_str("limit", "100")],
            key: "containers",
            is_bare_list: true,
            project_field: "-",
            goes_without: "this project's containers and how much they hold. Swift refuses a plain reader, and answers about one project's account at a time.",
            fix: full_view_fix("To read this one"),
            tells: Some(AccessTells::AdminOnly),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::KeyManager,
            read: "secrets",
            path: "/v1/secrets",
            query: vec![q_str("limit", "1")],
            key: "secrets",
            is_bare_list: false,
            project_field: "-",
            goes_without: "how many secrets this project holds. Barbican refuses a plain reader, and answers an admin about its own project alone. OneUptime reads no secret itself.",
            fix: full_view_fix("To read this project's"),
            tells: Some(AccessTells::AdminOnly),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::KeyManager,
            read: "orders",
            path: "/v1/orders",
            query: vec![q_str("limit", "1")],
            key: "orders",
            is_bare_list: false,
            project_field: "-",
            goes_without: "how many orders this project holds.",
            fix: full_view_fix("To read this project's"),
            tells: Some(AccessTells::AdminOnly),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::Database,
            read: "instances, all projects",
            path: "/mgmt/instances",
            query: vec![
                q_str("include_clustered", "False"),
                q_str("deleted", "False"),
            ],
            key: "instances",
            is_bare_list: false,
            project_field: "-",
            goes_without: "every database, because Trove lists them to nothing less, and anything less is refused its own project's too.",
            fix: full_view_fix("To read them"),
            tells: Some(AccessTells::AdminOnly),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::LoadBalancer,
            read: "load balancers",
            path: "/v2/lbaas/loadbalancers",
            query: Vec::new(),
            key: "loadbalancers",
            is_bare_list: false,
            project_field: "project_id",
            goes_without: "other projects' load balancers. Octavia shows anything less its own project's, and the monitoring role none, and no error.",
            fix: full_view_fix("To read every project's"),
            tells: Some(AccessTells::AdminOnly),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::LoadBalancer,
            read: "amphorae",
            path: "/v2/octavia/amphorae",
            query: Vec::new(),
            key: "amphorae",
            is_bare_list: false,
            project_field: "-",
            goes_without: "the amphorae behind each load balancer, their role and when their certificates end. Octavia lets only an admin list them, and refuses anything less, global observer included.",
            fix: full_view_fix("To read them"),
            tells: Some(AccessTells::AdminOnly),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::SharedFileSystems,
            read: "shares, all projects",
            path: "/shares/detail",
            query: vec![q_str("all_tenants", "1")],
            key: "shares",
            is_bare_list: false,
            project_field: "project_id",
            goes_without: "other projects' shares. Manila shows anything less its own project's, or none, and no error.",
            fix: full_view_fix("To read every project's"),
            tells: Some(AccessTells::AdminOnly),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::SharedFileSystems,
            read: "services",
            path: "/services",
            query: Vec::new(),
            key: "services",
            is_bare_list: false,
            project_field: "-",
            goes_without: "Manila's services on the Services page, so a stopped one isn't shown anywhere: Manila's API carries on answering without it.",
            fix: full_view_fix("To read them"),
            tells: Some(AccessTells::AdminOnly),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::ContainerInfra,
            read: "clusters",
            path: "/clusters",
            query: Vec::new(),
            key: "clusters",
            is_bare_list: false,
            project_field: "*",
            goes_without: "other projects' Kubernetes clusters. Magnum shows anything less none of them, and no error.",
            fix: full_view_fix("To read every project's"),
            tells: Some(AccessTells::AdminOnly),
        },
        OpenStackAccessReadDef {
            service: OpenStackServiceType::ContainerInfra,
            read: "services",
            path: "/mservices",
            query: Vec::new(),
            key: "mservices",
            is_bare_list: false,
            project_field: "-",
            goes_without: "Magnum's conductors on the Services page, so a stopped one isn't shown anywhere: Magnum's API carries on answering without it.",
            fix: full_view_fix("To read them"),
            tells: Some(AccessTells::AdminOnly),
        },
    ]
}

struct ProjectHoldingDef {
    service: OpenStackServiceType,
    what: &'static str,
    path: &'static str,
    key: &'static str,
    is_filtered_by_project: bool,
}

const PROJECT_HOLDINGS: [ProjectHoldingDef; 5] = [
    ProjectHoldingDef {
        service: OpenStackServiceType::Compute,
        what: "instances",
        path: "/servers",
        key: "servers",
        is_filtered_by_project: false,
    },
    ProjectHoldingDef {
        service: OpenStackServiceType::Volume,
        what: "volumes",
        path: "/volumes",
        key: "volumes",
        is_filtered_by_project: false,
    },
    ProjectHoldingDef {
        service: OpenStackServiceType::Network,
        what: "networks",
        path: "/networks",
        key: "networks",
        is_filtered_by_project: true,
    },
    ProjectHoldingDef {
        service: OpenStackServiceType::Network,
        what: "routers",
        path: "/routers",
        key: "routers",
        is_filtered_by_project: true,
    },
    ProjectHoldingDef {
        service: OpenStackServiceType::Network,
        what: "floating IPs",
        path: "/floatingips",
        key: "floatingips",
        is_filtered_by_project: true,
    },
];

fn is_anyones_row(row: &Value) -> bool {
    row.get("shared").and_then(Value::as_bool) == Some(true)
        || row.get("router:external").and_then(Value::as_bool) == Some(true)
        || row
            .get("visibility")
            .and_then(Value::as_str)
            .is_some_and(|v| v != "private")
}

/// Classifies a 200 list answer (`classifyAccessList`).
pub fn classify_access_list(
    body: &Map<String, Value>,
    key: &str,
    project_field: &str,
    own_project_id: Option<&str>,
    has_admin_role: bool,
) -> (&'static str, Option<String>) {
    if project_field == "-" {
        return ("ReadsEverything", None);
    }

    let may_be_nobodys = project_field.ends_with('?');
    let field = project_field.strip_suffix('?').unwrap_or(project_field);
    let mut projects: HashSet<String> = HashSet::new();
    let mut row_count = 0usize;

    if let Some(rows) = body.get(key).and_then(Value::as_array) {
        for row in rows {
            row_count += 1;
            if is_anyones_row(row) {
                continue;
            }
            if let Some(pid) = row
                .get(field)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                projects.insert(pid.to_string());
            }
        }
    }

    if project_field == "*" && row_count > 0 {
        return ("ReadsEverything", None);
    }
    if may_be_nobodys && row_count > 0 && projects.is_empty() {
        return (
            "ReadsEverything",
            Some("no row is any project's".to_string()),
        );
    }
    if projects.len() >= 2 {
        return (
            "ReadsEverything",
            Some(format!("{} projects in {row_count} rows", projects.len())),
        );
    }
    if projects.len() == 1 {
        if let Some(own) = own_project_id {
            if !projects.contains(own) {
                return (
                    "ReadsEverything",
                    Some("every row is in one project, and not this credential's".to_string()),
                );
            }
        }
        return (
            "OwnProjectOnly",
            Some("every row is in one project".to_string()),
        );
    }
    if has_admin_role && !may_be_nobodys {
        return (
            "ReadsEverything",
            Some("nothing here to tell by, and the credential has the admin role".to_string()),
        );
    }
    (
        "OwnProjectOnly",
        Some("a 200 with nothing here to tell by".to_string()),
    )
}

pub fn classify_access_failure(err: &OpenStackTransportError) -> (&'static str, String) {
    if let OpenStackTransportError::Api { kind, status, .. } = err {
        return match kind {
            OpenStackApiErrorKind::Refused => ("Refused", format!("HTTP {status}")),
            OpenStackApiErrorKind::Absent => (
                "NotDeployed",
                "HTTP 404: this cloud has no such API".to_string(),
            ),
            _ => ("Failing", format!("HTTP {status}")),
        };
    }
    ("Failing", "no answer".to_string())
}

#[derive(Debug, Clone)]
pub struct OpenStackRefusedEndpoint {
    pub region_name: String,
    pub service: OpenStackServiceType,
    pub url: String,
    pub is_plain_http: bool,
}

#[derive(Debug)]
pub struct OpenStackAccessCheckResult {
    pub reads: Vec<OpenStackAccessRead>,
    pub certificate_error: Option<OpenStackTransportError>,
    pub refused_endpoints: Vec<OpenStackRefusedEndpoint>,
    pub services_by_region: BTreeMap<String, Vec<OpenStackServiceType>>,
    pub project_holdings: BTreeMap<String, Vec<String>>,
}

pub fn get_plain_http_message(endpoints: &[OpenStackRefusedEndpoint]) -> String {
    let mut seen = HashSet::new();
    let mut titles = Vec::new();
    for ep in endpoints {
        let t = ep.service.title();
        if seen.insert(t) {
            titles.push(t);
        }
    }
    let first_url = endpoints.first().map(|e| e.url.as_str()).unwrap_or("");
    format!(
        "The catalog puts {} on plain HTTP, such as {first_url}. A credential's token is never sent unencrypted, so the probe read none of them. Turn on TLS for these APIs, pick another endpoint interface, or use the OpenStack agent for this cloud.",
        titles.join(", ")
    )
}

fn url_host_port(url: &str) -> (String, u16) {
    if let Ok(parsed) = Url::parse(url) {
        (
            parsed.host_str().unwrap_or(url).to_string(),
            parsed.port_or_known_default().unwrap_or(443),
        )
    } else {
        (url.to_string(), 443)
    }
}

/// Inputs describing the OpenStack catalog and scope for [`run_openstack_access_check`].
#[derive(Debug, Clone, Copy)]
pub struct OpenStackAccessCheckInput<'a> {
    pub auth_url: &'a str,
    pub catalog: &'a [OpenStackCatalogService],
    pub regions: &'a [String],
    pub endpoint_interface: &'a str,
    pub own_project_id: Option<&'a str>,
    pub has_admin_role: bool,
    pub has_access_rules: bool,
}

pub async fn run_openstack_access_check<CreateClient, HeadersFor, HeadersFut>(
    input: OpenStackAccessCheckInput<'_>,
    create_client: CreateClient,
    headers_for: HeadersFor,
) -> OpenStackAccessCheckResult
where
    CreateClient: Fn(OpenStackServiceType, &str, String) -> OpenStackServiceClient,
    HeadersFor: Fn(Arc<OpenStackServiceClient>) -> HeadersFut,
    HeadersFut: Future<Output = BTreeMap<String, String>>,
{
    let OpenStackAccessCheckInput {
        auth_url,
        catalog,
        regions,
        endpoint_interface,
        own_project_id,
        has_admin_role,
        has_access_rules,
    } = input;
    let definitions = openstack_access_reads();
    let mut reads = Vec::new();
    let mut services_by_region: BTreeMap<String, Vec<OpenStackServiceType>> = BTreeMap::new();
    let mut project_holdings: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut refused_endpoints = Vec::new();
    let mut certificate_error: Option<OpenStackTransportError> = None;

    for (region_idx, region_name) in regions.iter().enumerate() {
        let mut clients: HashMap<OpenStackServiceType, Arc<OpenStackServiceClient>> =
            HashMap::new();
        let mut refusals: HashMap<OpenStackServiceType, String> = HashMap::new();
        let region_services = services_by_region.entry(region_name.clone()).or_default();

        for service in SERVICES_IN_ORDER {
            let url = if service == OpenStackServiceType::Identity {
                Some(format!("{}/v3", auth_url.trim_end_matches('/')))
            } else {
                find_openstack_endpoint(catalog, service, region_name, endpoint_interface)
            };
            let Some(url) = url else {
                continue;
            };

            if let Some(refusal) = get_catalog_url_refusal(&url) {
                refusals.insert(service, refusal.message);
                region_services.push(service);
                refused_endpoints.push(OpenStackRefusedEndpoint {
                    region_name: region_name.clone(),
                    service,
                    url,
                    is_plain_http: refusal.code == "insecure",
                });
                continue;
            }

            let base_url = if service == OpenStackServiceType::Identity {
                url
            } else {
                to_openstack_service_base_url(service, &url)
            };
            let client = Arc::new(create_client(service, region_name, base_url));
            region_services.push(service);
            let hdrs = headers_for(Arc::clone(&client)).await;
            client.set_headers(hdrs);
            clients.insert(service, client);
        }

        let mut networks_access: Option<&'static str> = None;

        for def in &definitions {
            if def.service == OpenStackServiceType::Identity && region_idx > 0 {
                continue;
            }

            let mut push_read = |access: &str, reason: Option<String>| {
                let has_gap = access == "OwnProjectOnly" || access == "Refused";
                let mut fix = has_gap.then(|| def.fix.clone());
                if access == "Refused" && reason.as_deref() == Some("HTTP 401") && has_access_rules
                {
                    fix = Some(
                        "With access rules, a 401 means they do not list this path, or this service's keystonemiddleware has no service_type set and has not been restarted.".to_string(),
                    );
                }
                reads.push(OpenStackAccessRead {
                    region_name: region_name.clone(),
                    service: def.service,
                    read: def.read.to_string(),
                    access: access.to_string(),
                    reason,
                    goes_without: (has_gap || access == "NotDeployed")
                        .then(|| def.goes_without.to_string()),
                    fix,
                });
            };

            if let Some(refusal_msg) = refusals.get(&def.service) {
                reads.push(OpenStackAccessRead {
                    region_name: region_name.clone(),
                    service: def.service,
                    read: def.read.to_string(),
                    access: "Failing".to_string(),
                    reason: Some(refusal_msg.clone()),
                    goes_without: Some(def.goes_without.to_string()),
                    fix: Some(OPENSTACK_REFUSED_ENDPOINT_FIX.to_string()),
                });
                continue;
            }

            let Some(client) = clients.get(&def.service) else {
                if !def.service.is_optional() {
                    push_read(
                        "NotDeployed",
                        Some("not in this region's catalog".to_string()),
                    );
                }
                continue;
            };

            match client
                .get(OpenStackGetOptions {
                    read: def.read.to_string(),
                    path: Some(def.path.to_string()),
                    query: def.query.clone(),
                    bare_list_key: def.is_bare_list.then(|| def.key.to_string()),
                    ..Default::default()
                })
                .await
            {
                Ok(ans) => {
                    let (mut access, mut reason) = classify_access_list(
                        &ans.body,
                        def.key,
                        def.project_field,
                        own_project_id,
                        has_admin_role,
                    );
                    if def.read == "networks" {
                        networks_access = Some(access);
                    }
                    if def.read == "subnets"
                        && access == "ReadsEverything"
                        && networks_access == Some("OwnProjectOnly")
                    {
                        access = "OwnProjectOnly";
                        reason = Some(
                            "as for the networks: a subnet of a shared network is anyone's to see"
                                .to_string(),
                        );
                    }
                    push_read(access, reason);
                }
                Err(err) => {
                    if matches!(
                        err,
                        OpenStackTransportError::CertificateUntrusted { .. }
                            | OpenStackTransportError::CertificateChanged { .. }
                    ) && certificate_error.is_none()
                    {
                        certificate_error = Some(err.clone());
                    }
                    let (access, reason) = classify_access_failure(&err);
                    let final_reason = if access == "Failing"
                        && !matches!(err, OpenStackTransportError::Api { .. })
                    {
                        let (h, p) = url_host_port(&client.base_url);
                        classify_openstack_error(&err, &h, p).message
                    } else {
                        reason
                    };
                    push_read(access, Some(final_reason));
                }
            }
        }

        if let Some(own_pid) = own_project_id {
            let mut holds = Vec::new();
            for h in PROJECT_HOLDINGS {
                let Some(client) = clients.get(&h.service) else {
                    continue;
                };
                let query = if h.is_filtered_by_project {
                    vec![
                        q_str("project_id", own_pid),
                        q_str("limit", "1"),
                        q_list("fields", &["id"]),
                    ]
                } else {
                    vec![q_str("limit", "1")]
                };
                if let Ok(ans) = client
                    .get(OpenStackGetOptions {
                        read: format!("what its project holds: {}", h.what),
                        path: Some(h.path.to_string()),
                        query,
                        ..Default::default()
                    })
                    .await
                {
                    if ans
                        .body
                        .get(h.key)
                        .and_then(Value::as_array)
                        .is_some_and(|rows| !rows.is_empty())
                    {
                        holds.push(h.what.to_string());
                    }
                }
            }
            if !holds.is_empty() {
                project_holdings.insert(region_name.clone(), holds);
            }
        }
    }

    OpenStackAccessCheckResult {
        reads,
        certificate_error,
        refused_endpoints,
        services_by_region,
        project_holdings,
    }
}

/// Summarizes reads into `"FullView"`, `"InfrastructureOnly"`, `"ProjectView"`, or `"Other"`
/// (`getOpenStackAccessLevel`).
pub fn get_openstack_access_level(reads: &[OpenStackAccessRead]) -> &'static str {
    let defs = openstack_access_reads();
    let tells_of = |read: &OpenStackAccessRead| -> Option<AccessTells> {
        defs.iter()
            .find(|d| d.service == read.service && d.read == read.read)
            .and_then(|d| d.tells)
    };
    let has_gap = |r: &OpenStackAccessRead| r.access == "OwnProjectOnly" || r.access == "Refused";

    let infra: Vec<&OpenStackAccessRead> = reads
        .iter()
        .filter(|r| tells_of(r) == Some(AccessTells::Infrastructure))
        .collect();
    let projects: Vec<&OpenStackAccessRead> = reads
        .iter()
        .filter(|r| tells_of(r) == Some(AccessTells::Projects))
        .collect();

    let infra_gaps = infra.iter().filter(|r| has_gap(r)).count();
    let project_gaps = projects.iter().filter(|r| has_gap(r)).count();
    let admin_only_gaps = reads
        .iter()
        .filter(|r| tells_of(r) == Some(AccessTells::AdminOnly) && has_gap(r))
        .count();
    let own_only = reads
        .iter()
        .filter(|r| r.access == "OwnProjectOnly")
        .count();

    if !infra.is_empty() && infra_gaps == 0 {
        if project_gaps == 0 && admin_only_gaps == 0 {
            "FullView"
        } else {
            "InfrastructureOnly"
        }
    } else if infra_gaps == infra.len() && own_only > 0 {
        "ProjectView"
    } else {
        "Other"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_host_port_extracts_explicit_default_and_fallback_values() {
        assert_eq!(
            url_host_port("https://nova.cloud.local:8774/v2.1"),
            ("nova.cloud.local".to_string(), 8774)
        );
        assert_eq!(
            url_host_port("https://nova.cloud.local/v2.1"),
            ("nova.cloud.local".to_string(), 443)
        );
        assert_eq!(
            url_host_port("http://nova.cloud.local/v2.1"),
            ("nova.cloud.local".to_string(), 80)
        );
        assert_eq!(
            url_host_port("not-a-valid-url"),
            ("not-a-valid-url".to_string(), 443)
        );
    }
}
