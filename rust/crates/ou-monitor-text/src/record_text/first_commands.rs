//! The first commands an on-call engineer would type about a series: "Start here" in a record's
//! description (Node's `SeriesDebugHints`). The dashboard writes the same ones beside the record,
//! from `Common/Types/Monitor/SeriesContext/SeriesDebugHints.ts`: a change here is one there.
//!
//! Every command only reads. One is given only when all it names is known. What it names comes
//! from outside, so it is quoted: a name such as `web; rm -rf /` stays one argument.

use ou_config::js;
use ou_markdown::escape::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_markdown::series_labels::find_label_value;
use ou_markdown::FIRST_COMMANDS_HEADING;
use serde_json::{Map, Value};

/// The most commands a record names.
const MAX_COMMANDS: usize = 6;

/// The readings of a managed device, each with what its last ones answer.
const DEVICE_READINGS: [(&str, &str); 5] = [
    (
        "oneuptime.managed_device.check_in.age",
        "The device's last readings: how many minutes since it checked in at each read, its alias and its group",
    ),
    (
        "oneuptime.managed_device.battery.level",
        "The device's battery at each read, in percent, as its device manager last heard it",
    ),
    (
        "oneuptime.managed_device.battery.charging",
        "Whether the device was on its charger at each read: 1 on power, 0 on its battery",
    ),
    (
        "oneuptime.managed_device.storage.used",
        "The device's storage at each read: how much of it was in use, and how many bytes were free",
    ),
    (
        "oneuptime.managed_device.security_patch.age",
        "An Android device's security patch at each read: how many days old it was, and its level",
    ),
];

/// What the name of an XCP-ng metric starts with, and the kind of object it is read from.
const XCP_NG_KINDS: [(&str, &str); 9] = [
    ("xcp_pool_", "pool"),
    ("xcp_host_", "host"),
    ("xcp_vm_", "vm"),
    ("xcp_sr_", "sr"),
    ("xcp_vdi_", "vdi"),
    ("xcp_xostor_", "xostor"),
    ("xcp_ng.pool.", "pool"),
    ("xcp_ng.host.", "host"),
    ("xcp_ng.vm.", "vm"),
];

/// The commands for a series of a monitor of `monitor_type` as Markdown, or "" when there are
/// none. `metrics` are the ones the monitor reads.
pub(super) fn first_commands(
    monitor_type: &str,
    series_labels: &Map<String, Value>,
    metrics: &[&str],
) -> String {
    if series_labels.is_empty() {
        return String::new();
    }
    let mut series = Series {
        labels: series_labels,
        commands: Vec::new(),
    };
    match monitor_type {
        "Kubernetes" => series.kubernetes(),
        "Docker" => series.container("docker"),
        "Podman" => series.container("podman"),
        "Docker Swarm" => series.docker_swarm(),
        "Host" | "Server" => series.host(),
        "Proxmox" => series.proxmox(),
        "OpenStack" => series.openstack(),
        "VMware" => series.vmware(),
        "Ceph" => series.ceph(),
        "Storage Array" => series.storage_array(),
        "XCP-ng" => series.xcp_ng(metrics),
        "Traces" => series.mobile_install(),
        "Metrics" => series.managed_device(metrics),
        // What the others are grouped by is a service, a route or a device: no command that only
        // reads is right for all of them.
        _ => {}
    }
    series.as_markdown()
}

/// A value for a shell's command line: as it is, or in single quotes.
fn quoted(value: &str) -> String {
    let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || b"._/:@+-".contains(&byte);
    if !value.is_empty() && value.bytes().all(is_plain) {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', r"'\''"))
    }
}

/// `value` in JSON.
fn json_text(value: &str) -> String {
    Value::from(value).to_string()
}

/// The last five readings of a metric that carry an attribute, the newest first.
fn last_readings(metric: &str, attribute: &str, value: &str) -> String {
    let (metric, attribute, value) = (json_text(metric), json_text(attribute), json_text(value));
    let query = format!(r#"{{"name":{metric},"attributes":{{{attribute}:{value}}}}}"#);
    format!(
        r#"oneuptime metric list --query {} --sort '{{"time":"DESC"}}' --limit 5 --fields time,value,attributes"#,
        quoted(&query)
    )
}

/// A series, and the commands found for it so far, the first to type first.
struct Series<'a> {
    labels: &'a Map<String, Value>,
    /// What each answers, and the command.
    commands: Vec<(&'static str, String)>,
}

impl Series<'_> {
    /// The value of the first of `keys` it has.
    fn label(&self, keys: &[&str]) -> Option<String> {
        Some(find_label_value(self.labels, keys)).filter(|value| !value.is_empty())
    }

    /// The same, for a command line.
    fn argument(&self, keys: &[&str]) -> Option<String> {
        self.label(keys).map(|value| quoted(&value))
    }

    fn add(&mut self, answers: &'static str, command: impl Into<String>) {
        self.commands.push((answers, command.into()));
    }

    fn kubernetes(&mut self) {
        let pod = self.argument(&["k8s.pod.name"]);
        let node = self.argument(&["k8s.node.name"]);
        // One that is not known is left out: kubectl then uses the caller's own, which is right
        // more often than "default".
        let namespace = self.argument(&["k8s.namespace.name"]);
        let in_namespace = namespace
            .as_ref()
            .map_or_else(String::new, |namespace| format!(" -n {namespace}"));

        if let Some(pod) = &pod {
            let container = self
                .argument(&["k8s.container.name"])
                .map_or_else(String::new, |container| format!(" -c {container}"));
            self.add(
                "Pod status, events, restart reasons and resource limits",
                format!("kubectl describe pod {pod}{in_namespace}"),
            );
            self.add(
                "Recent logs from the container",
                format!("kubectl logs {pod}{container}{in_namespace} --tail=200"),
            );
            self.add(
                "Logs from the previous crashed instance, if any",
                format!("kubectl logs {pod}{container}{in_namespace} --previous --tail=200"),
            );
            self.add(
                "Live CPU / memory use per container in this pod",
                format!("kubectl top pod {pod}{in_namespace} --containers"),
            );
        }
        for (label, answers, command) in [
            (
                "k8s.deployment.name",
                "Rollout status of the owning Deployment",
                "kubectl rollout status deployment/",
            ),
            (
                "k8s.statefulset.name",
                "Rollout status of the owning StatefulSet",
                "kubectl rollout status statefulset/",
            ),
            (
                "k8s.daemonset.name",
                "Per-node scheduling state of the DaemonSet",
                "kubectl describe daemonset ",
            ),
            (
                "k8s.job.name",
                "Job completion state and failure reason",
                "kubectl describe job ",
            ),
            (
                "k8s.hpa.name",
                "Autoscaler target metric and current/desired replicas",
                "kubectl describe hpa ",
            ),
            (
                "k8s.persistentvolumeclaim.name",
                "The claim's capacity, storage class, the pods that mount it and recent events",
                "kubectl describe pvc ",
            ),
        ] {
            if let Some(name) = self.argument(&[label]) {
                self.add(answers, format!("{command}{name}{in_namespace}"));
            }
        }
        if self.label(&["k8s.persistentvolumeclaim.name"]).is_some() {
            self.add(
                "Whether the claim's storage class lets it grow (ALLOWVOLUMEEXPANSION)",
                "kubectl get storageclass",
            );
        }
        if let Some(node) = node {
            self.add(
                "Node conditions, pressure signals and allocatable capacity",
                format!("kubectl describe node {node}"),
            );
            self.add(
                "Everything scheduled on this node",
                format!("kubectl get pods --all-namespaces --field-selector spec.nodeName={node} -o wide"),
            );
            self.add(
                "The kubelet's reading of the node's disks, memory and CPU, and of each pod's ephemeral storage on it",
                format!("kubectl get --raw /api/v1/nodes/{node}/proxy/stats/summary"),
            );
        }
        if let Some(pod) = pod {
            self.add(
                "Kubernetes events for this object",
                format!("kubectl get events{in_namespace} --sort-by=.lastTimestamp --field-selector involvedObject.name={pod}"),
            );
        }
        // Nothing narrower than a namespace or a cluster is named, as by what a cost is grouped by.
        if self.commands.is_empty() && namespace.is_some() {
            self.kubernetes_namespace(&in_namespace);
        }
        if self.commands.is_empty() && self.label(&["k8s.cluster.name"]).is_some() {
            self.kubernetes_cluster();
        }
    }

    fn kubernetes_namespace(&mut self, in_namespace: &str) {
        self.add(
            "Live CPU and memory use of each pod in the namespace, the busiest first",
            format!("kubectl top pods{in_namespace} --sort-by=cpu"),
        );
        // In quotes: zsh takes `[*]` for a pattern of file names.
        self.add(
            "The CPU and memory each pod in the namespace requests",
            format!("kubectl get pods{in_namespace} -o custom-columns='NAME:.metadata.name,CPU_REQUESTS:.spec.containers[*].resources.requests.cpu,MEMORY_REQUESTS:.spec.containers[*].resources.requests.memory,NODE:.spec.nodeName'"),
        );
        self.add(
            "The namespace's workloads and how many replicas each runs",
            format!("kubectl get deployments,statefulsets,daemonsets{in_namespace}"),
        );
    }

    /// kubectl reads the cluster from the caller's own context.
    fn kubernetes_cluster(&mut self) {
        self.add(
            "The cluster's nodes with their machine type and zone, the newest last",
            "kubectl get nodes -L node.kubernetes.io/instance-type -L topology.kubernetes.io/zone --sort-by=.metadata.creationTimestamp",
        );
        self.add("Live CPU and memory use of each node", "kubectl top nodes");
    }

    fn container(&mut self, cli: &str) {
        let Some(container) = self.argument(&["container.name", "k8s.container.name"]) else {
            return;
        };
        self.add(
            "Recent container logs",
            format!("{cli} logs --tail 200 {container}"),
        );
        self.add(
            "Live CPU / memory / IO for this container",
            format!("{cli} stats --no-stream {container}"),
        );
        self.add(
            "Exit code, restart count and OOM-kill flag",
            format!("{cli} inspect --format '{{{{.State.Status}}}} exit={{{{.State.ExitCode}}}} oom={{{{.State.OOMKilled}}}} restarts={{{{.RestartCount}}}}' {container}"),
        );
        self.add(
            "Processes running inside the container",
            format!("{cli} top {container}"),
        );
    }

    fn docker_swarm(&mut self) {
        self.container("docker");
        if let Some(service) = self.argument(&["docker.swarm.service.name"]) {
            self.add(
                "Task placement and failure reasons for the Swarm service",
                format!("docker service ps {service} --no-trunc"),
            );
            self.add(
                "Aggregated logs across every task of the service",
                format!("docker service logs --tail 200 {service}"),
            );
        }
        if let Some(node) = self.argument(&["docker.swarm.node.name"]) {
            self.add(
                "The node's state, availability and Swarm's message about it",
                format!("docker node inspect {node} --pretty"),
            );
            self.add(
                "The tasks Swarm placed on the node",
                format!("docker node ps {node} --no-trunc"),
            );
        }
    }

    fn host(&mut self) {
        let os = self.label(&["os.name"]).unwrap_or_default();
        // Only the Android agent sends an API level.
        if self.label(&["android.os.api_level"]).is_some()
            || js::trim(&os).to_lowercase() == "android"
        {
            self.android();
            return;
        }
        if let Some(mount) = self.argument(&["mountpoint", "diskPath", "disk.path"]) {
            self.add(
                "Free space and inode use on the affected mount",
                format!("df -h {mount} && df -i {mount}"),
            );
            self.add(
                "Largest directories on the mount",
                format!("du -xh --max-depth=1 {mount} 2>/dev/null | sort -h | tail -20"),
            );
            self.add(
                "Processes still holding deleted files open on the mount",
                format!("lsof +L1 {mount} 2>/dev/null | head -20"),
            );
        }
        if let Some(device) = self.argument(&["device", "system.device"]) {
            self.add(
                "Per-device IO utilization and queue depth",
                format!("iostat -x 1 3 {device}"),
            );
        }
        if let Some(interface) = self.argument(&["network.interface", "interfaceName"]) {
            self.add(
                "Interface counters, errors and drops",
                format!("ip -s link show {interface}"),
            );
        }
        if let Some(unit) = self.argument(&["systemd.unit.name"]) {
            self.add(
                "The unit's state, and why it stopped",
                format!("systemctl status {unit} --no-pager"),
            );
            self.add(
                "The unit's last 50 log lines",
                format!("journalctl -u {unit} -n 50 --no-pager"),
            );
        }
        if let Some(component) = self.label(&["hw.id"]) {
            let query = format!(r#"{{"attributes":{{"hw.id":{}}}}}"#, json_text(&component));
            let query = quoted(&query);
            self.add(
                "Recent Redfish BMC health readings for this hardware component",
                format!(
                    r#"oneuptime metric list --query {query} --sort '{{"time":"DESC"}}' --limit 5 --fields time,name,value,attributes"#
                ),
            );
        }
    }

    /// There is no shell to log in to, but adb, which device managers reach from afar.
    fn android(&mut self) {
        if let Some(mount) = self.argument(&["mountpoint"]) {
            self.add(
                "Free space on the device's storage",
                format!("adb shell df -h {mount}"),
            );
            self.add(
                "What fills it: apps, their data and caches",
                "adb shell dumpsys diskstats",
            );
        }
        self.add(
            "Battery, charger and temperature, as Android sees them",
            "adb shell dumpsys battery",
        );
        self.add(
            "Thermal status, and what Android throttles",
            "adb shell dumpsys thermalservice",
        );
        self.add(
            "Why the device last rebooted",
            "adb shell getprop sys.boot.reason",
        );
        self.add(
            "The crashes and reboots Android kept, newest last",
            "adb shell dumpsys dropbox",
        );
        self.add(
            "The security patch level the device's build includes",
            "adb shell getprop ro.build.version.security_patch",
        );
    }

    /// What kind of object a Proxmox series is about, and its id: said by labels of their own, or
    /// both in one, "qemu/100", "node/pve1" or "storage/pve1/local".
    fn proxmox_object(&self) -> (String, String) {
        let kind = self.label(&["pve.type"]).unwrap_or_default();
        let id = self.label(&["pve.id"]).unwrap_or_default();
        let both = self.label(&["id"]).unwrap_or_default();
        if !kind.is_empty() && !id.is_empty() {
            return (kind, id);
        }
        let Some(((first, _), (_, last))) = both.split_once('/').zip(both.rsplit_once('/')) else {
            return (kind, id);
        };
        let or = |own: String, other: &str| {
            if own.is_empty() {
                other.to_string()
            } else {
                own
            }
        };
        (or(kind, first), or(id, last))
    }

    fn proxmox(&mut self) {
        let (kind, id) = self.proxmox_object();
        let id_of = |kinds: &[&str]| {
            let is_one = !id.is_empty() && kinds.contains(&kind.as_str());
            is_one.then(|| quoted(&id))
        };
        // `qm` knows the machines and `pct` the containers. Both are given when the series does not
        // say which it is: the wrong one says that there is none of that number.
        if let Some(guest) = self.argument(&["vmid"]).or_else(|| id_of(&["qemu", "lxc"])) {
            if kind != "lxc" {
                self.add(
                    "Current VM status and resource use",
                    format!("qm status {guest} --verbose"),
                );
                self.add("The VM's configured limits", format!("qm config {guest}"));
            }
            if kind != "qemu" {
                self.add(
                    "Current LXC container status",
                    format!("pct status {guest}"),
                );
                self.add(
                    "The container's configured limits",
                    format!("pct config {guest}"),
                );
            }
        }
        let node = self.argument(&["proxmox.node.name", "node"]);
        if let Some(node) = node.or_else(|| id_of(&["node"])) {
            self.add("Cluster membership and quorum", "pvecm status");
            self.add(
                "Load, memory and uptime on the affected node",
                format!("pvesh get /nodes/{node}/status"),
            );
        }
        let storage = self.argument(&["storage"]);
        if let Some(storage) = storage.or_else(|| id_of(&["storage"])) {
            self.add(
                "Capacity and health of the affected storage",
                format!("pvesm status --storage {storage}"),
            );
        }
        if self.commands.is_empty() {
            self.add(
                "Status of every node, guest and storage in the cluster",
                "pvesh get /cluster/resources",
            );
        }
    }

    /// The `openstack` CLI asks one region at a time, and the caller's may be another.
    fn openstack(&mut self) {
        let cli = match self.argument(&["openstack.region.name"]) {
            Some(region) => format!("openstack --os-region-name {region}"),
            None => "openstack".to_string(),
        };
        self.openstack_worker(&cli);
        if let Some(instance) = self.argument(&["uuid"]) {
            self.add(
                "The instance's status, host and any fault Nova recorded",
                format!("{cli} server show {instance}"),
            );
            self.add(
                "What was done to the instance, and which step failed",
                format!("{cli} server event list {instance} --long"),
            );
        }
        if let Some(router) = self.argument(&["router_id"]) {
            self.add(
                "The router's status and its external gateway",
                format!("{cli} router show {router}"),
            );
            self.add(
                "Which L3 agents hold the router, and which is active",
                format!("{cli} network agent list --router {router} --long"),
            );
        }
        if let Some(network) = self.argument(&["network_id"]) {
            self.add(
                "How many addresses each of the network's subnets has left",
                format!("{cli} ip availability show {network}"),
            );
            self.add(
                "The floating IPs taken from it, and the spare ones to release",
                format!("{cli} floating ip list --network {network} --long"),
            );
        }
        // "id" means something else on every series: only a volume's has a volume's type too.
        let volume = self.argument(&["id"]);
        if let Some(volume) = volume.filter(|_| self.labels.contains_key("volume_type")) {
            self.add(
                "The volume's status, and what it is attached to",
                format!("{cli} volume show {volume}"),
            );
        }
        if self.label(&["volume_backend_name"]).is_some() {
            self.add(
                "How full each storage pool is, and what its backend reports",
                format!("{cli} volume backend pool list --long"),
            );
            self.add(
                "Whether the cinder-volume behind the pool is up",
                format!("{cli} volume service list --service cinder-volume --long"),
            );
        }
        if let Some(project) = self.argument(&["tenant_id"]) {
            self.add(
                "What the project has used of each quota",
                format!("{cli} limits show --absolute --project {project}"),
            );
            self.add(
                "The project's quotas",
                format!("{cli} quota show {project}"),
            );
        }
        // Nova writes its statuses in capitals, Cinder in small letters.
        if let Some(status) = self.label(&["status"]) {
            let argument = quoted(&status);
            if status == status.to_uppercase() {
                self.add(
                    "The instances in this status, across every project",
                    format!("{cli} server list --all-projects --status {argument} --long"),
                );
            } else {
                self.add(
                    "The volumes in this status, across every project",
                    format!("{cli} volume list --all-projects --status {argument} --long"),
                );
            }
        }
        if self.commands.is_empty() {
            self.openstack_service(&cli);
        }
    }

    /// A worker of Nova or Cinder, an agent of Neutron, or a hypervisor, by the host's name.
    fn openstack_worker(&mut self, cli: &str) {
        let host = self.argument(&["hostname"]);
        let Some(worker) = self.label(&["service"]) else {
            if let Some(host) = host {
                self.add(
                    "What the hypervisor has, and what Nova has promised on it",
                    format!("{cli} hypervisor show {host}"),
                );
            }
            return;
        };
        let of_worker = format!(" --service {}", quoted(&worker));
        let on_host = host
            .as_ref()
            .map_or_else(String::new, |host| format!(" --host {host}"));
        if worker.starts_with("nova-") {
            self.add(
                "The worker's state, and why it was disabled if it was",
                format!("{cli} compute service list{on_host}{of_worker} --long"),
            );
            if let Some(host) = host.filter(|_| worker == "nova-compute") {
                self.add(
                    "The instances Nova has on this host",
                    format!("{cli} server list --all-projects --host {host}"),
                );
                self.add(
                    "This host's hypervisor, and whether Nova can reach it",
                    format!("{cli} hypervisor list --matching {host} --long"),
                );
            }
        } else if worker.starts_with("cinder-") {
            self.add(
                "The service's state, and why it was disabled if it was",
                format!("{cli} volume service list{on_host}{of_worker} --long"),
            );
            self.add(
                "How full the storage pools behind it are",
                format!("{cli} volume backend pool list --long"),
            );
        } else {
            self.add(
                "The agents on this host, and which of them are alive",
                format!("{cli} network agent list{on_host} --long"),
            );
        }
    }

    /// What a whole API, or a count of a region, is about.
    fn openstack_service(&mut self, cli: &str) {
        let service = self.label(&["openstack_service"]).unwrap_or_default();
        let commands: &[(&'static str, &str)] = match service.as_str() {
            "identity" => &[(
                "Whether Keystone gives this credential a token",
                "token issue",
            )],
            "compute" => &[(
                "Whether Nova's API answers, and the state of its workers",
                "compute service list --long",
            )],
            "network" => &[
                (
                    "Whether Neutron's API answers, and which agents are alive",
                    "network agent list --long",
                ),
                ("Each router's status", "router list --long"),
                (
                    "Each floating IP's status, and what it is attached to",
                    "floating ip list --long",
                ),
            ],
            "volume" => &[(
                "Whether Cinder's API answers, and the state of its services",
                "volume service list --long",
            )],
            "image" => &[("Whether Glance's API answers", "image list --limit 1")],
            // The CLI has no commands of its own for Placement.
            "placement" => &[(
                "Where this region publishes its APIs",
                "endpoint list --service placement",
            )],
            _ => &[("Where this region publishes its APIs", "endpoint list")],
        };
        for &(answers, command) in commands {
            self.add(answers, format!("{cli} {command}"));
        }
    }

    /// govc, which has the vCenter's address and its credentials from the caller's environment.
    fn vmware(&mut self) {
        let datacenter = self.argument(&["vcenter.datacenter.name"]);
        if let Some(machine) = self.argument(&["vcenter.vm.name"]) {
            self.add(
                "Power state, host, resource pool, datastores and networks of the VM",
                format!("govc vm.info -r {machine}"),
            );
            self.add(
                "The VM's virtual disks and NICs (for a per-object latency or drop)",
                format!("govc device.info -vm {machine}"),
            );
        }
        if let Some(template) = self.argument(&["vcenter.vm_template.name"]) {
            self.add(
                "Datastore placement and size of the VM template",
                format!("govc vm.info -r {template}"),
            );
        }
        if let Some(host) = self.argument(&["vcenter.host.name"]) {
            self.add(
                "Connection state, CPU/memory usage, uptime and VM count of the ESXi host",
                format!("govc host.info {host}"),
            );
            self.add(
                "Live per-VM CPU ready, memory and disk/network counters on the host (over SSH; c/m/d/n switch views)",
                "esxtop",
            );
        }
        if let Some(datastore) = self.argument(&["vcenter.datastore.name"]) {
            self.add(
                "Capacity, free space, type and the hosts mounting the datastore",
                format!("govc datastore.info {datastore}"),
            );
        }
        if let Some(cluster) = self.argument(&["vcenter.cluster.name"]) {
            self.add(
                "Effective vs. total CPU and memory of the cluster",
                format!("govc cluster.usage {cluster}"),
            );
            // Without its datacenter, a cluster of the same name in another may be listed.
            if let Some(datacenter) = &datacenter {
                self.add(
                    "The hosts in the cluster with their connection and power state",
                    format!("govc ls -l /{datacenter}/host/{cluster}"),
                );
            }
        }
        if let Some(pool) = self.argument(&["vcenter.resource_pool.inventory_path"]) {
            self.add(
                "Reservation, limit, shares and current usage of the resource pool",
                format!("govc pool.info {pool}"),
            );
        }
        if let Some(datacenter) = datacenter {
            self.add(
                "Host, VM, cluster and datastore counts for the datacenter",
                format!("govc datacenter.info {datacenter}"),
            );
        }
        if self.commands.is_empty() && self.label(&["vmware.vcenter.name"]).is_some() {
            self.add(
                "vCenter / ESXi version and whether the SDK endpoint answers",
                "govc about",
            );
        }
    }

    fn ceph(&mut self) {
        self.add(
            "Cluster health detail, including the reason for any warning",
            "ceph health detail",
        );
        if let Some(daemon) = self.argument(&["ceph_daemon"]) {
            self.add(
                "State and recent history of the affected daemon",
                format!("ceph daemon {daemon} status"),
            );
            self.add("Where the daemon sits in the CRUSH tree", "ceph osd tree");
        }
        if self.label(&["pool_id", "pool"]).is_some() {
            self.add("Per-pool capacity and object counts", "ceph df detail");
        }
    }

    /// The CLI of a FlashArray, for the labels that only its series have: a "name" may be of a
    /// FlashBlade, which has another.
    fn storage_array(&mut self) {
        let component = self.argument(&["component_name"]);
        let host = self.argument(&["host"]);
        let has_pod = self.label(&["local_pod"]).is_some();
        if component.is_some() || host.is_some() || has_pod {
            self.add(
                "Alerts open on the FlashArray",
                r#"purealert list --filter "state='open'""#,
            );
        }
        if let Some(component) = component {
            self.add(
                "Status and details of the hardware component",
                format!("purehw list {component}"),
            );
        }
        if let Some(host) = host {
            self.add(
                "The volumes connected to the host",
                format!("purehost list --connect {host}"),
            );
        }
        if has_pod {
            self.add(
                "Status and lag of every pod replica link",
                "purepod replica-link list",
            );
        }
    }

    /// `xe`, on the master of the pool. A series names its object's id; what kind of object it is
    /// says a label of its own, or the name of the metric that the monitor reads.
    fn xcp_ng(&mut self, metrics: &[&str]) {
        let kind = self.label(&["xcp_ng.scope"]).or_else(|| {
            let mut kinds = metrics.iter().filter_map(|metric| {
                let kind = XCP_NG_KINDS
                    .iter()
                    .find(|(start, _)| metric.starts_with(start))?;
                Some(kind.1.to_string())
            });
            kinds.next()
        });
        let id = self.argument(&["xcp_ng.id"]);
        match (kind.as_deref(), id) {
            (Some("host"), Some(id)) => {
                self.add(
                    "The host's state, whether it is enabled, and its software (run on the pool master)",
                    format!("xe host-param-list uuid={id}"),
                );
                self.add(
                    "The VMs running on the host",
                    format!("xe vm-list resident-on={id} is-control-domain=false params=name-label,power-state"),
                );
            }
            (Some("vm"), Some(id)) => {
                self.add(
                    "The VM's power state and the host it runs on (run on the pool master)",
                    format!("xe vm-list uuid={id} params=name-label,power-state,resident-on"),
                );
                self.add(
                    "Everything XAPI knows about the VM",
                    format!("xe vm-param-list uuid={id}"),
                );
            }
            (Some("sr" | "xostor"), Some(id)) => {
                self.add(
                    "The storage repository's size, use and type (run on the pool master)",
                    format!("xe sr-param-list uuid={id}"),
                );
                self.add(
                    "Whether every host has the storage repository plugged",
                    format!("xe pbd-list sr-uuid={id} params=host-uuid,currently-attached"),
                );
            }
            (Some("vdi"), Some(id)) => self.add(
                "The virtual disk's size, use and storage repository (run on the pool master)",
                format!("xe vdi-param-list uuid={id}"),
            ),
            _ => {
                if let Some(host) = self.argument(&["host_name"]) {
                    self.add(
                        "The host's UUID, whether it is enabled and whether it is live (run on the pool master)",
                        format!("xe host-list name-label={host} params=uuid,enabled,host-metrics-live"),
                    );
                }
            }
        }
    }

    fn mobile_install(&mut self) {
        let Some(install) = self.label(&["app.installation.id"]) else {
            return;
        };
        let install = json_text(&install);
        let query = format!(r#"{{"attributes":{{"resource.app.installation.id":{install}}}}}"#);
        let query = quoted(&query);
        self.add(
            "The install's last spans: when it went quiet, on which screen, and its device",
            format!(
                r#"oneuptime span list --query {query} --sort '{{"startTime":"DESC"}}' --limit 5 --fields startTime,name,attributes"#
            ),
        );
    }

    /// A device that a device manager knows: the readings that the monitor reads, or all of them
    /// when it reads none. A series may also be the connection to the device manager itself.
    fn managed_device(&mut self, metrics: &[&str]) {
        const DEVICE: &str = "oneuptime.managed_device.name";
        const CONNECTION: &str = "oneuptime.managed_device.connection.name";
        if let Some(device) = self.label(&[DEVICE]) {
            let is_read = |reading: &(&str, &str)| metrics.contains(&reading.0);
            let reads_one = DEVICE_READINGS.iter().any(is_read);
            for reading in DEVICE_READINGS {
                if is_read(&reading) || !reads_one {
                    self.add(reading.1, last_readings(reading.0, DEVICE, &device));
                }
            }
        } else if let Some(connection) = self.label(&[CONNECTION]) {
            self.add(
                "The connection's last error, and how long since one of its reads worked, at each of its last reads",
                last_readings(
                    "oneuptime.managed_device.connection.read.age",
                    CONNECTION,
                    &connection,
                ),
            );
        }
    }

    /// Each command in a block of its own under what it answers.
    fn as_markdown(&self) -> String {
        let commands: Vec<MarkdownText> = self
            .commands
            .iter()
            .take(MAX_COMMANDS)
            .map(|(answers, command)| {
                // On one line: a break in a name would end the list item and its block.
                let lines = command.split(['\r', '\n']);
                let command = lines.filter(|line| !line.is_empty()).collect::<Vec<_>>();
                let command = command.join(" ");
                let placed = [MarkdownArg::Text(answers), MarkdownArg::Text(&command)];
                FeedMarkdown::template(&["- ", ":\n  ```\n  ", "\n  ```"], &placed)
            })
            .collect();
        if commands.is_empty() {
            return String::new();
        }
        let commands: Vec<MarkdownArg<'_>> = commands.iter().map(MarkdownArg::Markdown).collect();
        let commands = FeedMarkdown::join(&commands, "\n");
        format!("{FIRST_COMMANDS_HEADING}\n{}", commands.as_str())
    }
}
