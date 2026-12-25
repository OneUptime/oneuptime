//! A metric series' labels as a person reads them (Node's `SeriesLabelDisplay`,
//! `Common/Types/Monitor/SeriesContext/SeriesLabelDisplay.ts`): a grouped monitor's alert
//! or incident carries the breaching series' raw label map (`seriesLabels`, e.g.
//! `{"resource.k8s.pod.name": "checkout-7d9f-2xk"}`), and this names it - "Pod:
//! checkout-7d9f-2xk | Namespace: prod" - most identifying label first.

use std::cmp::Ordering;
use std::collections::HashSet;

use serde_json::{Map, Value};

use crate::escape::{FeedMarkdown, MarkdownArg, MarkdownText};
use crate::visitors::AFFECTED_RESOURCE_HEADING;

/// `MaxLabelsInTitle`: how many labels the inline summary names.
pub const MAX_LABELS_IN_TITLE: usize = 3;

/// `MaxLabelValueLengthInTitle`: the longest value the inline summary prints whole.
pub const MAX_LABEL_VALUE_LENGTH_IN_TITLE: usize = 64;

/// `DefaultLabelPriority`: the rank of a label key nobody ranked.
const DEFAULT_LABEL_PRIORITY: i32 = 70;

const ELLIPSIS: &str = "...";

/// One label as a person reads it (`DisplaySeriesLabel`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplaySeriesLabel {
    /// The raw attribute key, e.g. `resource.k8s.pod.name`.
    pub key: String,
    /// Its name, e.g. `Pod`.
    pub name: String,
    /// Its value as text.
    pub value: String,
}

/// `normalizeKey`: the key without ClickHouse's `resource.` prefix.
pub fn normalize_key(key: &str) -> &str {
    key.strip_prefix("resource.").unwrap_or(key)
}

/// `getFriendlyLabelName`: the key's registered name, else the key spelled out in words.
pub fn friendly_label_name(key: &str) -> String {
    let normalized = normalize_key(key);
    if let Some(known) =
        lookup(FRIENDLY_LABEL_NAMES, normalized).or_else(|| lookup(FRIENDLY_LABEL_NAMES, key))
    {
        if !known.is_empty() {
            return known.to_string();
        }
    }
    prettify_key(normalized)
}

/// `getLabelPriority`: how identifying the key is; lower is more.
pub fn label_priority(key: &str) -> i32 {
    lookup(LABEL_PRIORITY, normalize_key(key))
        .or_else(|| lookup(LABEL_PRIORITY, key))
        .unwrap_or(DEFAULT_LABEL_PRIORITY)
}

/// `getDisplayLabels(seriesLabels)`: the labels with a value, most identifying first, each
/// name and value once.
pub fn display_labels(series_labels: Option<&Map<String, Value>>) -> Vec<DisplaySeriesLabel> {
    let Some(series_labels) = series_labels else {
        return Vec::new();
    };
    let mut keys: Vec<&String> = series_labels.keys().collect();
    keys.sort_by(|a, b| {
        label_priority(a)
            .cmp(&label_priority(b))
            .then_with(|| locale_compare(a, b))
    });
    let mut labels = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for key in keys {
        let value = to_display_value(series_labels.get(key));
        if value.is_empty() {
            continue;
        }
        let name = friendly_label_name(key);
        if !seen.insert((name.clone(), value.clone())) {
            continue;
        }
        labels.push(DisplaySeriesLabel {
            key: key.clone(),
            name,
            value,
        });
    }
    labels
}

/// `getDisplayLabels(seriesLabels, { context })`: a series' labels and what else is known of it
/// in one list, the most identifying first. Of one rank, what a person knows the series by comes
/// before the id it is stored under: a device's name before its install.
pub fn display_labels_in_context(
    series_labels: Option<&Map<String, Value>>,
    context: Option<&Map<String, Value>>,
) -> Vec<DisplaySeriesLabel> {
    let known = display_labels(context);
    let mut labels = known.clone();
    for mut label in display_labels(series_labels) {
        let mut namesakes = known.iter().filter(|known| known.name == label.name);
        if namesakes.clone().any(|known| known.value == label.value) {
            continue;
        }
        // A device's id beside its name: two different values under one word would not be told
        // apart.
        if namesakes.next().is_some() {
            label.name.push_str(" ID");
        }
        labels.push(label);
    }
    labels.sort_by_key(|label| label_priority(&label.key));
    labels
}

/// `findLabelValue`: the value of the first of `keys` that a series has, written as it is or
/// after `resource.`; "" when it has none of them.
pub fn find_label_value(series_labels: &Map<String, Value>, keys: &[&str]) -> String {
    keys.iter()
        .flat_map(|key| [(*key).to_string(), format!("resource.{key}")])
        .map(|key| to_display_value(series_labels.get(&key)))
        .find(|value| !value.is_empty())
        .unwrap_or_default()
}

/// `buildInlineSummary(seriesLabels)`: "Pod: checkout-7d9f-2xk | Namespace: prod", or ""
/// when the series names nothing.
pub fn build_inline_summary(series_labels: Option<&Map<String, Value>>) -> String {
    format_inline_labels(&display_labels(series_labels))
}

/// `formatInlineLabels`: the first [`MAX_LABELS_IN_TITLE`] labels on one line.
pub fn format_inline_labels(labels: &[DisplaySeriesLabel]) -> String {
    labels
        .iter()
        .take(MAX_LABELS_IN_TITLE.max(1))
        .map(|label| {
            format!(
                "{}: {}",
                label.name,
                truncate_value(&label.value, MAX_LABEL_VALUE_LENGTH_IN_TITLE)
            )
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

/// `formatTitleSuffix`: what names a series at the end of a title, " - Pod: checkout-7d9f-2xk",
/// or "" when there is nothing to say.
pub fn format_title_suffix(labels: &[DisplaySeriesLabel]) -> String {
    let summary = format_inline_labels(labels);
    if summary.is_empty() {
        return summary;
    }
    format!(" - {summary}")
}

/// `buildMarkdownBlock`: every label on a line of its own for a description, or "" when there is
/// none. What they say comes from outside: a name is placed as text and a value as code.
pub fn markdown_block(labels: &[DisplaySeriesLabel]) -> String {
    if labels.is_empty() {
        return String::new();
    }
    let lines: Vec<MarkdownText> = labels
        .iter()
        .map(|label| {
            let name = MarkdownArg::Text(&label.name);
            let value = MarkdownArg::Text(&label.value);
            FeedMarkdown::template(&["**", ":** `", "`"], &[name, value])
        })
        .collect();
    let lines: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    let list = FeedMarkdown::bullet_list(&lines, None);
    format!("{AFFECTED_RESOURCE_HEADING}\n{}", list.as_str())
}

/// `truncateValue`: a long value's end, after `...` - generated names put what tells them
/// apart last.
fn truncate_value(value: &str, max_length: usize) -> String {
    let units: Vec<u16> = value.encode_utf16().collect();
    if max_length == 0 || units.len() <= max_length {
        return value.to_string();
    }
    if max_length <= ELLIPSIS.len() {
        return String::from_utf16_lossy(&units[units.len() - max_length..]);
    }
    let kept = &units[units.len() - (max_length - ELLIPSIS.len())..];
    format!("{ELLIPSIS}{}", String::from_utf16_lossy(kept))
}

/// `toDisplayValue`: a value as text; a list's values joined by ", ", an object nothing.
fn to_display_value(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) | Some(Value::Object(_)) => String::new(),
        Some(Value::Array(entries)) => entries
            .iter()
            .map(|entry| to_display_value(Some(entry)))
            .filter(|entry| !entry.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        Some(Value::String(text)) => text.trim().to_string(),
        Some(other) => other.to_string().trim().to_string(),
    }
}

/// `prettifyKey`: `customer_id` as "Customer Id".
fn prettify_key(key: &str) -> String {
    let words: Vec<String> = key
        .split(['.', '_', '-', '/'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            }
        })
        .collect();
    if words.is_empty() {
        return key.to_string();
    }
    words.join(" ")
}

fn lookup<T: Copy>(table: &[(&str, T)], key: &str) -> Option<T> {
    table
        .binary_search_by(|(entry, _)| entry.cmp(&key))
        .ok()
        .and_then(|index| table.get(index))
        .map(|(_, value)| *value)
}

/// JavaScript's `localeCompare`, near enough for a tie-break between label keys: letters
/// before their case, lower case first.
fn locale_compare(a: &str, b: &str) -> Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| b.cmp(a))
}

// Generated from Node's `Common/Types/Monitor/SeriesContext/SeriesLabelDisplay.ts`
// (`FriendlyLabelNames`, `LabelPriority`) at 9d77202ce4e: keep in step with it.

/// `FriendlyLabelNames`: a label key's name, as a reader reads it.
const FRIENDLY_LABEL_NAMES: &[(&str, &str)] = &[
    ("Dimensions.DBInstanceIdentifier", "RDS Instance"),
    ("Dimensions.FunctionName", "Lambda Function"),
    ("Dimensions.InstanceId", "EC2 Instance"),
    ("Dimensions.LoadBalancer", "Load Balancer"),
    ("Dimensions.LoadBalancerName", "Load Balancer"),
    ("address", "Address"),
    ("aggr", "Aggregate"),
    ("android.os.api_level", "Android API Level"),
    ("app.installation.id", "Install"),
    ("appliance_id", "Appliance"),
    ("availability_zone", "Zone"),
    ("azuremonitor.resource_id", "Azure Resource"),
    ("browser.name", "Browser"),
    ("capacity_name", "Name"),
    ("capacity_scope", "What Fills Up"),
    ("ceph.cluster.name", "Ceph Cluster"),
    ("ceph_daemon", "Ceph Daemon"),
    ("client.address", "Client Address"),
    ("client.mac", "Client"),
    ("cloud.account.id", "Cloud Account"),
    ("cloud.availability_zone", "Zone"),
    ("cloud.region", "Region"),
    ("component", "Component"),
    ("component_name", "Component"),
    ("container.id", "Container ID"),
    ("container.image.name", "Image"),
    ("container.name", "Container"),
    ("container.runtime", "Runtime"),
    ("container_name", "Container"),
    ("content_type", "Content Type"),
    ("core", "Core"),
    ("cpg", "CPG"),
    ("cpu", "CPU"),
    ("cpu_reservation_type", "CPU Reservation Type"),
    ("cpu_state", "CPU State"),
    ("database", "Database"),
    ("database_id", "Cloud SQL Instance"),
    ("deployment.environment", "Environment"),
    ("description", "Description"),
    ("destination_location", "SnapMirror Destination"),
    ("device", "Device"),
    ("device.id", "Device"),
    ("device.model.name", "Model"),
    ("device.name", "Device"),
    ("direction", "Direction"),
    ("disabledReason", "Disabled Reason"),
    ("disk", "Disk"),
    ("disk.path", "Disk"),
    ("diskPath", "Disk"),
    ("disk_state", "Disk State"),
    ("disk_type", "Disk Type"),
    ("docker.swarm.cluster.name", "Swarm Cluster"),
    ("docker.swarm.node.name", "Swarm Node"),
    ("docker.swarm.service.name", "Swarm Service"),
    ("drive", "Drive"),
    ("effective", "Effective"),
    ("elasticsearch.node.name", "Elasticsearch Node"),
    ("enabled", "Enabled"),
    ("event.device", "Device"),
    ("flavor", "Flavor"),
    ("flavor_id", "Flavor ID"),
    ("ha.peer", "Peer"),
    ("ha.role", "Role"),
    ("host", "Host"),
    ("host.id", "Host ID"),
    ("host.name", "Host"),
    ("host_id", "Host UUID"),
    ("host_name", "Host"),
    ("hostname", "Host"),
    ("http.route", "Route"),
    ("hw.id", "Hardware Component"),
    ("hw.name", "Component"),
    ("id", "Object"),
    ("instance_id", "GCP Instance"),
    ("interface", "Interface"),
    ("interfaceAlias", "Interface Alias"),
    ("interfaceName", "Interface"),
    ("iot.fleet.name", "Fleet"),
    ("is_control_domain", "Control Domain"),
    ("k8s.cluster.name", "Cluster"),
    ("k8s.container.name", "Container"),
    ("k8s.cronjob.name", "CronJob"),
    ("k8s.daemonset.name", "DaemonSet"),
    ("k8s.deployment.name", "Deployment"),
    ("k8s.hpa.name", "HPA"),
    ("k8s.job.name", "Job"),
    ("k8s.namespace.name", "Namespace"),
    ("k8s.node.name", "Node"),
    ("k8s.persistentvolumeclaim.name", "PVC"),
    ("k8s.pod.name", "Pod"),
    ("k8s.pod.uid", "Pod UID"),
    ("k8s.replicaset.name", "ReplicaSet"),
    ("k8s.statefulset.name", "StatefulSet"),
    ("k8s.volume.name", "Volume"),
    ("loadbalancer_id", "Load Balancer ID"),
    ("local_pod", "Pod"),
    ("lun", "LUN"),
    ("message", "Message"),
    ("mountpoint", "Mount"),
    ("name", "Name"),
    ("network.gateway.name", "Gateway"),
    ("network.interface", "Interface"),
    ("network.interface.name", "Interface"),
    ("network.peer.address", "Neighbor"),
    ("networkDevice.name", "Device"),
    ("network_id", "Network ID"),
    ("network_name", "Network"),
    ("node", "Node"),
    ("object", "Object"),
    ("oneuptime.data.bi.connection.id", "BI Tool ID"),
    ("oneuptime.data.bi.connection.name", "BI Tool"),
    ("oneuptime.data.bi.dataset.id", "Dataset ID"),
    ("oneuptime.data.bi.dataset.name", "Dataset"),
    ("oneuptime.data.bi.workspace.name", "Workspace"),
    ("oneuptime.data.pipeline.id", "Pipeline ID"),
    ("oneuptime.data.pipeline.name", "Pipeline"),
    ("oneuptime.data.pipeline.namespace", "Pipeline Namespace"),
    ("oneuptime.data.store.id", "Data Store ID"),
    ("oneuptime.data.store.name", "Data Store"),
    ("oneuptime.data.table.id", "Table ID"),
    ("oneuptime.data.table.key", "Table"),
    ("oneuptime.data.table.name", "Table Name"),
    ("oneuptime.data.table.schema", "Schema"),
    ("oneuptime.database.server.id", "Database ID"),
    ("oneuptime.database.server.name", "Database"),
    ("oneuptime.docker.host.name", "Docker Host"),
    ("oneuptime.host.name", "Host"),
    ("oneuptime.managed_device.alias", "Device Alias"),
    ("oneuptime.managed_device.connection.name", "Connection"),
    ("oneuptime.managed_device.group", "Device Group"),
    ("oneuptime.managed_device.name", "Device"),
    ("oneuptime.podman.host.name", "Podman Host"),
    ("oneuptime.service.name", "Service"),
    ("openstack.cloud.name", "OpenStack Cloud"),
    ("openstack.instance.id", "Instance"),
    ("openstack.instance.source", "Source"),
    ("openstack.project.id", "Project"),
    ("openstack.region.name", "Region"),
    ("openstack_exporter_host", "Machine"),
    ("openstack_service", "Service Type"),
    ("os.name", "OS"),
    ("osd", "OSD"),
    ("partner", "Replication Partner"),
    ("pool", "Pool"),
    ("pool_id", "Pool"),
    ("port", "Port"),
    ("power_state", "Power State"),
    ("process", "Process"),
    ("project_id", "GCP Project"),
    ("protocol", "Protocol"),
    ("proxmox.cluster.name", "Proxmox Cluster"),
    ("proxmox.node.name", "Proxmox Node"),
    ("proxmox.vm.name", "VM"),
    ("proxy", "Backend"),
    ("pve.id", "Object ID"),
    ("pve.scope", "Scope"),
    ("pve.type", "Object Type"),
    ("queue", "Queue"),
    ("quota", "Quota"),
    ("rcg", "Remote Copy Group"),
    ("region", "Region"),
    ("replication_client", "Replica"),
    ("resourcetype", "Resource"),
    ("ring", "Ring"),
    ("router_id", "Router ID"),
    ("service", "Service"),
    ("service.instance.id", "Instance"),
    ("service.name", "Service"),
    ("service.namespace", "Service Namespace"),
    ("service.version", "Version"),
    ("service_type", "Service Type"),
    ("shelf", "Shelf"),
    ("snmpTable", "SNMP Table"),
    ("snmpTableRow", "Row"),
    ("snmpTableRowIndex", "Row Index"),
    ("sr", "Storage Repository"),
    ("sr_name", "Storage Repository"),
    ("sr_type", "Storage Repository Type"),
    ("sr_uuid", "Storage Repository UUID"),
    ("srdf_group", "SRDF Group"),
    ("srp", "Storage Resource Pool"),
    ("state", "State"),
    ("status", "Status"),
    ("storage", "Storage"),
    ("storage.array.name", "Storage Array"),
    ("storage.system", "Storage Platform"),
    ("storage_group", "Storage Group"),
    ("summary", "Alert Summary"),
    ("svm", "SVM"),
    ("system.device", "Device"),
    ("systemd.unit.name", "Unit"),
    ("tablespace_name", "Tablespace"),
    ("tags", "Tags"),
    ("telemetry.sdk.language", "Language"),
    ("tenant", "Tenant"),
    ("tenant_id", "Tenant ID"),
    ("type", "Type"),
    ("url.path", "Path"),
    ("user.name", "User"),
    ("uuid", "UUID"),
    ("vcenter.cluster.name", "vSphere Cluster"),
    ("vcenter.datacenter.name", "Datacenter"),
    ("vcenter.datastore.name", "Datastore"),
    ("vcenter.host.name", "ESXi Host"),
    ("vcenter.resource_pool.inventory_path", "Resource Pool Path"),
    ("vcenter.resource_pool.name", "Resource Pool"),
    ("vcenter.virtual_app.inventory_path", "vApp Path"),
    ("vcenter.virtual_app.name", "vApp"),
    ("vcenter.vm.id", "VM Instance UUID"),
    ("vcenter.vm.name", "Virtual Machine"),
    ("vcenter.vm_template.id", "VM Template UUID"),
    ("vcenter.vm_template.name", "VM Template"),
    ("vdi_name", "Virtual Disk"),
    ("vdi_uuid", "Virtual Disk UUID"),
    ("vhost", "Virtual Host"),
    ("vif", "VIF"),
    ("vm_name", "VM"),
    ("vm_uuid", "VM UUID"),
    ("vmid", "VM ID"),
    ("vmware.vcenter.name", "vCenter"),
    ("volume", "Volume"),
    ("volume_backend_name", "Backend"),
    ("volume_type", "Volume Type"),
    ("vpn.tunnel.name", "Tunnel"),
    ("wifi.ssid", "Wi-Fi Network"),
    ("xcp_ng.alarm.variable", "Alarm"),
    ("xcp_ng.backup.failed_vms", "Failed VMs"),
    ("xcp_ng.backup.job.id", "Backup Job ID"),
    ("xcp_ng.backup.job.name", "Backup Job"),
    ("xcp_ng.id", "Object UUID"),
    ("xcp_ng.message.name", "Message"),
    ("xcp_ng.object.name", "Object"),
    ("xcp_ng.object.type", "Object Type"),
    ("xcp_ng.object.uuid", "Object UUID"),
    ("xcp_ng.pool.id", "XCP-ng Pool UUID"),
    ("xcp_ng.pool.name", "XCP-ng Pool"),
    ("xcp_ng.scope", "Object Type"),
    ("xen_orchestra.name", "Xen Orchestra"),
    ("zone_id", "Zone ID"),
    ("zone_name", "Zone"),
];

/// `LabelPriority`: how identifying a label key is; lower is more.
const LABEL_PRIORITY: &[(&str, i32)] = &[
    ("Dimensions.DBInstanceIdentifier", 25),
    ("Dimensions.FunctionName", 25),
    ("Dimensions.InstanceId", 25),
    ("Dimensions.LoadBalancer", 25),
    ("Dimensions.LoadBalancerName", 25),
    ("aggr", 25),
    ("android.os.api_level", 90),
    ("app.installation.id", 25),
    ("appliance_id", 25),
    ("azuremonitor.resource_id", 25),
    ("capacity_name", 25),
    ("capacity_scope", 26),
    ("ceph.cluster.name", 80),
    ("ceph_daemon", 25),
    ("client.mac", 28),
    ("cloud.account.id", 85),
    ("cloud.region", 75),
    ("component", 25),
    ("component_name", 25),
    ("container.id", 95),
    ("container.name", 10),
    ("container_name", 25),
    ("cpg", 25),
    ("cpu_reservation_type", 56),
    ("cpu_state", 56),
    ("database", 25),
    ("database_id", 25),
    ("description", 25),
    ("destination_location", 25),
    ("device", 35),
    ("device.id", 25),
    ("device.name", 25),
    ("disk", 25),
    ("disk.path", 30),
    ("diskPath", 30),
    ("disk_state", 56),
    ("disk_type", 56),
    ("docker.swarm.cluster.name", 80),
    ("docker.swarm.node.name", 60),
    ("docker.swarm.service.name", 25),
    ("drive", 25),
    ("effective", 55),
    ("elasticsearch.node.name", 25),
    ("event.device", 40),
    ("flavor", 25),
    ("ha.peer", 25),
    ("host", 30),
    ("host.name", 65),
    ("host_name", 30),
    ("hostname", 25),
    ("hw.name", 25),
    ("id", 30),
    ("instance_id", 25),
    ("interfaceName", 30),
    ("iot.fleet.name", 80),
    ("k8s.cluster.name", 80),
    ("k8s.container.name", 10),
    ("k8s.cronjob.name", 25),
    ("k8s.daemonset.name", 25),
    ("k8s.deployment.name", 25),
    ("k8s.hpa.name", 25),
    ("k8s.job.name", 25),
    ("k8s.namespace.name", 50),
    ("k8s.node.name", 60),
    ("k8s.persistentvolumeclaim.name", 25),
    ("k8s.pod.name", 20),
    ("k8s.pod.uid", 95),
    ("k8s.statefulset.name", 25),
    ("k8s.volume.name", 25),
    ("local_pod", 25),
    ("lun", 25),
    ("message", 25),
    ("mountpoint", 30),
    ("name", 25),
    ("network.gateway.name", 25),
    ("network.interface.name", 25),
    ("network.peer.address", 25),
    ("networkDevice.name", 40),
    ("network_name", 25),
    ("node", 60),
    ("object", 26),
    ("oneuptime.data.bi.connection.id", 95),
    ("oneuptime.data.bi.connection.name", 40),
    ("oneuptime.data.bi.dataset.id", 95),
    ("oneuptime.data.bi.dataset.name", 25),
    ("oneuptime.data.bi.workspace.name", 35),
    ("oneuptime.data.pipeline.id", 95),
    ("oneuptime.data.pipeline.name", 25),
    ("oneuptime.data.pipeline.namespace", 35),
    ("oneuptime.data.store.id", 95),
    ("oneuptime.data.store.name", 40),
    ("oneuptime.data.table.id", 95),
    ("oneuptime.data.table.key", 25),
    ("oneuptime.data.table.name", 26),
    ("oneuptime.data.table.schema", 35),
    ("oneuptime.database.server.id", 95),
    ("oneuptime.database.server.name", 40),
    ("oneuptime.docker.host.name", 65),
    ("oneuptime.host.name", 65),
    ("oneuptime.managed_device.alias", 26),
    ("oneuptime.managed_device.connection.name", 25),
    ("oneuptime.managed_device.group", 40),
    ("oneuptime.managed_device.name", 25),
    ("oneuptime.podman.host.name", 65),
    ("oneuptime.service.name", 40),
    ("openstack.cloud.name", 80),
    ("openstack.instance.id", 25),
    ("openstack.region.name", 60),
    ("openstack_exporter_host", 25),
    ("openstack_service", 25),
    ("partner", 25),
    ("pool", 25),
    ("pool_id", 25),
    ("power_state", 55),
    ("project_id", 85),
    ("protocol", 25),
    ("proxmox.cluster.name", 80),
    ("proxmox.node.name", 60),
    ("proxmox.vm.name", 25),
    ("proxy", 25),
    ("pve.id", 32),
    ("pve.scope", 90),
    ("pve.type", 55),
    ("queue", 25),
    ("quota", 25),
    ("rcg", 25),
    ("replication_client", 30),
    ("router_id", 25),
    ("service", 26),
    ("service.instance.id", 22),
    ("service.name", 40),
    ("service.namespace", 50),
    ("shelf", 25),
    ("snmpTable", 60),
    ("snmpTableRow", 30),
    ("snmpTableRowIndex", 95),
    ("sr", 27),
    ("sr_name", 26),
    ("srdf_group", 25),
    ("srp", 25),
    ("status", 55),
    ("storage", 35),
    ("storage.array.name", 80),
    ("storage.system", 85),
    ("storage_group", 25),
    ("summary", 25),
    ("svm", 35),
    ("system.device", 35),
    ("systemd.unit.name", 30),
    ("tablespace_name", 30),
    ("tenant", 25),
    ("type", 57),
    ("user.name", 28),
    ("vcenter.cluster.name", 75),
    ("vcenter.datacenter.name", 78),
    ("vcenter.datastore.name", 30),
    ("vcenter.host.name", 60),
    ("vcenter.resource_pool.inventory_path", 32),
    ("vcenter.resource_pool.name", 30),
    ("vcenter.virtual_app.inventory_path", 36),
    ("vcenter.virtual_app.name", 34),
    ("vcenter.vm.id", 95),
    ("vcenter.vm.name", 25),
    ("vcenter.vm_template.id", 95),
    ("vcenter.vm_template.name", 25),
    ("vdi_name", 25),
    ("vhost", 45),
    ("vm_name", 25),
    ("vmid", 25),
    ("vmware.vcenter.name", 80),
    ("volume", 27),
    ("volume_backend_name", 28),
    ("volume_type", 45),
    ("vpn.tunnel.name", 25),
    ("xcp_ng.alarm.variable", 28),
    ("xcp_ng.backup.failed_vms", 26),
    ("xcp_ng.backup.job.id", 33),
    ("xcp_ng.backup.job.name", 25),
    ("xcp_ng.id", 31),
    ("xcp_ng.message.name", 27),
    ("xcp_ng.object.name", 25),
    ("xcp_ng.object.type", 55),
    ("xcp_ng.object.uuid", 32),
    ("xcp_ng.pool.id", 95),
    ("xcp_ng.pool.name", 75),
    ("xcp_ng.scope", 55),
    ("xen_orchestra.name", 80),
    ("zone_name", 30),
];

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn labels(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(map) => map,
            _ => Map::new(),
        }
    }

    #[test]
    fn tables_are_sorted_for_lookup() {
        assert!(FRIENDLY_LABEL_NAMES.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(LABEL_PRIORITY.windows(2).all(|w| w[0].0 < w[1].0));
    }

    #[test]
    fn a_kubernetes_series_reads_most_identifying_first() {
        let series = labels(json!({
            "resource.k8s.namespace.name": "prod",
            "resource.k8s.pod.name": "checkout-7d9f-2xk",
            "resource.k8s.container.name": "app",
            "resource.k8s.node.name": "ip-10-0-3-14",
        }));
        assert_eq!(
            build_inline_summary(Some(&series)),
            "Container: app | Pod: checkout-7d9f-2xk | Namespace: prod"
        );
    }

    #[test]
    fn empty_and_repeated_values_are_left_out_and_unknown_keys_spelled_out() {
        let series = labels(json!({
            "k8s.pod.name": "web-1",
            "resource.k8s.pod.name": "web-1",
            "k8s.node.name": "",
            "customer_id": "acme",
            "nested": {"a": 1},
        }));
        assert_eq!(
            build_inline_summary(Some(&series)),
            "Pod: web-1 | Customer Id: acme"
        );
        assert_eq!(build_inline_summary(None), "");
    }

    #[test]
    fn a_long_value_keeps_its_end() {
        let long = format!("{}-tail", "x".repeat(100));
        let series = labels(json!({ "k8s.pod.name": long }));
        let summary = build_inline_summary(Some(&series));
        assert!(summary.starts_with("Pod: ...x"));
        assert!(summary.ends_with("-tail"));
        assert_eq!(
            summary.len(),
            "Pod: ".len() + MAX_LABEL_VALUE_LENGTH_IN_TITLE
        );

        // Arrays, numbers, booleans, separator-only keys, tiny truncation budgets, and case tie-breaks.
        let mixed = labels(json!({
            "tags": ["alpha", 42, true, null, {"ignored": 1}],
            "---": "val",
        }));
        let mixed_summary = build_inline_summary(Some(&mixed));
        assert!(mixed_summary.contains("alpha, 42, true"), "{mixed_summary}");
        assert!(mixed_summary.contains("---: val"), "{mixed_summary}");
        let tie = labels(json!({
            "alpha": "first",
            "ALPHA": "second",
        }));
        let tie_summary = build_inline_summary(Some(&tie));
        assert!(tie_summary.contains("first") && tie_summary.contains("second"));
        assert_eq!(truncate_value("abcdef", 3), "def");
        assert_eq!(truncate_value("abcdef", 0), "abcdef");
        assert_eq!(labels(json!("not-an-object")).len(), 0);
    }
}
