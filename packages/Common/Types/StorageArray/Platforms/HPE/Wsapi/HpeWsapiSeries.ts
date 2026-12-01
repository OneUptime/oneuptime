/*
 * HPE 3PAR / PRIMERA / ALLETRA 9000 (WSAPI): THE SERIES A PROBE SENDS, AND
 * THE LABELS THEY CARRY (#11842).
 *
 * HPE 3PAR StoreServ, HPE Primera, and HPE Alletra 9000 (plus Alletra Storage
 * MP where WSAPI is exposed) all share the HPE Web Services API (WSAPI v1,
 * `/api/v1`). A OneUptime probe logs in with a read-only `browse` user, reads
 * the array's system, capacity, CPGs, virtual volumes, hosts, controller
 * nodes, physical drives, ports, Remote Copy groups, active alerts and System
 * Reporter performance, logs out cleanly, and writes these series
 * (packages/Probe/Utils/StorageArray/HPE/Wsapi).
 *
 * This file is the one place their names and labels are spelled: the probe
 * builds them from it, the extractor (Common/Server/Utils/Telemetry/
 * StorageArray/HPE/HpeWsapiExtractor) reads them with it, and the catalog,
 * kind pages and templates name them through it, so all four stay in step.
 *
 * Units follow every other storage platform here: latencies in microseconds,
 * throughput in bytes per second, capacity in bytes, percentages 0 to 100.
 *
 * This file imports nothing that leads back to the registry (see
 * StorageArrayPlatformImportsGuard.test.ts).
 */

import StorageArrayResourceKind from "../../../StorageArrayResourceKind";

export const HPE_WSAPI_METRIC_PREFIX: string = "hpewsapi_";

// Kinds specific to HPE 3PAR / Primera / Alletra. Volumes, hosts, nodes, drives and ports are shared kinds.
export const HpeWsapiKind: {
  readonly Cpg: "Cpg";
  readonly RemoteCopyGroup: "RemoteCopyGroup";
} = {
  Cpg: "Cpg",
  RemoteCopyGroup: "RemoteCopyGroup",
};

// Shared kinds mapped onto HPE's components.
export const HPE_WSAPI_NODE_KIND: string = StorageArrayResourceKind.Controller;
export const HPE_WSAPI_DISK_KIND: string = StorageArrayResourceKind.Drive;
export const HPE_WSAPI_PORT_KIND: string =
  StorageArrayResourceKind.NetworkInterface;

/*
 * The `scrape_endpoint` stamped on hpewsapi_inventory_listed, one per kind
 * the collection listed in full: its count is written, and written 0 when its
 * last object is gone. `array` marks the open alerts read in full.
 */
export const HPE_WSAPI_ENDPOINTS: {
  readonly array: "array";
  readonly cpgs: "cpgs";
  readonly volumes: "volumes";
  readonly hosts: "hosts";
  readonly nodes: "nodes";
  readonly disks: "disks";
  readonly ports: "ports";
  readonly remoteCopyGroups: "remote_copy_groups";
} = {
  array: "array",
  cpgs: "cpgs",
  volumes: "volumes",
  hosts: "hosts",
  nodes: "nodes",
  disks: "disks",
  ports: "ports",
  remoteCopyGroups: "remote_copy_groups",
};

/*
 * Resource attribute carrying the array's own identifier (serial number, or
 * system ID / name when serial is absent). The server matches StorageArray
 * rows by it so an array renamed in OneUptime stays the same array.
 */
export const HPE_WSAPI_SERIAL_ATTRIBUTE: string = "hpe.wsapi.serial_number";

export const HPE_WSAPI_LABELS: {
  readonly serialNumber: "serial_number";
  readonly arrayName: "array_name";
  readonly model: "model";
  readonly systemVersion: "system_version";
  readonly wsapiVersion: "wsapi_version";
  readonly scrapeEndpoint: "scrape_endpoint";
  readonly cpg: "cpg";
  readonly domain: "domain";
  readonly raidType: "raid_type";
  readonly diskType: "disk_type";
  readonly status: "status";
  readonly statusDetail: "status_detail";
  readonly volume: "volume";
  readonly wwn: "wwn";
  readonly provisioningType: "provisioning_type";
  readonly host: "host";
  readonly persona: "persona";
  readonly os: "os";
  readonly node: "node";
  readonly isMaster: "is_master";
  readonly disk: "disk";
  readonly position: "position";
  readonly manufacturer: "manufacturer";
  readonly firmware: "firmware";
  readonly port: "port";
  readonly component: "component";
  readonly protocol: "protocol";
  readonly mode: "mode";
  readonly portType: "port_type";
  readonly failoverState: "failover_state";
  readonly inUse: "in_use";
  readonly rcg: "rcg";
  readonly target: "target";
  readonly role: "role";
  readonly syncStatus: "sync_status";
  readonly alertId: "alert_id";
  readonly severity: "severity";
  readonly messageCode: "message_code";
  readonly description: "description";
  readonly operation: "operation";
} = {
  serialNumber: "serial_number",
  arrayName: "array_name",
  model: "model",
  systemVersion: "system_version",
  wsapiVersion: "wsapi_version",
  scrapeEndpoint: "scrape_endpoint",
  cpg: "cpg",
  domain: "domain",
  raidType: "raid_type",
  diskType: "disk_type",
  status: "status",
  statusDetail: "status_detail",
  volume: "volume",
  wwn: "wwn",
  provisioningType: "provisioning_type",
  host: "host",
  persona: "persona",
  os: "os",
  node: "node",
  isMaster: "is_master",
  disk: "disk",
  position: "position",
  manufacturer: "manufacturer",
  firmware: "firmware",
  port: "port",
  component: "component",
  protocol: "protocol",
  mode: "mode",
  portType: "port_type",
  failoverState: "failover_state",
  inUse: "in_use",
  rcg: "rcg",
  target: "target",
  role: "role",
  syncStatus: "sync_status",
  alertId: "alert_id",
  severity: "severity",
  messageCode: "message_code",
  description: "description",
  operation: "operation",
};

// The `operation` label's values on hpewsapi_array_latency_usec.
export const HPE_WSAPI_OPERATIONS: {
  readonly read: "read";
  readonly write: "write";
} = {
  read: "read",
  write: "write",
};

export const HPE_WSAPI_METRICS: {
  // ---- Array ----
  readonly arrayInfo: string;
  readonly inventoryListed: string;
  readonly arrayCapacityBytes: string;
  readonly arrayUsedBytes: string;
  readonly arrayFreeBytes: string;
  readonly arrayFailedBytes: string;
  readonly arrayUsedPercent: string;
  readonly arrayDataReductionRatio: string;
  readonly arrayCompactionRatio: string;
  readonly arrayPerformanceCollection: string;
  readonly arrayLatency: string;
  readonly arrayReadIops: string;
  readonly arrayWriteIops: string;
  readonly arrayReadThroughput: string;
  readonly arrayWriteThroughput: string;
  readonly arrayCpuPercent: string;
  readonly alertOpen: string;
  // ---- CPGs ----
  readonly cpgInfo: string;
  readonly cpgNotNormal: string;
  readonly cpgTotalBytes: string;
  readonly cpgUsedBytes: string;
  readonly cpgGrowthLimitBytes: string;
  readonly cpgUsedPercent: string;
  readonly cpgVolumes: string;
  // ---- Volumes ----
  readonly volumeInfo: string;
  readonly volumeCapacityBytes: string;
  readonly volumeUsedBytes: string;
  readonly volumeSnapshotUsedBytes: string;
  readonly volumeDataReductionRatio: string;
  readonly volumeReadLatency: string;
  readonly volumeWriteLatency: string;
  readonly volumeReadIops: string;
  readonly volumeWriteIops: string;
  readonly volumeReadThroughput: string;
  readonly volumeWriteThroughput: string;
  // ---- Hosts ----
  readonly hostInfo: string;
  readonly hostActivePaths: string;
  readonly hostVluns: string;
  // ---- Controller Nodes ----
  readonly nodeInfo: string;
  readonly nodeOffline: string;
  readonly nodeCpuPercent: string;
  // ---- Physical Disks (Drives) ----
  readonly diskInfo: string;
  readonly diskUnhealthy: string;
  readonly diskCapacityBytes: string;
  readonly diskTemperatureCelsius: string;
  // ---- Ports ----
  readonly portInfo: string;
  readonly portOffline: string;
  readonly portSpeedBytes: string;
  readonly portReadThroughput: string;
  readonly portWriteThroughput: string;
  readonly portIops: string;
  readonly portBusyPercent: string;
  // ---- Remote Copy Groups ----
  readonly rcgInfo: string;
  readonly rcgNotHealthy: string;
  readonly rcgVolumes: string;
} = {
  arrayInfo: "hpewsapi_array_info",
  inventoryListed: "hpewsapi_inventory_listed",
  arrayCapacityBytes: "hpewsapi_array_capacity_total_bytes",
  arrayUsedBytes: "hpewsapi_array_capacity_used_bytes",
  arrayFreeBytes: "hpewsapi_array_capacity_free_bytes",
  arrayFailedBytes: "hpewsapi_array_capacity_failed_bytes",
  arrayUsedPercent: "hpewsapi_array_capacity_used_percent",
  arrayDataReductionRatio: "hpewsapi_array_data_reduction_ratio",
  arrayCompactionRatio: "hpewsapi_array_compaction_ratio",
  arrayPerformanceCollection: "hpewsapi_array_performance_collection",
  arrayLatency: "hpewsapi_array_latency_usec",
  arrayReadIops: "hpewsapi_array_read_iops",
  arrayWriteIops: "hpewsapi_array_write_iops",
  arrayReadThroughput: "hpewsapi_array_read_throughput_bytes",
  arrayWriteThroughput: "hpewsapi_array_write_throughput_bytes",
  arrayCpuPercent: "hpewsapi_array_cpu_busy_percent",
  alertOpen: "hpewsapi_alert_open",

  cpgInfo: "hpewsapi_cpg_info",
  cpgNotNormal: "hpewsapi_cpg_not_normal",
  cpgTotalBytes: "hpewsapi_cpg_capacity_total_bytes",
  cpgUsedBytes: "hpewsapi_cpg_capacity_used_bytes",
  cpgGrowthLimitBytes: "hpewsapi_cpg_growth_limit_bytes",
  cpgUsedPercent: "hpewsapi_cpg_capacity_used_percent",
  cpgVolumes: "hpewsapi_cpg_volumes",

  volumeInfo: "hpewsapi_volume_info",
  volumeCapacityBytes: "hpewsapi_volume_capacity_bytes",
  volumeUsedBytes: "hpewsapi_volume_used_bytes",
  volumeSnapshotUsedBytes: "hpewsapi_volume_snapshot_used_bytes",
  volumeDataReductionRatio: "hpewsapi_volume_data_reduction_ratio",
  volumeReadLatency: "hpewsapi_volume_read_latency_usec",
  volumeWriteLatency: "hpewsapi_volume_write_latency_usec",
  volumeReadIops: "hpewsapi_volume_read_iops",
  volumeWriteIops: "hpewsapi_volume_write_iops",
  volumeReadThroughput: "hpewsapi_volume_read_throughput_bytes",
  volumeWriteThroughput: "hpewsapi_volume_write_throughput_bytes",

  hostInfo: "hpewsapi_host_info",
  hostActivePaths: "hpewsapi_host_active_paths",
  hostVluns: "hpewsapi_host_vluns",

  nodeInfo: "hpewsapi_node_info",
  nodeOffline: "hpewsapi_node_offline",
  nodeCpuPercent: "hpewsapi_node_cpu_busy_percent",

  diskInfo: "hpewsapi_disk_info",
  diskUnhealthy: "hpewsapi_disk_unhealthy",
  diskCapacityBytes: "hpewsapi_disk_capacity_bytes",
  diskTemperatureCelsius: "hpewsapi_disk_temperature_celsius",

  portInfo: "hpewsapi_port_info",
  portOffline: "hpewsapi_port_offline",
  portSpeedBytes: "hpewsapi_port_speed_bytes",
  portReadThroughput: "hpewsapi_port_read_throughput_bytes",
  portWriteThroughput: "hpewsapi_port_write_throughput_bytes",
  portIops: "hpewsapi_port_iops",
  portBusyPercent: "hpewsapi_port_busy_percent",

  rcgInfo: "hpewsapi_rcg_info",
  rcgNotHealthy: "hpewsapi_rcg_not_healthy",
  rcgVolumes: "hpewsapi_rcg_volumes",
};

/*
 * Series the extractor reads into the inventory and array snapshot
 * (StorageArrayPlatform.snapshotMetricNames). All other series stay in
 * ClickHouse for charts and alerts.
 */
export const HPE_WSAPI_SNAPSHOT_METRIC_NAMES: ReadonlyArray<string> = [
  HPE_WSAPI_METRICS.arrayInfo,
  HPE_WSAPI_METRICS.inventoryListed,
  HPE_WSAPI_METRICS.arrayCapacityBytes,
  HPE_WSAPI_METRICS.arrayUsedBytes,
  HPE_WSAPI_METRICS.arrayFreeBytes,
  HPE_WSAPI_METRICS.arrayUsedPercent,
  HPE_WSAPI_METRICS.arrayDataReductionRatio,
  HPE_WSAPI_METRICS.alertOpen,
  HPE_WSAPI_METRICS.cpgInfo,
  HPE_WSAPI_METRICS.cpgTotalBytes,
  HPE_WSAPI_METRICS.cpgUsedBytes,
  HPE_WSAPI_METRICS.cpgGrowthLimitBytes,
  HPE_WSAPI_METRICS.cpgVolumes,
  HPE_WSAPI_METRICS.volumeInfo,
  HPE_WSAPI_METRICS.volumeCapacityBytes,
  HPE_WSAPI_METRICS.volumeUsedBytes,
  HPE_WSAPI_METRICS.volumeDataReductionRatio,
  HPE_WSAPI_METRICS.volumeReadLatency,
  HPE_WSAPI_METRICS.volumeWriteLatency,
  HPE_WSAPI_METRICS.volumeReadIops,
  HPE_WSAPI_METRICS.volumeWriteIops,
  HPE_WSAPI_METRICS.volumeReadThroughput,
  HPE_WSAPI_METRICS.volumeWriteThroughput,
  HPE_WSAPI_METRICS.hostInfo,
  HPE_WSAPI_METRICS.hostActivePaths,
  HPE_WSAPI_METRICS.hostVluns,
  HPE_WSAPI_METRICS.nodeInfo,
  HPE_WSAPI_METRICS.nodeCpuPercent,
  HPE_WSAPI_METRICS.diskInfo,
  HPE_WSAPI_METRICS.diskCapacityBytes,
  HPE_WSAPI_METRICS.diskTemperatureCelsius,
  HPE_WSAPI_METRICS.portInfo,
  HPE_WSAPI_METRICS.portSpeedBytes,
  HPE_WSAPI_METRICS.portReadThroughput,
  HPE_WSAPI_METRICS.portWriteThroughput,
  HPE_WSAPI_METRICS.rcgInfo,
  HPE_WSAPI_METRICS.rcgVolumes,
];
