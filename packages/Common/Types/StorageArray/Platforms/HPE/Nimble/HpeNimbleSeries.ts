/*
 * HPE ALLETRA 6000 / 5000 & HPE NIMBLE STORAGE (NIMBLE OS REST API v1):
 * THE SERIES A PROBE SENDS, AND THE LABELS THEY CARRY (#11856).
 *
 * HPE Alletra 6000, HPE Alletra 5000, and HPE Nimble Storage (AF, HF, CS)
 * share Nimble OS and its native REST API v1 on HTTPS port 5392 (`/v1`). A
 * OneUptime probe logs in with a read-only `guest` account (`POST /v1/tokens`),
 * reads group/array identity, capacity, pools, volumes (including 5-minute
 * performance averages), initiator groups, controllers, disks, shelves,
 * network/FC ports, replication partners, and active alarms, deletes its
 * session token cleanly, and writes these series
 * (packages/Probe/Utils/StorageArray/HPE/Nimble).
 *
 * This file is the one place their names and labels are spelled: the probe
 * builds them from it, the extractor (Common/Server/Utils/Telemetry/
 * StorageArray/HPE/HpeNimbleExtractor) reads them with it, and the catalog,
 * kind pages and templates name them through it, so all four stay in step.
 *
 * Units follow every other storage platform here: latencies in microseconds,
 * throughput in bytes per second, capacity in bytes, percentages 0 to 100,
 * temperatures in degrees Celsius.
 *
 * This file imports nothing that leads back to the registry (see
 * StorageArrayPlatformImportsGuard.test.ts).
 */

import StorageArrayResourceKind from "../../../StorageArrayResourceKind";

export const HPE_NIMBLE_METRIC_PREFIX: string = "hpenimble_";

// Kinds specific to HPE Alletra 6000 / Nimble. Volumes, hosts, controllers, disks, shelves and ports are shared kinds.
export const HpeNimbleKind: {
  readonly Pool: "NimblePool";
  readonly ReplicationPartner: "ReplicationPartner";
} = {
  Pool: "NimblePool",
  ReplicationPartner: "ReplicationPartner",
};

// Shared kinds mapped onto Nimble OS components.
export const HPE_NIMBLE_CONTROLLER_KIND: string =
  StorageArrayResourceKind.Controller;
export const HPE_NIMBLE_DISK_KIND: string = StorageArrayResourceKind.Drive;
export const HPE_NIMBLE_SHELF_KIND: string = StorageArrayResourceKind.Hardware;
export const HPE_NIMBLE_PORT_KIND: string =
  StorageArrayResourceKind.NetworkInterface;

/*
 * The `scrape_endpoint` stamped on hpenimble_inventory_listed, one per kind
 * the collection listed in full: its count is written, and written 0 when its
 * last object is gone. `array` marks the open alarms read in full.
 */
export const HPE_NIMBLE_ENDPOINTS: {
  readonly array: "array";
  readonly pools: "pools";
  readonly volumes: "volumes";
  readonly hosts: "hosts";
  readonly controllers: "controllers";
  readonly disks: "disks";
  readonly shelves: "shelves";
  readonly ports: "ports";
  readonly replicationPartners: "replication_partners";
} = {
  array: "array",
  pools: "pools",
  volumes: "volumes",
  hosts: "hosts",
  controllers: "controllers",
  disks: "disks",
  shelves: "shelves",
  ports: "ports",
  replicationPartners: "replication_partners",
};

/*
 * Resource attribute carrying the array/group's stable identifier (leader
 * array serial number, or group ID when serial is absent). The server matches
 * StorageArray rows by it so an array renamed in OneUptime stays the same array.
 */
export const HPE_NIMBLE_ID_ATTRIBUTE: string = "hpe.nimble.group_id";

export const HPE_NIMBLE_LABELS: {
  readonly groupId: "group_id";
  readonly serialNumber: "serial_number";
  readonly arrayName: "array_name";
  readonly model: "model";
  readonly osVersion: "os_version";
  readonly arrayCount: "array_count";
  readonly scrapeEndpoint: "scrape_endpoint";
  readonly pool: "pool";
  readonly allFlash: "all_flash";
  readonly dedupeEnabled: "dedupe_enabled";
  readonly status: "status";
  readonly statusDetail: "status_detail";
  readonly volume: "volume";
  readonly provisioningType: "provisioning_type";
  readonly perfPolicy: "perf_policy";
  readonly host: "host";
  readonly protocol: "protocol";
  readonly component: "component";
  readonly diskType: "disk_type";
  readonly firmware: "firmware";
  readonly position: "position";
  readonly portType: "port_type";
  readonly inUse: "in_use";
  readonly partner: "partner";
  readonly target: "target";
  readonly partnerType: "partner_type";
  readonly paused: "paused";
  readonly alarmId: "alarm_id";
  readonly severity: "severity";
  readonly category: "category";
  readonly objectName: "object_name";
  readonly description: "description";
  readonly operation: "operation";
} = {
  groupId: "group_id",
  serialNumber: "serial_number",
  arrayName: "array_name",
  model: "model",
  osVersion: "os_version",
  arrayCount: "array_count",
  scrapeEndpoint: "scrape_endpoint",
  pool: "pool",
  allFlash: "all_flash",
  dedupeEnabled: "dedupe_enabled",
  status: "status",
  statusDetail: "status_detail",
  volume: "volume",
  provisioningType: "provisioning_type",
  perfPolicy: "perf_policy",
  host: "host",
  protocol: "protocol",
  component: "component",
  diskType: "disk_type",
  firmware: "firmware",
  position: "position",
  portType: "port_type",
  inUse: "in_use",
  partner: "partner",
  target: "target",
  partnerType: "partner_type",
  paused: "paused",
  alarmId: "alarm_id",
  severity: "severity",
  category: "category",
  objectName: "object_name",
  description: "description",
  operation: "operation",
};

// The `operation` label's values on hpenimble_array_latency_usec.
export const HPE_NIMBLE_OPERATIONS: {
  readonly read: "read";
  readonly write: "write";
} = {
  read: "read",
  write: "write",
};

export const HPE_NIMBLE_METRICS: {
  // ---- Array / Group ----
  readonly arrayInfo: string;
  readonly inventoryListed: string;
  readonly arrayCapacityBytes: string;
  readonly arrayUsedBytes: string;
  readonly arrayFreeBytes: string;
  readonly arrayUsedPercent: string;
  readonly arraySnapshotUsedBytes: string;
  readonly arrayDataReductionRatio: string;
  readonly arrayCompressionRatio: string;
  readonly arrayDedupeRatio: string;
  readonly arrayLatency: string;
  readonly arrayReadIops: string;
  readonly arrayWriteIops: string;
  readonly arrayReadThroughput: string;
  readonly arrayWriteThroughput: string;
  readonly alarmOpen: string;
  // ---- Pools ----
  readonly poolInfo: string;
  readonly poolTotalBytes: string;
  readonly poolUsedBytes: string;
  readonly poolUsedPercent: string;
  readonly poolVolumes: string;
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
  // ---- Initiator Groups (Hosts) ----
  readonly hostInfo: string;
  readonly hostInitiators: string;
  readonly hostVolumes: string;
  // ---- Controllers ----
  readonly controllerInfo: string;
  readonly controllerUnhealthy: string;
  readonly controllerTemperatureCelsius: string;
  // ---- Physical Disks ----
  readonly diskInfo: string;
  readonly diskUnhealthy: string;
  readonly diskCapacityBytes: string;
  readonly diskTemperatureCelsius: string;
  // ---- Drive Shelves ----
  readonly shelfInfo: string;
  readonly shelfUnhealthy: string;
  readonly shelfTemperatureCelsius: string;
  // ---- Network & FC Ports ----
  readonly portInfo: string;
  readonly portOffline: string;
  readonly portSpeedBytes: string;
  // ---- Replication Partners ----
  readonly partnerInfo: string;
  readonly partnerUnhealthy: string;
} = {
  arrayInfo: "hpenimble_array_info",
  inventoryListed: "hpenimble_inventory_listed",
  arrayCapacityBytes: "hpenimble_array_capacity_total_bytes",
  arrayUsedBytes: "hpenimble_array_capacity_used_bytes",
  arrayFreeBytes: "hpenimble_array_capacity_free_bytes",
  arrayUsedPercent: "hpenimble_array_capacity_used_percent",
  arraySnapshotUsedBytes: "hpenimble_array_snapshot_used_bytes",
  arrayDataReductionRatio: "hpenimble_array_data_reduction_ratio",
  arrayCompressionRatio: "hpenimble_array_compression_ratio",
  arrayDedupeRatio: "hpenimble_array_dedupe_ratio",
  arrayLatency: "hpenimble_array_latency_usec",
  arrayReadIops: "hpenimble_array_read_iops",
  arrayWriteIops: "hpenimble_array_write_iops",
  arrayReadThroughput: "hpenimble_array_read_throughput_bytes",
  arrayWriteThroughput: "hpenimble_array_write_throughput_bytes",
  alarmOpen: "hpenimble_alarm_open",

  poolInfo: "hpenimble_pool_info",
  poolTotalBytes: "hpenimble_pool_capacity_total_bytes",
  poolUsedBytes: "hpenimble_pool_capacity_used_bytes",
  poolUsedPercent: "hpenimble_pool_capacity_used_percent",
  poolVolumes: "hpenimble_pool_volumes",

  volumeInfo: "hpenimble_volume_info",
  volumeCapacityBytes: "hpenimble_volume_capacity_bytes",
  volumeUsedBytes: "hpenimble_volume_used_bytes",
  volumeSnapshotUsedBytes: "hpenimble_volume_snapshot_used_bytes",
  volumeDataReductionRatio: "hpenimble_volume_data_reduction_ratio",
  volumeReadLatency: "hpenimble_volume_read_latency_usec",
  volumeWriteLatency: "hpenimble_volume_write_latency_usec",
  volumeReadIops: "hpenimble_volume_read_iops",
  volumeWriteIops: "hpenimble_volume_write_iops",
  volumeReadThroughput: "hpenimble_volume_read_throughput_bytes",
  volumeWriteThroughput: "hpenimble_volume_write_throughput_bytes",

  hostInfo: "hpenimble_host_info",
  hostInitiators: "hpenimble_host_initiators",
  hostVolumes: "hpenimble_host_volumes",

  controllerInfo: "hpenimble_controller_info",
  controllerUnhealthy: "hpenimble_controller_unhealthy",
  controllerTemperatureCelsius: "hpenimble_controller_temperature_celsius",

  diskInfo: "hpenimble_disk_info",
  diskUnhealthy: "hpenimble_disk_unhealthy",
  diskCapacityBytes: "hpenimble_disk_capacity_bytes",
  diskTemperatureCelsius: "hpenimble_disk_temperature_celsius",

  shelfInfo: "hpenimble_shelf_info",
  shelfUnhealthy: "hpenimble_shelf_unhealthy",
  shelfTemperatureCelsius: "hpenimble_shelf_temperature_celsius",

  portInfo: "hpenimble_port_info",
  portOffline: "hpenimble_port_offline",
  portSpeedBytes: "hpenimble_port_speed_bytes",

  partnerInfo: "hpenimble_partner_info",
  partnerUnhealthy: "hpenimble_partner_unhealthy",
};

/*
 * Series the extractor reads into the inventory and array snapshot
 * (StorageArrayPlatform.snapshotMetricNames). All other series stay in
 * ClickHouse for charts and alerts.
 */
export const HPE_NIMBLE_SNAPSHOT_METRIC_NAMES: ReadonlyArray<string> = [
  HPE_NIMBLE_METRICS.arrayInfo,
  HPE_NIMBLE_METRICS.inventoryListed,
  HPE_NIMBLE_METRICS.arrayCapacityBytes,
  HPE_NIMBLE_METRICS.arrayUsedBytes,
  HPE_NIMBLE_METRICS.arrayFreeBytes,
  HPE_NIMBLE_METRICS.arrayUsedPercent,
  HPE_NIMBLE_METRICS.arrayDataReductionRatio,
  HPE_NIMBLE_METRICS.alarmOpen,
  HPE_NIMBLE_METRICS.poolInfo,
  HPE_NIMBLE_METRICS.poolTotalBytes,
  HPE_NIMBLE_METRICS.poolUsedBytes,
  HPE_NIMBLE_METRICS.poolVolumes,
  HPE_NIMBLE_METRICS.volumeInfo,
  HPE_NIMBLE_METRICS.volumeCapacityBytes,
  HPE_NIMBLE_METRICS.volumeUsedBytes,
  HPE_NIMBLE_METRICS.volumeDataReductionRatio,
  HPE_NIMBLE_METRICS.volumeReadLatency,
  HPE_NIMBLE_METRICS.volumeWriteLatency,
  HPE_NIMBLE_METRICS.volumeReadIops,
  HPE_NIMBLE_METRICS.volumeWriteIops,
  HPE_NIMBLE_METRICS.volumeReadThroughput,
  HPE_NIMBLE_METRICS.volumeWriteThroughput,
  HPE_NIMBLE_METRICS.hostInfo,
  HPE_NIMBLE_METRICS.hostInitiators,
  HPE_NIMBLE_METRICS.hostVolumes,
  HPE_NIMBLE_METRICS.controllerInfo,
  HPE_NIMBLE_METRICS.controllerTemperatureCelsius,
  HPE_NIMBLE_METRICS.diskInfo,
  HPE_NIMBLE_METRICS.diskCapacityBytes,
  HPE_NIMBLE_METRICS.diskTemperatureCelsius,
  HPE_NIMBLE_METRICS.shelfInfo,
  HPE_NIMBLE_METRICS.shelfTemperatureCelsius,
  HPE_NIMBLE_METRICS.portInfo,
  HPE_NIMBLE_METRICS.portSpeedBytes,
  HPE_NIMBLE_METRICS.partnerInfo,
];
