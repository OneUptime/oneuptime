//! How a list of affected resources names one of them: what it is, its name, and what it
//! belongs to.

use super::identity::Identity;
use super::names::storage_object;
use super::Platform;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};

/// The metric of a Ceph cluster whose `name` is a health check and not a pool.
const HEALTH_CHECKS_OF_CEPH: &str = "ceph_health_detail";

/// One resource of a list.
#[derive(Debug, PartialEq)]
pub(super) struct Entry {
    /// `Pod`, `Virtual Machine`.
    pub(super) kind: String,
    pub(super) name: MarkdownText,
    /// What it belongs to, each with its label.
    pub(super) details: Vec<(String, MarkdownText)>,
}

/// What the entries of one list have in common.
#[derive(Debug, Clone, Copy)]
pub(super) struct Listing<'a> {
    pub(super) platform: Platform,
    /// The cluster, pool or array itself: what a series that names nothing in it is about.
    pub(super) scope: &'a str,
    /// The metric the list is about.
    pub(super) metric: &'a str,
}

impl Entry {
    fn new(kind: &str, name: MarkdownText) -> Self {
        Self {
            kind: kind.to_string(),
            name,
            details: Vec::new(),
        }
    }

    /// The entry of a series that is known by its labels alone.
    pub(super) fn series(labels: MarkdownText) -> Self {
        Self::new("Series", labels)
    }

    /// With one more line, when there is something to say.
    fn with(mut self, label: &str, value: Option<&str>) -> Self {
        let value = value.map(FeedMarkdown::code);
        self.details
            .extend(value.map(|value| (label.to_string(), value)));
        self
    }
}

/// A name next to the id it stands for; only one of the two when there is no other, or when they
/// are the same.
fn code_with_id(name: Option<&str>, id: Option<&str>) -> Option<MarkdownText> {
    match (name, id) {
        (Some(name), Some(id)) if name != id => {
            let (name, id) = (FeedMarkdown::code(name), FeedMarkdown::code(id));
            let parts = [MarkdownArg::Markdown(&name), MarkdownArg::Markdown(&id)];
            Some(FeedMarkdown::template(&["", " (", ")"], &parts))
        }
        (Some(only), _) | (None, Some(only)) => Some(FeedMarkdown::code(only)),
        (None, None) => None,
    }
}

/// The parts that name something in the cluster, pool or array itself. A series without any of
/// them is about all of it, or is known by its labels alone.
fn naming_parts(platform: Platform) -> &'static [&'static str] {
    match platform {
        Platform::Kubernetes => &["container", "pod", "workload", "node", "namespace"],
        Platform::Proxmox => &["id", "name", "node"],
        Platform::OpenStack => &["id", "name", "host", "region"],
        Platform::VMware => &[
            "vm",
            "vm_id",
            "pool",
            "pool_path",
            "host",
            "datastore",
            "cluster",
            "datacenter",
        ],
        Platform::DockerSwarm => &["container", "service", "node"],
        Platform::Ceph => &["daemon", "pool_id", "pool", "host"],
        Platform::StorageArray => &["name", "host", "component", "pod", "alert"],
        Platform::XcpNg => &["id", "host", "vm", "sr", "vdi"],
    }
}

pub(super) fn names_something(platform: Platform, identity: &Identity) -> bool {
    naming_parts(platform).iter().any(|part| identity.has(part))
}

impl Listing<'_> {
    /// The entry of a resource.
    pub(super) fn entry_of(&self, resource: &Identity) -> Entry {
        match self.platform {
            Platform::Kubernetes => self.of_kubernetes(resource),
            Platform::Proxmox => self.of_proxmox(resource),
            Platform::OpenStack => self.of_openstack(resource),
            Platform::VMware => self.of_vmware(resource),
            Platform::DockerSwarm => self.of_docker_swarm(resource),
            Platform::Ceph => self.of_ceph(resource),
            Platform::StorageArray => self.of_storage_array(resource),
            Platform::XcpNg => self.of_xcp_ng(resource),
        }
    }

    /// The entry of what is wider than all a list names.
    fn whole(&self, kind: &str) -> Entry {
        Entry::new(kind, FeedMarkdown::code(self.scope))
    }

    /// The most specific thing first. A container is named with its pod: every replica runs one of
    /// the same name.
    fn of_kubernetes(&self, resource: &Identity) -> Entry {
        let code = FeedMarkdown::code;
        let part = |part| resource.get(part);
        let workload_kind = part("workload_kind").unwrap_or("Workload");
        let entry = match (part("container"), part("pod")) {
            (Some(container), Some(pod)) => {
                let (container, pod) = (code(container), code(pod));
                let names = [
                    MarkdownArg::Markdown(&container),
                    MarkdownArg::Markdown(&pod),
                ];
                Entry::new(
                    "Container",
                    FeedMarkdown::template(&["", " in pod ", ""], &names),
                )
            }
            (Some(container), None) => Entry::new("Container", code(container)),
            (None, Some(pod)) => Entry::new("Pod", code(pod)),
            (None, None) => {
                let named = [
                    (workload_kind, part("workload")),
                    ("Node", part("node")),
                    ("Namespace", part("namespace")),
                ];
                let mut named = named.into_iter();
                let first = named.find_map(|(kind, name)| Some((kind, name?)));
                match first {
                    Some((kind, name)) => Entry::new(kind, code(name)),
                    None => self.whole("Cluster"),
                }
            }
        };
        let is_workload = !resource.has("container") && !resource.has("pod");
        let unless = |is_named: bool, name: &'static str| part(name).filter(|_| !is_named);
        let namespace = unless(entry.kind == "Namespace", "namespace");
        let node = unless(entry.kind == "Node", "node");
        entry
            .with("Namespace", namespace)
            .with(workload_kind, unless(is_workload, "workload"))
            .with("Node", node)
    }

    /// What the agent derives from the id of a resource (`qemu/100`) says what it is.
    fn of_proxmox(&self, resource: &Identity) -> Entry {
        let (of_type, scope) = (resource.get("type"), resource.get("scope"));
        let kind = match (of_type, scope) {
            (Some("qemu"), _) => "Virtual Machine",
            (Some("lxc"), _) => "Container",
            (Some("node"), _) | (_, Some("node")) => "Node",
            (Some("storage"), _) | (_, Some("storage")) => "Storage",
            (_, Some("guest")) => "Guest",
            (_, Some("cluster")) => "Cluster",
            _ => of_type.or(scope).unwrap_or("Resource"),
        };
        let node = resource.get("node");
        let named = code_with_id(resource.get("name"), resource.get("id"));
        let entry = match (named, node) {
            (Some(name), _) => Entry::new(kind, name),
            (None, Some(node)) => Entry::new("Node", FeedMarkdown::code(node)),
            (None, None) => self.whole("Cluster"),
        };
        let is_node = entry.kind == "Node";
        entry.with("Node", node.filter(|_| !is_node))
    }

    fn of_openstack(&self, resource: &Identity) -> Entry {
        let part = |part| resource.get(part);
        let named = code_with_id(part("service").or(part("name")), part("id"));
        let kind = match (part("service"), &named) {
            (Some(_), _) => "Service",
            (None, None) if resource.has("host") => "Hypervisor",
            _ => "Resource",
        };
        let entry = match (named, part("host"), part("region")) {
            (Some(name), ..) => Entry::new(kind, name),
            (None, Some(host), _) => Entry::new(kind, FeedMarkdown::code(host)),
            (None, None, Some(region)) => Entry::new("Region", FeedMarkdown::code(region)),
            (None, None, None) => self.whole("Cloud"),
        };
        let host = part("host").filter(|_| entry.kind != "Hypervisor");
        let region = part("region").filter(|_| entry.kind != "Region");
        entry
            .with("Host", host)
            .with("Region", region)
            .with("Project", part("project"))
    }

    /// A virtual machine also names its host, cluster and pool: what is inside of the others comes
    /// first.
    fn of_vmware(&self, resource: &Identity) -> Entry {
        let part = |part| resource.get(part);
        let code = |kind, name: Option<&str>| Some(Entry::new(kind, FeedMarkdown::code(name?)));
        let machine = code("Virtual Machine", part("vm").or(part("vm_id")));
        let pool = || {
            let name = code_with_id(part("pool"), part("pool_path"))?;
            Some(Entry::new("Resource Pool", name))
        };
        if let Some(entry) = machine.or_else(pool) {
            return entry
                .with("Host", part("host"))
                .with("Cluster", part("cluster"));
        }
        let entry = code("Host", part("host"))
            .or_else(|| code("Datastore", part("datastore")))
            .or_else(|| code("Cluster", part("cluster")))
            .or_else(|| code("Datacenter", part("datacenter")))
            .unwrap_or_else(|| self.whole("vCenter"));
        let cluster = part("cluster").filter(|_| entry.kind != "Cluster");
        entry.with("Cluster", cluster)
    }

    fn of_docker_swarm(&self, resource: &Identity) -> Entry {
        let part = |part| resource.get(part);
        let mut named = [
            ("Task", "container"),
            ("Service", "service"),
            ("Node", "node"),
        ]
        .into_iter();
        let first = named.find_map(|(kind, name)| Some((kind, part(name)?)));
        let entry = first.map_or_else(
            || self.whole("Cluster"),
            |(kind, name)| Entry::new(kind, FeedMarkdown::code(name)),
        );
        let service = part("service").filter(|_| entry.kind != "Service");
        let node = part("node").filter(|_| entry.kind != "Node");
        entry.with("Service", service).with("Node", node)
    }

    /// The `name` of a series is a pool only next to the id of one.
    fn of_ceph(&self, resource: &Identity) -> Entry {
        let part = |part| resource.get(part);
        let code = FeedMarkdown::code;
        let named = part("pool");
        let pool = part("pool_id").and_then(|id| code_with_id(named, Some(id)));
        let other = named.filter(|_| pool.is_none());
        let (kind_of_other, label_of_other) = if self.metric == HEALTH_CHECKS_OF_CEPH {
            ("Health Check", "Health Check")
        } else {
            ("Resource", "Name")
        };
        if let Some(daemon) = part("daemon") {
            let mut entry = Entry::new("Daemon", code(daemon));
            entry
                .details
                .extend(pool.map(|pool| ("Pool".to_string(), pool)));
            return entry.with(label_of_other, other).with("Host", part("host"));
        }
        match (pool, other, part("host")) {
            (Some(pool), _, host) => Entry::new("Pool", pool).with("Host", host),
            (None, Some(other), host) => Entry::new(kind_of_other, code(other)).with("Host", host),
            (None, None, Some(host)) => Entry::new("Host", code(host)),
            (None, None, None) => self.whole("Cluster"),
        }
    }

    /// The metric says what the `name` of a series is: a volume, a file system, a bucket.
    fn of_storage_array(&self, resource: &Identity) -> Entry {
        let part = |part| resource.get(part);
        let object = storage_object(self.metric);
        let component_kind = object
            .filter(|object| *object == "Drive")
            .unwrap_or("Hardware Component");
        let mut named = [
            ("Alert", "alert"),
            (component_kind, "component"),
            ("Pod", "pod"),
            ("Host", "host"),
            (object.unwrap_or("Object"), "name"),
        ]
        .into_iter();
        let first = named.find_map(|(kind, name)| Some((kind, name, part(name)?)));
        let (entry, named_by) = match first {
            Some((kind, named_by, name)) => (Entry::new(kind, FeedMarkdown::code(name)), named_by),
            None => (self.whole("Storage Array"), ""),
        };
        entry
            .with(
                "Component",
                part("component").filter(|_| named_by == "alert"),
            )
            .with("Component Type", part("component_type"))
            .with("Host", part("host").filter(|_| named_by != "host"))
    }

    fn of_xcp_ng(&self, resource: &Identity) -> Entry {
        const HOST: (&str, &str) = ("Host", "host");
        const VM: (&str, &str) = ("VM", "vm");
        const SR: (&str, &str) = ("Storage Repository", "sr");
        const VDI: (&str, &str) = ("Virtual Disk", "vdi");
        let part = |part| resource.get(part);
        let (kind, name) = match part("scope") {
            Some("host") => HOST,
            Some("vm") => VM,
            Some("sr") => SR,
            Some("vdi") => VDI,
            Some("xostor") => ("XOSTOR", "sr"),
            Some("pool") => return self.whole("Pool"),
            // A monitor grouped by Xen Orchestra's own labels names no scope.
            _ => {
                let mut kinds = [VDI, VM, SR, HOST].into_iter();
                let named = kinds.find(|(_, name)| resource.has(name));
                named.unwrap_or(("Object", ""))
            }
        };
        let Some(named) = code_with_id(part(name), part("id")) else {
            return self.whole("Pool");
        };
        let unless =
            |kinds: &[&str], name: &'static str| part(name).filter(|_| !kinds.contains(&kind));
        Entry::new(kind, named)
            .with("Host", unless(&["Host"], "host"))
            .with("VM", unless(&["VM"], "vm"))
            .with(
                "Storage Repository",
                unless(&["Storage Repository", "XOSTOR"], "sr"),
            )
    }
}
