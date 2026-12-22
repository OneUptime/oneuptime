import { JSONObject, JSONValue } from "../../JSON";

import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "../../../Utils/Markdown/FeedMarkdown";
/*
 * Turning a metric series' raw label map into something an on-call
 * engineer can read at 3am.
 *
 * A grouped metric monitor stores the breaching series' identity on the
 * alert/incident as `seriesLabels` - a map of ClickHouse attribute key
 * to value, e.g.
 *
 *   { "resource.k8s.namespace.name": "prod",
 *     "resource.k8s.pod.name": "checkout-7d9f-2xk",
 *     "resource.k8s.container.name": "app",
 *     "resource.k8s.node.name": "ip-10-0-3-14" }
 *
 * Those keys are correct but unreadable, and - more importantly - they
 * used to live ONLY in a table on the alert detail page. The alert
 * title, which is what shows up in the alert list, in Slack, in email
 * and on a phone at 3am, carried none of it, so fifty alerts from one
 * monitor rendered as fifty identical lines of text.
 *
 * This module is the shared, presentation-layer answer to that: given a
 * label map it produces a stable, deduplicated, human-ordered rendering
 * of the resource identity, in three shapes (inline summary, title
 * suffix, markdown block). It lives in Types (not Server) because the
 * dashboard renders the same identity next to alerts and must not
 * reimplement the naming.
 */

/*
 * Friendly names for the label keys OneUptime's own agents and the
 * shipped recommendation templates actually group by.
 *
 * Keys are matched twice: once verbatim, and once with the ClickHouse
 * `resource.` prefix stripped - OtelMetricsIngestService stamps that
 * prefix onto OTel *resource* attributes, so the very same concept
 * arrives as `resource.k8s.pod.name` from a resource attribute and as
 * `k8s.pod.name` from a datapoint label. Registering the unprefixed
 * spelling once covers both.
 */
const FriendlyLabelNames: Record<string, string> = {
  // --- Kubernetes ---
  "k8s.cluster.name": "Cluster",
  "k8s.namespace.name": "Namespace",
  "k8s.pod.name": "Pod",
  "k8s.pod.uid": "Pod UID",
  "k8s.container.name": "Container",
  "k8s.node.name": "Node",
  "k8s.deployment.name": "Deployment",
  "k8s.replicaset.name": "ReplicaSet",
  "k8s.statefulset.name": "StatefulSet",
  "k8s.daemonset.name": "DaemonSet",
  "k8s.job.name": "Job",
  "k8s.cronjob.name": "CronJob",
  "k8s.hpa.name": "HPA",
  "k8s.persistentvolumeclaim.name": "PVC",
  "k8s.volume.name": "Volume",

  // --- Containers (Docker / Podman / Swarm) ---
  "container.name": "Container",
  "container.id": "Container ID",
  "container.image.name": "Image",
  "container.runtime": "Runtime",
  "docker.swarm.service.name": "Swarm Service",
  "docker.swarm.node.name": "Swarm Node",
  "docker.swarm.cluster.name": "Swarm Cluster",
  "oneuptime.docker.host.name": "Docker Host",
  "oneuptime.podman.host.name": "Podman Host",

  // --- Hosts / OS ---
  "host.name": "Host",
  "oneuptime.host.name": "Host",
  "host.id": "Host ID",
  mountpoint: "Mount",
  device: "Device",
  "system.device": "Device",
  "disk.path": "Disk",
  "network.interface": "Interface",
  interfaceName: "Interface",
  interfaceAlias: "Interface Alias",
  // One row of a walked SNMP table (PerEntityCriteriaFanOut).
  snmpTableRow: "Row",
  snmpTable: "SNMP Table",
  snmpTableRowIndex: "Row Index",
  diskPath: "Disk",
  cpu: "CPU",
  direction: "Direction",
  state: "State",
  process: "Process",
  // A systemd unit, as the collector's systemd receiver names it.
  "systemd.unit.name": "Unit",
  // A bare-metal hardware component (PSU, drive, thermal sensor) from Redfish BMC.
  "hw.id": "Hardware Component",

  /*
   * --- Proxmox ---
   *
   * pve-exporter encodes identity in a single `id` datapoint label
   * ("qemu/100", "node/pve1", "storage/local"), and the agent's transform
   * splits it into `pve.scope` / `pve.type` / `pve.id` (see
   * ProxmoxAgent/otel-collector-config.yaml). Both spellings are named
   * here because templates group by the raw `id` while a user's own
   * monitor may group by the derived parts.
   */
  "proxmox.cluster.name": "Proxmox Cluster",
  "proxmox.node.name": "Proxmox Node",
  "proxmox.vm.name": "VM",
  id: "Object",
  "pve.id": "Object ID",
  "pve.type": "Object Type",
  "pve.scope": "Scope",
  vmid: "VM ID",
  node: "Node",
  storage: "Storage",

  /*
   * --- OpenStack ---
   *
   * openstack-exporter's own labels, which the shipped templates group by, and
   * the two the agent's collector adds. `name` and `id` are shared with other
   * types and named below.
   *
   * These names are read for every monitor type, and a monitor of someone's own
   * metrics can group by `tenant_id` or `uuid` and mean anything by them. So they
   * say what the label says, and not "Project" or "Instance", which is only what
   * they mean here.
   */
  "openstack.cloud.name": "OpenStack Cloud",
  "openstack.region.name": "Region",
  // What ingest writes for a real instance's usage, and only ever means that.
  "openstack.instance.id": "Instance",
  "openstack.instance.source": "Source",
  "openstack.project.id": "Project",
  openstack_service: "Service Type",
  service_type: "Service Type",
  // What a check of an endpoint's certificate is about, beside its host.
  port: "Port",
  // What the agent's control plane jobs stamp, and what those exporters say.
  openstack_exporter_host: "Machine",
  disabledReason: "Disabled Reason",
  proxy: "Backend",
  queue: "Queue",
  vhost: "Virtual Host",
  database: "Database",
  capacity_scope: "What Fills Up",
  resourcetype: "Resource",
  capacity_name: "Name",
  availability_zone: "Zone",
  flavor: "Flavor",
  flavor_id: "Flavor ID",
  hostname: "Host",
  service: "Service",
  uuid: "UUID",
  router_id: "Router ID",
  zone_id: "Zone ID",
  zone_name: "Zone",
  container_name: "Container",
  address: "Address",
  ring: "Ring",
  network_id: "Network ID",
  network_name: "Network",
  loadbalancer_id: "Load Balancer ID",
  volume_type: "Volume Type",
  volume_backend_name: "Backend",
  tenant: "Tenant",
  tenant_id: "Tenant ID",

  /*
   * --- VMware ---
   *
   * The OTel `vcenter` receiver stamps identity as RESOURCE attributes
   * (`vcenter.host.name`, `vcenter.vm.name`, ...), which arrive here
   * `resource.`-prefixed; the agent adds `vmware.vcenter.name` on top.
   * The unprefixed spelling is registered once and covers both. The
   * second block is the receiver's DATAPOINT attributes, which a user's
   * own monitor may group by (`power_state`, `status`, `object`, ...).
   */
  "vmware.vcenter.name": "vCenter",
  "vcenter.datacenter.name": "Datacenter",
  "vcenter.cluster.name": "vSphere Cluster",
  "vcenter.host.name": "ESXi Host",
  "vcenter.vm.name": "Virtual Machine",
  "vcenter.vm.id": "VM Instance UUID",
  "vcenter.vm_template.name": "VM Template",
  "vcenter.vm_template.id": "VM Template UUID",
  "vcenter.datastore.name": "Datastore",
  "vcenter.resource_pool.name": "Resource Pool",
  "vcenter.resource_pool.inventory_path": "Resource Pool Path",
  "vcenter.virtual_app.name": "vApp",
  "vcenter.virtual_app.inventory_path": "vApp Path",
  power_state: "Power State",
  status: "Status",
  effective: "Effective",
  disk_state: "Disk State",
  disk_type: "Disk Type",
  object: "Object",
  type: "Type",
  cpu_reservation_type: "CPU Reservation Type",
  cpu_state: "CPU State",

  /*
   * --- XCP-ng ---
   *
   * The XCP-ng Agent stamps the pool (`xcp_ng.pool.id`, its UUID, and
   * `xcp_ng.pool.name`) and the Xen Orchestra it reads on the resource;
   * ingest stamps `xcp_ng.scope` and `xcp_ng.id` on every datapoint
   * (XcpNgSeriesNormalizer), which the shipped templates group by. The rest
   * are Xen Orchestra's own DATAPOINT labels. `uuid`, `power_state`,
   * `network_name` and `device` are named above.
   */
  "xcp_ng.pool.id": "XCP-ng Pool UUID",
  "xcp_ng.pool.name": "XCP-ng Pool",
  "xen_orchestra.name": "Xen Orchestra",
  "xcp_ng.scope": "Object Type",
  "xcp_ng.id": "Object UUID",
  /*
   * #10997: what the pool's alarm and backup records carry, which the
   * XcpNgEventAlertTemplates group by - the object or the job by name
   * first, the UUIDs after.
   */
  "xcp_ng.object.name": "Object",
  "xcp_ng.object.uuid": "Object UUID",
  "xcp_ng.object.type": "Object Type",
  "xcp_ng.message.name": "Message",
  "xcp_ng.alarm.variable": "Alarm",
  "xcp_ng.backup.job.name": "Backup Job",
  "xcp_ng.backup.failed_vms": "Failed VMs",
  "xcp_ng.backup.job.id": "Backup Job ID",
  host_name: "Host",
  host_id: "Host UUID",
  vm_name: "VM",
  vm_uuid: "VM UUID",
  sr_name: "Storage Repository",
  // Xen Orchestra's short id of a storage repository, on a host's disk series.
  sr: "Storage Repository",
  sr_uuid: "Storage Repository UUID",
  sr_type: "Storage Repository Type",
  vdi_name: "Virtual Disk",
  vdi_uuid: "Virtual Disk UUID",
  content_type: "Content Type",
  is_control_domain: "Control Domain",
  enabled: "Enabled",
  vif: "VIF",
  interface: "Interface",
  core: "Core",
  tags: "Tags",

  // --- Ceph ---
  "ceph.cluster.name": "Ceph Cluster",
  ceph_daemon: "Ceph Daemon",
  pool_id: "Pool",
  pool: "Pool",
  osd: "OSD",

  /*
   * --- Storage arrays ---
   *
   * Pure Storage FlashArray / FlashBlade keep object identity in DATAPOINT
   * labels (stored unprefixed): `name` on volumes, pods, directories and
   * every FlashBlade object, `host` on FlashArray hosts, `component_name`
   * on FlashArray hardware and drives, `local_pod` on pod replica links,
   * `summary` on open alerts; a Dell PowerStore names its appliances by
   * `appliance_id`. The agent stamps `storage.array.name` and
   * `storage.system` on the resource.
   */
  "storage.array.name": "Storage Array",
  "storage.system": "Storage Platform",
  name: "Name",
  host: "Host",
  component_name: "Component",
  local_pod: "Pod",
  summary: "Alert Summary",
  appliance_id: "Appliance",
  /*
   * Dell PowerScale names a node by `node` (above), a drive bay by
   * `drive` ("ps-prod-2 bay 5"), a quota by `quota` (its path, and whose
   * quota it is) and a protocol's figures by `protocol` (nfs3, smb2, ...).
   */
  drive: "Drive",
  quota: "Quota",
  protocol: "Protocol",
  /*
   * NetApp ONTAP, as NetApp Harvest labels its series: an aggregate by
   * `aggr`, a storage VM by `svm`, a volume, a LUN, a disk and a disk
   * shelf by their own names, a SnapMirror relationship by the
   * `destination_location` it copies to, and an EMS event by its
   * `message` (callhome.battery.low, ...). `message`, `component` and
   * `description` keep names that read right for any series that has them.
   */
  aggr: "Aggregate",
  svm: "SVM",
  volume: "Volume",
  lun: "LUN",
  disk: "Disk",
  shelf: "Shelf",
  destination_location: "SnapMirror Destination",
  message: "Message",
  /*
   * Dell PowerMax, as the probe's Unisphere reads label them: a storage
   * resource pool by `srp`, a storage group, an SRDF group, a director or
   * a port by `component`, and an open alert by its `description`.
   */
  srp: "Storage Resource Pool",
  storage_group: "Storage Group",
  srdf_group: "SRDF Group",
  component: "Component",
  description: "Description",
  /*
   * HPE 3PAR, Primera and Alletra 9000 (WSAPI) and HPE Alletra 6000 / Nimble
   * (Nimble OS REST API): a CPG by `cpg`, a Remote Copy group by `rcg`, a
   * Nimble replication partner by `partner`, and pools/volumes/hosts/hardware
   * by the labels above.
   */
  cpg: "CPG",
  rcg: "Remote Copy Group",
  partner: "Replication Partner",

  // --- IoT ---
  "iot.fleet.name": "Fleet",
  "device.id": "Device",
  "device.name": "Device",

  /*
   * --- Managed devices ---
   *
   * The check-ins each read of a device management connection writes
   * (ManagedDeviceCheckIn, #9835): a device by its name in the service, which
   * Esper Device Stopped Checking In groups by, one alert per device; its
   * alias and its group, for a monitor of someone's own.
   */
  "oneuptime.managed_device.name": "Device",
  "oneuptime.managed_device.alias": "Device Alias",
  "oneuptime.managed_device.group": "Device Group",
  /*
   * A device management connection itself, by its name on Managed Devices:
   * what Connection Stopped Reading groups by, one alert per connection
   * (DeviceManagementConnectionReading, #10006).
   */
  "oneuptime.managed_device.connection.name": "Connection",

  /*
   * --- Mobile apps ---
   *
   * The install OpenTelemetry Android names on its resource (#9711): what a
   * mobile app's Device Stopped Reporting groups by, one per phone or
   * kiosk the app is installed on. Beside it, what the install's spans
   * last said about its device (#9925): its name ("device.name", from
   * host.name, registered above) and its model.
   */
  "app.installation.id": "Install",
  "device.model.name": "Model",

  /*
   * --- Network events ---
   *
   * What a device's syslog and its standard traps are read into
   * (NetworkEventAttribute): which device, and what on it. A Logs monitor
   * on an event groups by these, so "Interface down" reads "Interface:
   * Gi0/1, Device: Core Switch" on its alert.
   */
  "event.device": "Device",
  "networkDevice.name": "Device",
  "network.interface.name": "Interface",
  "vpn.tunnel.name": "Tunnel",
  "network.gateway.name": "Gateway",
  "network.peer.address": "Neighbor",
  "hw.name": "Component",
  "ha.peer": "Peer",
  "ha.role": "Role",
  "user.name": "User",
  "client.mac": "Client",
  "client.address": "Client Address",
  "wifi.ssid": "Wi-Fi Network",

  /*
   * --- Databases ---
   *
   * Ingest stamps every row of a database's own telemetry with the
   * DatabaseServer it resolved to, so a monitor that groups by
   * `oneuptime.database.server.id` alerts once per database. The rest are
   * the collector receivers' own identities of one part of a database, for
   * node-, tablespace- and replica-level monitors.
   */
  "oneuptime.database.server.name": "Database",
  "oneuptime.database.server.id": "Database ID",
  "elasticsearch.node.name": "Elasticsearch Node",
  tablespace_name: "Tablespace",
  replication_client: "Replica",

  /*
   * --- Data Observability ---
   *
   * Table health (TableHealthIngest) writes one series per table, keyed by
   * `oneuptime.data.table.key` (schema.table) and stamped with the data
   * store it was read from, so a store's table monitors - one monitor per
   * store, grouped by table - alert once per table and say which.
   */
  "oneuptime.data.table.key": "Table",
  "oneuptime.data.table.schema": "Schema",
  "oneuptime.data.table.name": "Table Name",
  "oneuptime.data.table.id": "Table ID",
  "oneuptime.data.store.name": "Data Store",
  "oneuptime.data.store.id": "Data Store ID",
  // Each OpenLineage run that ends (OpenLineageIngest) is its pipeline's.
  "oneuptime.data.pipeline.name": "Pipeline",
  "oneuptime.data.pipeline.namespace": "Pipeline Namespace",
  "oneuptime.data.pipeline.id": "Pipeline ID",
  // Each Power BI dataset whose refresh failed (DataBiRefreshCheck) is its BI tool's.
  "oneuptime.data.bi.dataset.name": "Dataset",
  "oneuptime.data.bi.workspace.name": "Workspace",
  "oneuptime.data.bi.connection.name": "BI Tool",
  "oneuptime.data.bi.dataset.id": "Dataset ID",
  "oneuptime.data.bi.connection.id": "BI Tool ID",

  // --- Services / RUM / telemetry ---
  "service.name": "Service",
  "oneuptime.service.name": "Service",
  /*
   * One process/task/replica of a service. What the ServiceAlertTemplates
   * per-instance metric templates group by, so a "Thread Count Explosion"
   * alert on a 40-replica service can say which replica. (The two request
   * latency percentiles are deliberately ungrouped — they are service-level.)
   */
  "service.instance.id": "Instance",
  "service.namespace": "Service Namespace",
  "service.version": "Version",
  "deployment.environment": "Environment",
  "telemetry.sdk.language": "Language",
  "url.path": "Path",
  "http.route": "Route",
  "browser.name": "Browser",
  "os.name": "OS",
  /*
   * An Android device's API level, which the OneUptime Android agent sends
   * and the Android host templates group by: the device's Android version in
   * the alert, and the sign that its first commands are adb's (#9802).
   */
  "android.os.api_level": "Android API Level",
  region: "Region",
  "cloud.region": "Region",
  "cloud.account.id": "Cloud Account",
  "cloud.availability_zone": "Zone",
  "azuremonitor.resource_id": "Azure Resource",
  "Dimensions.InstanceId": "EC2 Instance",
  "Dimensions.DBInstanceIdentifier": "RDS Instance",
  "Dimensions.FunctionName": "Lambda Function",
  "Dimensions.LoadBalancer": "Load Balancer",
  "Dimensions.LoadBalancerName": "Load Balancer",
  project_id: "GCP Project",
  instance_id: "GCP Instance",
  database_id: "Cloud SQL Instance",
};

/*
 * Ordering. An alert title has room for a couple of identifiers, and
 * which couple it gets decides whether the title is useful: "Pod:
 * checkout-7d9f-2xk" answers "what broke", "Namespace: prod" on its own
 * does not. Lower number = more identifying = shown first and kept when
 * the title is truncated.
 *
 * Container beats Pod deliberately for container-scoped metrics: a CPU
 * *limit* is a property of one container, so when both labels are
 * present the container is the thing that breached. Scope-setting
 * labels (namespace, cluster, node) rank after the object itself - they
 * qualify the answer rather than being it.
 */
const LabelPriority: Record<string, number> = {
  "k8s.container.name": 10,
  "container.name": 10,
  "k8s.pod.name": 20,
  "k8s.deployment.name": 25,
  "k8s.statefulset.name": 25,
  "k8s.daemonset.name": 25,
  "k8s.job.name": 25,
  "k8s.cronjob.name": 25,
  "k8s.hpa.name": 25,
  "k8s.persistentvolumeclaim.name": 25,
  "k8s.volume.name": 25,
  "docker.swarm.service.name": 25,
  ceph_daemon: 25,
  pool_id: 25,
  /*
   * Storage arrays: the object that breached (a volume, file system,
   * bucket, hardware component, pod or open alert), then the host, then
   * the array that merely scopes it.
   */
  name: 25,
  component_name: 25,
  local_pod: 25,
  summary: 25,
  appliance_id: 25,
  drive: 25,
  quota: 25,
  protocol: 25,
  /*
   * ONTAP: a LUN, then the volume it is in, then the storage VM that
   * scopes them both; an aggregate, a disk, a shelf, a SnapMirror
   * destination or an EMS event is the thing itself.
   */
  lun: 25,
  volume: 27,
  svm: 35,
  aggr: 25,
  disk: 25,
  shelf: 25,
  destination_location: 25,
  message: 25,
  // PowerMax & HPE: the pool/CPG, the group/partner, the component, or the open alert.
  srp: 25,
  storage_group: 25,
  srdf_group: 25,
  cpg: 25,
  rcg: 25,
  pool: 25,
  partner: 25,
  component: 25,
  description: 25,
  host: 30,
  "device.id": 25,
  "device.name": 25,
  // A managed device first, then the name people gave it, then its group.
  "oneuptime.managed_device.name": 25,
  "oneuptime.managed_device.alias": 26,
  "oneuptime.managed_device.group": 40,
  // A connection that stopped reading: the connection is what broke.
  "oneuptime.managed_device.connection.name": 25,
  "app.installation.id": 25,
  /*
   * Network events: what the event happened to (the interface, the
   * tunnel, the neighbour) first, then the device that reported it.
   */
  "network.interface.name": 25,
  "vpn.tunnel.name": 25,
  "network.gateway.name": 25,
  "network.peer.address": 25,
  "hw.name": 25,
  "ha.peer": 25,
  "user.name": 28,
  "client.mac": 28,
  "event.device": 40,
  "networkDevice.name": 40,
  "proxmox.vm.name": 25,
  vmid: 25,
  /*
   * XCP-ng: the object that breached by its name (a VM, a virtual disk, a
   * storage repository), then the host - a host's own name, or the host a
   * VM runs on - then the object's UUID, then the pool and the Xen
   * Orchestra that merely scope it.
   */
  vm_name: 25,
  vdi_name: 25,
  sr_name: 26,
  sr: 27,
  host_name: 30,
  "xcp_ng.id": 31,
  "xcp_ng.object.name": 25,
  "xcp_ng.backup.job.name": 25,
  "xcp_ng.backup.failed_vms": 26,
  "xcp_ng.message.name": 27,
  "xcp_ng.alarm.variable": 28,
  "xcp_ng.object.uuid": 32,
  "xcp_ng.backup.job.id": 33,
  "xcp_ng.object.type": 55,
  "xcp_ng.scope": 55,
  "xcp_ng.pool.name": 75,
  "xen_orchestra.name": 80,
  "xcp_ng.pool.id": 95,
  /*
   * OpenStack: the part that breached, by the name people know it by, then the
   * region that scopes it. `uuid`, `network_id` and `tenant_id` keep the default
   * and so sit after it: they are there for the commands. A router has no other
   * name on its series, so its id is the name.
   */
  hostname: 25,
  service: 26,
  flavor: 25,
  capacity_name: 25,
  capacity_scope: 26,
  "openstack.instance.id": 25,
  network_name: 25,
  tenant: 25,
  volume_backend_name: 28,
  volume_type: 45,
  "openstack.region.name": 60,
  openstack_service: 25,
  router_id: 25,
  zone_name: 30,
  container_name: 25,
  openstack_exporter_host: 25,
  proxy: 25,
  queue: 25,
  vhost: 45,
  database: 25,
  /*
   * VMware: the object that breached first (VM / template / datastore /
   * resource pool / NIC-or-disk instance), then the host it runs on, then
   * the cluster, datacenter and vCenter that merely scope it. The instance
   * UUIDs are pushed to the end — correct, but not what a human scans for.
   */
  "vcenter.vm.name": 25,
  "vcenter.vm_template.name": 25,
  object: 26,
  "vcenter.datastore.name": 30,
  "vcenter.resource_pool.name": 30,
  "vcenter.resource_pool.inventory_path": 32,
  "vcenter.virtual_app.name": 34,
  "vcenter.virtual_app.inventory_path": 36,
  power_state: 55,
  status: 55,
  effective: 55,
  disk_state: 56,
  disk_type: 56,
  cpu_reservation_type: 56,
  cpu_state: 56,
  type: 57,
  "vcenter.host.name": 60,
  "vcenter.cluster.name": 75,
  "vcenter.datacenter.name": 78,
  "vmware.vcenter.name": 80,
  "vcenter.vm.id": 95,
  "vcenter.vm_template.id": 95,
  id: 30,
  "pve.id": 32,
  "pve.type": 55,
  "pve.scope": 90,
  mountpoint: 30,
  "systemd.unit.name": 30,
  diskPath: 30,
  "disk.path": 30,
  interfaceName: 30,
  snmpTableRow: 30,
  snmpTable: 60,
  snmpTableRowIndex: 95,
  device: 35,
  "system.device": 35,
  storage: 35,
  /*
   * Above `service.name`: the service is already named by the monitor, the
   * instance is the part the reader does not know.
   */
  "service.instance.id": 22,
  "service.name": 40,
  "oneuptime.service.name": 40,
  /*
   * Databases: the part that breached (a node, a tablespace, a replica)
   * first, then the database it belongs to. The database's id is a UUID,
   * pushed to the end with the other ids — correct, but not what a human
   * scans for.
   */
  "elasticsearch.node.name": 25,
  tablespace_name: 30,
  replication_client: 30,
  "oneuptime.database.server.name": 40,
  "oneuptime.database.server.id": 95,
  /*
   * Data Observability: the table first, then the store it lives in; the
   * ids last, with the other ids.
   */
  "oneuptime.data.table.key": 25,
  "oneuptime.data.table.name": 26,
  "oneuptime.data.table.schema": 35,
  "oneuptime.data.store.name": 40,
  "oneuptime.data.pipeline.name": 25,
  "oneuptime.data.pipeline.namespace": 35,
  "oneuptime.data.bi.dataset.name": 25,
  "oneuptime.data.bi.workspace.name": 35,
  "oneuptime.data.bi.connection.name": 40,
  "oneuptime.data.table.id": 95,
  "oneuptime.data.store.id": 95,
  "oneuptime.data.pipeline.id": 95,
  "oneuptime.data.bi.dataset.id": 95,
  "oneuptime.data.bi.connection.id": 95,
  "k8s.namespace.name": 50,
  "service.namespace": 50,
  "k8s.node.name": 60,
  "proxmox.node.name": 60,
  "docker.swarm.node.name": 60,
  node: 60,
  "host.name": 65,
  "oneuptime.host.name": 65,
  "oneuptime.docker.host.name": 65,
  "oneuptime.podman.host.name": 65,
  "k8s.cluster.name": 80,
  "docker.swarm.cluster.name": 80,
  "proxmox.cluster.name": 80,
  "openstack.cloud.name": 80,
  "ceph.cluster.name": 80,
  "storage.array.name": 80,
  "storage.system": 85,
  "iot.fleet.name": 80,
  "Dimensions.InstanceId": 25,
  "Dimensions.DBInstanceIdentifier": 25,
  "Dimensions.FunctionName": 25,
  "Dimensions.LoadBalancer": 25,
  "Dimensions.LoadBalancerName": 25,
  "azuremonitor.resource_id": 25,
  instance_id: 25,
  database_id: 25,
  "cloud.region": 75,
  "cloud.account.id": 85,
  project_id: 85,
  "k8s.pod.uid": 95,
  "container.id": 95,
  // After the device's name: a version, never what names the device.
  "android.os.api_level": 90,
};

const DefaultLabelPriority: number = 70;

/*
 * How many identifiers a title carries before it stops being scannable.
 * Three is enough for the two shapes that matter in practice -
 * container/pod/namespace and pod/namespace/node - and the full set is
 * always one click away in the description block and the alert's
 * Affected Resource table.
 */
export const MaxLabelsInTitle: number = 3;

/*
 * Longest label value the inline (title) rendering will print in full.
 *
 * Kubernetes object names go up to 253 characters, and a generated pod
 * name in a deeply-nested naming scheme really can get long. Three of
 * those would overflow the 500-character `title` column and fail the
 * alert INSERT outright - the alert would not exist at all, which is a
 * far worse outcome than a shortened name. The full value is always
 * present untruncated in the markdown block and in the alert's
 * seriesLabels.
 */
export const MaxLabelValueLengthInTitle: number = 64;

const Ellipsis: string = "...";

export interface DisplaySeriesLabel {
  // The raw ClickHouse attribute key, e.g. "resource.k8s.pod.name".
  key: string;
  // Human name, e.g. "Pod".
  name: string;
  // The label's value, already coerced to a display string.
  value: string;
}

export interface SeriesDisplayOptions {
  /*
   * What else is known about the series, shown before its identity and
   * never part of it (PerSeriesCriteriaMatch.context): a device's name
   * and model beside the install it is grouped by (#9925). A device that
   * sends no name has none here, and reads by its identity as before.
   */
  context?: JSONObject | undefined;
}

export interface InlineSummaryOptions extends SeriesDisplayOptions {
  maxLabels?: number | undefined;
  maxValueLength?: number | undefined;
}

export default class SeriesLabelDisplay {
  /*
   * Strip the ClickHouse `resource.` prefix so a resource attribute and
   * the same attribute arriving as a datapoint label resolve to one
   * entry in the tables above.
   */
  public static normalizeKey(key: string): string {
    if (key.startsWith("resource.")) {
      return key.slice("resource.".length);
    }

    return key;
  }

  /*
   * "Pod", "Container", "Node" - or, for a key nobody registered, a
   * best-effort prettified form of the key itself. An unknown key is
   * still far more useful spelled out than dropped: a user who groups
   * by `customer_id` should see "Customer Id: acme", not silence.
   */
  public static getFriendlyLabelName(key: string): string {
    const normalized: string = SeriesLabelDisplay.normalizeKey(key);

    const known: string | undefined =
      FriendlyLabelNames[normalized] || FriendlyLabelNames[key];

    if (known) {
      return known;
    }

    return SeriesLabelDisplay.prettifyKey(normalized);
  }

  private static prettifyKey(key: string): string {
    const words: Array<string> = key
      .split(/[._\-/]+/)
      .filter((part: string) => {
        return part.length > 0;
      })
      .map((part: string) => {
        return part.charAt(0).toUpperCase() + part.slice(1);
      });

    if (words.length === 0) {
      return key;
    }

    return words.join(" ");
  }

  /*
   * Whether this key has a deliberately-registered name, as opposed to
   * falling through to the prettified-key fallback.
   *
   * The fallback is right for a user's own attribute - nobody can
   * enumerate what `oneuptime.captureMetric()` might emit - but a key a
   * SHIPPED template groups by should always be registered, and there
   * is no way to tell the two apart from the returned string alone
   * (`device` prettifies to "Device", which is also its registered
   * name). The recommendation-catalog tests use this to hold that line.
   */
  public static isKnownLabelKey(key: string): boolean {
    const normalized: string = SeriesLabelDisplay.normalizeKey(key);

    return (
      FriendlyLabelNames[normalized] !== undefined ||
      FriendlyLabelNames[key] !== undefined
    );
  }

  public static getLabelPriority(key: string): number {
    const normalized: string = SeriesLabelDisplay.normalizeKey(key);

    const priority: number | undefined =
      LabelPriority[normalized] ?? LabelPriority[key];

    return priority === undefined ? DefaultLabelPriority : priority;
  }

  /*
   * Coerce one label value to the string a human should read.
   *
   * Multi-valued labels (a series grouped on an attribute that carries
   * an array) join with ", ". Objects are refused rather than
   * JSON-dumped into an alert title.
   */
  private static toDisplayValue(value: JSONValue | undefined): string {
    if (value === undefined || value === null) {
      return "";
    }

    if (Array.isArray(value)) {
      return value
        .map((entry: JSONValue) => {
          return SeriesLabelDisplay.toDisplayValue(entry);
        })
        .filter((entry: string) => {
          return entry.length > 0;
        })
        .join(", ");
    }

    if (typeof value === "object") {
      return "";
    }

    return `${value}`.trim();
  }

  /*
   * The display-ready labels for one series, most identifying first.
   *
   * Empty values are dropped, not rendered blank. A grouped series
   * always carries every group-by key - `MetricSeriesFingerprint`
   * deliberately preserves a key whose attribute was missing as `""` so
   * the fingerprint stays stable across evaluations - so without this
   * filter a pod whose node attribute happened to be absent would title
   * itself "Pod: web-1 - Node: ".
   *
   * Values that are duplicates of an already-included value are dropped
   * too: several spellings of the same identity routinely ride along
   * (`k8s.pod.name` and `resource.k8s.pod.name`, `host.name` and
   * `oneuptime.host.name`), and repeating them buys nothing.
   */
  public static getDisplayLabels(
    seriesLabels: JSONObject | undefined,
    options?: SeriesDisplayOptions | undefined,
  ): Array<DisplaySeriesLabel> {
    const identity: Array<DisplaySeriesLabel> =
      SeriesLabelDisplay.collectLabels(seriesLabels);
    const context: Array<DisplaySeriesLabel> = SeriesLabelDisplay.collectLabels(
      options?.context,
    );

    if (context.length === 0) {
      return identity;
    }

    /*
     * One list, the most identifying first, a context label before an
     * identity label of the same rank: what a person recognises the series
     * by ("Device: Store 0412, lane 3") comes before the id it is stored
     * under ("Install: 1b4e..."), and what only describes it ("Model:
     * Pixel Tablet") after both. An identity label that would read under
     * a context label's name with another value - a device grouped by its
     * id, beside the device's name - reads as the id it is, so two
     * "Device:" never sit side by side.
     */
    const contextNames: Set<string> = new Set<string>(
      context.map((label: DisplaySeriesLabel): string => {
        return label.name;
      }),
    );
    const contextValues: Set<string> = new Set<string>(
      context.map((label: DisplaySeriesLabel): string => {
        return `${label.name}\u0000${label.value}`;
      }),
    );

    const ranked: Array<{ label: DisplaySeriesLabel; isContext: boolean }> = [
      ...context.map((label: DisplaySeriesLabel) => {
        return { label: label, isContext: true };
      }),
      ...identity
        .filter((label: DisplaySeriesLabel): boolean => {
          return !contextValues.has(`${label.name}\u0000${label.value}`);
        })
        .map((label: DisplaySeriesLabel) => {
          return {
            label: contextNames.has(label.name)
              ? { ...label, name: `${label.name} ID` }
              : label,
            isContext: false,
          };
        }),
    ];

    // A stable sort: each list keeps its own order within a rank.
    ranked.sort(
      (
        a: { label: DisplaySeriesLabel; isContext: boolean },
        b: { label: DisplaySeriesLabel; isContext: boolean },
      ): number => {
        const priorityDifference: number =
          SeriesLabelDisplay.getLabelPriority(a.label.key) -
          SeriesLabelDisplay.getLabelPriority(b.label.key);

        if (priorityDifference !== 0) {
          return priorityDifference;
        }

        return Number(b.isContext) - Number(a.isContext);
      },
    );

    return ranked.map(
      (entry: { label: DisplaySeriesLabel; isContext: boolean }) => {
        return entry.label;
      },
    );
  }

  // One label map's display labels, most identifying first, deduplicated.
  private static collectLabels(
    seriesLabels: JSONObject | undefined,
  ): Array<DisplaySeriesLabel> {
    if (!seriesLabels) {
      return [];
    }

    const labels: Array<DisplaySeriesLabel> = [];
    const seenNameValuePairs: Set<string> = new Set<string>();

    const keys: Array<string> = Object.keys(seriesLabels);

    // Stable order: priority first, then key, so equal-priority keys never flip.
    keys.sort((a: string, b: string) => {
      const priorityDifference: number =
        SeriesLabelDisplay.getLabelPriority(a) -
        SeriesLabelDisplay.getLabelPriority(b);

      if (priorityDifference !== 0) {
        return priorityDifference;
      }

      return a.localeCompare(b);
    });

    for (const key of keys) {
      const value: string = SeriesLabelDisplay.toDisplayValue(
        seriesLabels[key],
      );

      if (!value) {
        continue;
      }

      const name: string = SeriesLabelDisplay.getFriendlyLabelName(key);

      const dedupeKey: string = `${name}\u0000${value}`;

      if (seenNameValuePairs.has(dedupeKey)) {
        continue;
      }

      seenNameValuePairs.add(dedupeKey);

      labels.push({ key, name, value });
    }

    return labels;
  }

  /*
   * "Pod: checkout-7d9f-2xk / Namespace: prod / Node: ip-10-0-3-14".
   *
   * Returns "" when the series carries no usable identity, so callers
   * can concatenate unconditionally.
   */
  public static buildInlineSummary(
    seriesLabels: JSONObject | undefined,
    options?: InlineSummaryOptions | undefined,
  ): string {
    return SeriesLabelDisplay.formatInlineLabels(
      SeriesLabelDisplay.getDisplayLabels(seriesLabels, options),
      options,
    );
  }

  /*
   * Display labels as one line, in the order given: the inline summary's
   * rendering, for a caller that has already picked which labels to say.
   */
  public static formatInlineLabels(
    labels: Array<DisplaySeriesLabel>,
    options?: InlineSummaryOptions | undefined,
  ): string {
    const maxLabels: number = options?.maxLabels ?? MaxLabelsInTitle;
    const maxValueLength: number =
      options?.maxValueLength ?? MaxLabelValueLengthInTitle;

    if (labels.length === 0) {
      return "";
    }

    return labels
      .slice(0, Math.max(maxLabels, 1))
      .map((label: DisplaySeriesLabel) => {
        return `${label.name}: ${SeriesLabelDisplay.truncateValue(
          label.value,
          maxValueLength,
        )}`;
      })
      .join(" | ");
  }

  private static truncateValue(value: string, maxLength: number): string {
    if (maxLength <= 0 || value.length <= maxLength) {
      return value;
    }

    /*
     * Keep the END of the value, not the start. Generated names put the
     * distinguishing part last (`checkout-7d9f-2xk`), so a head-truncated
     * `checkout-checkout-web-fro...` tells the reader nothing that the
     * rest of the alert did not already.
     */
    if (maxLength <= Ellipsis.length) {
      return value.slice(value.length - maxLength);
    }

    return `${Ellipsis}${value.slice(value.length - (maxLength - Ellipsis.length))}`;
  }

  /*
   * The same summary, prefixed with the separator used in titles, or ""
   * when there is nothing to say. Templates append this unconditionally:
   * `"[K8s] Pod CPU Saturating Container Limit{{seriesResourceSuffix}}"`.
   */
  public static buildTitleSuffix(
    seriesLabels: JSONObject | undefined,
    options?: InlineSummaryOptions | undefined,
  ): string {
    return SeriesLabelDisplay.formatTitleSuffix(
      SeriesLabelDisplay.getDisplayLabels(seriesLabels, options),
      options,
    );
  }

  /*
   * The title suffix of display labels already picked, in the order given:
   * buildTitleSuffix's, for a caller that has chosen which labels to say
   * (SeriesContextEnricher.enrichTitle, the labels a title does not name
   * yet), or "" when there is nothing to say. A title is plain text: where
   * it is placed into Markdown - a feed item, a chat message - it is placed
   * as text, escaped there.
   */
  public static formatTitleSuffix(
    labels: Array<DisplaySeriesLabel>,
    options?: InlineSummaryOptions | undefined,
  ): string {
    const summary: string = SeriesLabelDisplay.formatInlineLabels(
      labels,
      options,
    );

    if (!summary) {
      return "";
    }

    return ` - ${summary}`;
  }

  /*
   * A markdown block naming every identifier the series carries, for
   * alert/incident descriptions (which is what Slack, email and the
   * mobile push actually show).
   *
   * A label's name and value come from the telemetry itself: mdText places
   * the name as text and the value as code (writing the span around it), so
   * a backtick cannot close the span early and nothing in either is read as
   * Markdown or as a chat mention.
   */
  public static buildMarkdownBlock(
    seriesLabels: JSONObject | undefined,
    options?:
      | ({ heading?: string | undefined } & SeriesDisplayOptions)
      | undefined,
  ): string {
    const labels: Array<DisplaySeriesLabel> =
      SeriesLabelDisplay.getDisplayLabels(seriesLabels, options);

    if (labels.length === 0) {
      return "";
    }

    // A label's name is text and its value code, each placed by mdText.
    const lines: Array<MarkdownText> = labels.map(
      (label: DisplaySeriesLabel): MarkdownText => {
        return mdText`**${label.name}:** \`${label.value}\``;
      },
    );

    return mdText`**${options?.heading || "Affected resource"}**\n${FeedMarkdown.bulletList(lines)}`.toString();
  }

  /*
   * Look up one logical identity across every spelling it can arrive
   * under. Callers pass unprefixed keys ("k8s.pod.name"); both the bare
   * and the `resource.`-prefixed spelling are checked.
   */
  public static findLabelValue(
    seriesLabels: JSONObject | undefined,
    keys: ReadonlyArray<string>,
  ): string {
    if (!seriesLabels) {
      return "";
    }

    for (const key of keys) {
      for (const candidate of [key, `resource.${key}`]) {
        const value: string = SeriesLabelDisplay.toDisplayValue(
          seriesLabels[candidate],
        );

        if (value) {
          return value;
        }
      }
    }

    return "";
  }
}
