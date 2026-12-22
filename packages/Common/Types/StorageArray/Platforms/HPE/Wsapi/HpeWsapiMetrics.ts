import { StorageArrayResourceScope } from "../../../../Monitor/MonitorStepStorageArrayMonitor";
import MetricsAggregationType from "../../../../Metrics/MetricsAggregationType";
import { translationKey } from "../../../../Translator";
import StorageSystem from "../../../StorageSystem";
import {
  StorageArrayMetricCategory,
  StorageArrayMetricDefinition,
} from "../../../StorageArrayPlatform";
import {
  HPE_WSAPI_LABELS,
  HPE_WSAPI_METRICS,
  HPE_WSAPI_OPERATIONS,
} from "./HpeWsapiSeries";

/*
 * The HPE 3PAR / Primera / Alletra 9000 metric catalog: what a monitor's
 * metric picker offers, the unit each series is read in, and the charts'
 * labels.
 *
 * Every series is written by a OneUptime probe from the array's Web Services
 * API (WSAPI v1). Latency is converted to microseconds, throughput to bytes
 * per second, and capacity to bytes.
 *
 * Ids are stored on dashboards and monitors: never change one.
 */
const HPE: Array<StorageSystem> = [StorageSystem.Hpe3par];

function entry(data: {
  id: string;
  friendlyName: string;
  description: string;
  metricName: string;
  category: StorageArrayMetricCategory;
  unit: string;
  scope?: StorageArrayResourceScope | undefined;
  objectLabel?: string | undefined;
  attributes?: Record<string, string> | undefined;
  aggregation?: MetricsAggregationType | undefined;
}): StorageArrayMetricDefinition {
  return {
    id: data.id,
    friendlyName: data.friendlyName,
    description: data.description,
    metricName: data.metricName,
    attributes: data.attributes,
    category: data.category,
    storageSystems: HPE,
    defaultAggregation: data.aggregation || MetricsAggregationType.Max,
    defaultResourceScope: data.scope || StorageArrayResourceScope.Array,
    objectLabel: data.objectLabel,
    unit: data.unit,
  };
}

export const HPE_WSAPI_METRIC_IDS: {
  readonly alertsOpen: string;
  readonly performanceCollection: string;
  readonly capacityUsedPercent: string;
  readonly capacityTotal: string;
  readonly capacityUsed: string;
  readonly capacityFree: string;
  readonly capacityFailed: string;
  readonly dataReduction: string;
  readonly compactionRatio: string;
  readonly cpgNotNormal: string;
  readonly cpgUsedPercent: string;
  readonly cpgUsed: string;
  readonly cpgTotal: string;
  readonly readLatency: string;
  readonly writeLatency: string;
  readonly readIops: string;
  readonly writeIops: string;
  readonly readThroughput: string;
  readonly writeThroughput: string;
  readonly arrayCpuPercent: string;
  readonly volumeReadLatency: string;
  readonly volumeWriteLatency: string;
  readonly volumeReadIops: string;
  readonly volumeWriteIops: string;
  readonly volumeReadThroughput: string;
  readonly volumeWriteThroughput: string;
  readonly volumeUsed: string;
  readonly hostActivePaths: string;
  readonly nodeOffline: string;
  readonly nodeCpuPercent: string;
  readonly diskUnhealthy: string;
  readonly diskTemperature: string;
  readonly portOffline: string;
  readonly portBusy: string;
  readonly portIops: string;
  readonly portReadThroughput: string;
  readonly portWriteThroughput: string;
  readonly rcgNotHealthy: string;
} = {
  alertsOpen: "hpewsapi-alerts-open",
  performanceCollection: "hpewsapi-array-performance-collection",
  capacityUsedPercent: "hpewsapi-array-capacity-used-percent",
  capacityTotal: "hpewsapi-array-capacity-total",
  capacityUsed: "hpewsapi-array-capacity-used",
  capacityFree: "hpewsapi-array-capacity-free",
  capacityFailed: "hpewsapi-array-capacity-failed",
  dataReduction: "hpewsapi-array-data-reduction",
  compactionRatio: "hpewsapi-array-compaction-ratio",
  cpgNotNormal: "hpewsapi-cpg-not-normal",
  cpgUsedPercent: "hpewsapi-cpg-capacity-used-percent",
  cpgUsed: "hpewsapi-cpg-capacity-used",
  cpgTotal: "hpewsapi-cpg-capacity-total",
  readLatency: "hpewsapi-array-read-latency",
  writeLatency: "hpewsapi-array-write-latency",
  readIops: "hpewsapi-array-read-iops",
  writeIops: "hpewsapi-array-write-iops",
  readThroughput: "hpewsapi-array-read-throughput",
  writeThroughput: "hpewsapi-array-write-throughput",
  arrayCpuPercent: "hpewsapi-array-cpu-busy",
  volumeReadLatency: "hpewsapi-volume-read-latency",
  volumeWriteLatency: "hpewsapi-volume-write-latency",
  volumeReadIops: "hpewsapi-volume-read-iops",
  volumeWriteIops: "hpewsapi-volume-write-iops",
  volumeReadThroughput: "hpewsapi-volume-read-throughput",
  volumeWriteThroughput: "hpewsapi-volume-write-throughput",
  volumeUsed: "hpewsapi-volume-used",
  hostActivePaths: "hpewsapi-host-active-paths",
  nodeOffline: "hpewsapi-node-offline",
  nodeCpuPercent: "hpewsapi-node-cpu-busy",
  diskUnhealthy: "hpewsapi-disk-unhealthy",
  diskTemperature: "hpewsapi-disk-temperature",
  portOffline: "hpewsapi-port-offline",
  portBusy: "hpewsapi-port-busy",
  portIops: "hpewsapi-port-iops",
  portReadThroughput: "hpewsapi-port-read-throughput",
  portWriteThroughput: "hpewsapi-port-write-throughput",
  rcgNotHealthy: "hpewsapi-rcg-not-healthy",
};

const IDS: typeof HPE_WSAPI_METRIC_IDS = HPE_WSAPI_METRIC_IDS;
const M: typeof HPE_WSAPI_METRICS = HPE_WSAPI_METRICS;
const L: typeof HPE_WSAPI_LABELS = HPE_WSAPI_LABELS;

const HPE_WSAPI_METRIC_DEFINITIONS: Array<StorageArrayMetricDefinition> = [
  // ---------------- Array Health ----------------
  entry({
    id: IDS.alertsOpen,
    friendlyName: translationKey("Open HPE Array Alerts"),
    description: translationKey(
      "One series per open unacknowledged alert the array reports over WSAPI (value 1), Minor or worse. Its severity label is critical (Fatal, Critical, Major) or warning (Minor, Degraded), with component, message_code and description labels.",
    ),
    metricName: M.alertOpen,
    category: "Array Health",
    unit: "count",
  }),
  entry({
    id: IDS.performanceCollection,
    friendlyName: translationKey("System Reporter Performance Available"),
    description: translationKey(
      "1 when System Reporter high-resolution performance data was read from the array, 0 when System Reporter is unavailable or returned no samples.",
    ),
    metricName: M.arrayPerformanceCollection,
    category: "Array Health",
    unit: "count",
    aggregation: MetricsAggregationType.Min,
  }),
  entry({
    id: IDS.cpgNotNormal,
    friendlyName: translationKey("CPG Degraded or Failed"),
    description: translationKey(
      "One series per Common Provisioning Group whose state is degraded or failed (value 1), by its cpg label. Absent while every CPG is normal.",
    ),
    metricName: M.cpgNotNormal,
    category: "Array Health",
    unit: "count",
    objectLabel: L.cpg,
  }),

  // ---------------- Capacity ----------------
  entry({
    id: IDS.capacityUsedPercent,
    friendlyName: translationKey("Capacity Used (%)"),
    description: translationKey(
      "Share of the array's total usable capacity currently allocated, in percent.",
    ),
    metricName: M.arrayUsedPercent,
    category: "Capacity",
    unit: "%",
  }),
  entry({
    id: IDS.capacityTotal,
    friendlyName: translationKey("Total Capacity"),
    description: translationKey(
      "Total capacity of the array across all drive tiers, in bytes.",
    ),
    metricName: M.arrayCapacityBytes,
    category: "Capacity",
    unit: "bytes",
  }),
  entry({
    id: IDS.capacityUsed,
    friendlyName: translationKey("Allocated Capacity"),
    description: translationKey(
      "Allocated capacity on the array across volumes, CPGs and system metadata, in bytes.",
    ),
    metricName: M.arrayUsedBytes,
    category: "Capacity",
    unit: "bytes",
  }),
  entry({
    id: IDS.capacityFree,
    friendlyName: translationKey("Free Capacity"),
    description: translationKey(
      "Unallocated free capacity remaining on the array, in bytes.",
    ),
    metricName: M.arrayFreeBytes,
    category: "Capacity",
    unit: "bytes",
    aggregation: MetricsAggregationType.Min,
  }),
  entry({
    id: IDS.capacityFailed,
    friendlyName: translationKey("Failed Capacity"),
    description: translationKey(
      "Physical capacity unavailable due to failed drives or chunklets, in bytes.",
    ),
    metricName: M.arrayFailedBytes,
    category: "Capacity",
    unit: "bytes",
  }),
  entry({
    id: IDS.dataReduction,
    friendlyName: translationKey("Data Reduction Ratio"),
    description: translationKey(
      "Combined deduplication and compression ratio reported by the array.",
    ),
    metricName: M.arrayDataReductionRatio,
    category: "Capacity",
    unit: "ratio",
    aggregation: MetricsAggregationType.Avg,
  }),
  entry({
    id: IDS.compactionRatio,
    friendlyName: translationKey("Compaction Ratio"),
    description: translationKey(
      "Thin provisioning and zero-detection compaction ratio reported by the array.",
    ),
    metricName: M.arrayCompactionRatio,
    category: "Capacity",
    unit: "ratio",
    aggregation: MetricsAggregationType.Avg,
  }),
  entry({
    id: IDS.cpgUsedPercent,
    friendlyName: translationKey("CPG Growth Limit Used (%)"),
    description: translationKey(
      "Share of each Common Provisioning Group's growth limit (or allocated pool size) currently used, in percent, by its cpg label.",
    ),
    metricName: M.cpgUsedPercent,
    category: "Capacity",
    unit: "%",
    objectLabel: L.cpg,
  }),
  entry({
    id: IDS.cpgUsed,
    friendlyName: translationKey("CPG Space Used"),
    description: translationKey(
      "Space used in each Common Provisioning Group across user, snapshot and admin allocations, in bytes, by its cpg label.",
    ),
    metricName: M.cpgUsedBytes,
    category: "Capacity",
    unit: "bytes",
    objectLabel: L.cpg,
  }),
  entry({
    id: IDS.cpgTotal,
    friendlyName: translationKey("CPG Total Allocated"),
    description: translationKey(
      "Total space allocated to each Common Provisioning Group, in bytes, by its cpg label.",
    ),
    metricName: M.cpgTotalBytes,
    category: "Capacity",
    unit: "bytes",
    objectLabel: L.cpg,
  }),

  // ---------------- Performance ----------------
  entry({
    id: IDS.readLatency,
    friendlyName: translationKey("Read Latency"),
    description: translationKey(
      "IOPS-weighted average host read service time across the array, in microseconds, from System Reporter (operation read).",
    ),
    metricName: M.arrayLatency,
    attributes: { [L.operation]: HPE_WSAPI_OPERATIONS.read },
    category: "Performance",
    unit: "µs",
  }),
  entry({
    id: IDS.writeLatency,
    friendlyName: translationKey("Write Latency"),
    description: translationKey(
      "IOPS-weighted average host write service time across the array, in microseconds, from System Reporter (operation write).",
    ),
    metricName: M.arrayLatency,
    attributes: { [L.operation]: HPE_WSAPI_OPERATIONS.write },
    category: "Performance",
    unit: "µs",
  }),
  entry({
    id: IDS.readIops,
    friendlyName: translationKey("Read IOPS"),
    description: translationKey(
      "Total host read operations per second across the array, from System Reporter.",
    ),
    metricName: M.arrayReadIops,
    category: "Performance",
    unit: "ops/s",
  }),
  entry({
    id: IDS.writeIops,
    friendlyName: translationKey("Write IOPS"),
    description: translationKey(
      "Total host write operations per second across the array, from System Reporter.",
    ),
    metricName: M.arrayWriteIops,
    category: "Performance",
    unit: "ops/s",
  }),
  entry({
    id: IDS.readThroughput,
    friendlyName: translationKey("Read Throughput"),
    description: translationKey(
      "Bytes per second hosts read from the array, from System Reporter.",
    ),
    metricName: M.arrayReadThroughput,
    category: "Performance",
    unit: "bytes/s",
  }),
  entry({
    id: IDS.writeThroughput,
    friendlyName: translationKey("Write Throughput"),
    description: translationKey(
      "Bytes per second hosts write to the array, from System Reporter.",
    ),
    metricName: M.arrayWriteThroughput,
    category: "Performance",
    unit: "bytes/s",
  }),
  entry({
    id: IDS.arrayCpuPercent,
    friendlyName: translationKey("Controller CPU Busy (%)"),
    description: translationKey(
      "Peak controller node CPU utilization across the array, in percent, from System Reporter.",
    ),
    metricName: M.arrayCpuPercent,
    category: "Performance",
    unit: "%",
  }),

  // ---------------- Volumes ----------------
  entry({
    id: IDS.volumeReadLatency,
    friendlyName: translationKey("Volume Read Latency"),
    description: translationKey(
      "Average read service time for each virtual volume, in microseconds, by its volume label.",
    ),
    metricName: M.volumeReadLatency,
    category: "Volumes",
    unit: "µs",
    scope: StorageArrayResourceScope.Volume,
  }),
  entry({
    id: IDS.volumeWriteLatency,
    friendlyName: translationKey("Volume Write Latency"),
    description: translationKey(
      "Average write service time for each virtual volume, in microseconds, by its volume label.",
    ),
    metricName: M.volumeWriteLatency,
    category: "Volumes",
    unit: "µs",
    scope: StorageArrayResourceScope.Volume,
  }),
  entry({
    id: IDS.volumeReadIops,
    friendlyName: translationKey("Volume Read IOPS"),
    description: translationKey(
      "Read I/Os per second for each virtual volume, by its volume label.",
    ),
    metricName: M.volumeReadIops,
    category: "Volumes",
    unit: "ops/s",
    scope: StorageArrayResourceScope.Volume,
  }),
  entry({
    id: IDS.volumeWriteIops,
    friendlyName: translationKey("Volume Write IOPS"),
    description: translationKey(
      "Write I/Os per second for each virtual volume, by its volume label.",
    ),
    metricName: M.volumeWriteIops,
    category: "Volumes",
    unit: "ops/s",
    scope: StorageArrayResourceScope.Volume,
  }),
  entry({
    id: IDS.volumeReadThroughput,
    friendlyName: translationKey("Volume Read Throughput"),
    description: translationKey(
      "Bytes per second read from each virtual volume, by its volume label.",
    ),
    metricName: M.volumeReadThroughput,
    category: "Volumes",
    unit: "bytes/s",
    scope: StorageArrayResourceScope.Volume,
  }),
  entry({
    id: IDS.volumeWriteThroughput,
    friendlyName: translationKey("Volume Write Throughput"),
    description: translationKey(
      "Bytes per second written to each virtual volume, by its volume label.",
    ),
    metricName: M.volumeWriteThroughput,
    category: "Volumes",
    unit: "bytes/s",
    scope: StorageArrayResourceScope.Volume,
  }),
  entry({
    id: IDS.volumeUsed,
    friendlyName: translationKey("Volume Space Used"),
    description: translationKey(
      "Space used by each virtual volume across user, snapshot and admin space, in bytes, by its volume label.",
    ),
    metricName: M.volumeUsedBytes,
    category: "Volumes",
    unit: "bytes",
    scope: StorageArrayResourceScope.Volume,
  }),

  // ---------------- Hosts ----------------
  entry({
    id: IDS.hostActivePaths,
    friendlyName: translationKey("Host Active Paths"),
    description: translationKey(
      "Number of active Fibre Channel and iSCSI initiator paths connected for each host, by its host label.",
    ),
    metricName: M.hostActivePaths,
    category: "Hosts",
    unit: "count",
    scope: StorageArrayResourceScope.Host,
    aggregation: MetricsAggregationType.Min,
  }),

  // ---------------- Hardware ----------------
  entry({
    id: IDS.nodeOffline,
    friendlyName: translationKey("Controller Node Not Online"),
    description: translationKey(
      "One series per controller node that is offline, degraded or failed (value 1), by its component label (such as Node 0). Absent while all nodes are online.",
    ),
    metricName: M.nodeOffline,
    category: "Hardware",
    unit: "count",
    scope: StorageArrayResourceScope.Hardware,
  }),
  entry({
    id: IDS.nodeCpuPercent,
    friendlyName: translationKey("Controller Node CPU Busy (%)"),
    description: translationKey(
      "CPU busy utilization for each controller node, in percent, by its component label.",
    ),
    metricName: M.nodeCpuPercent,
    category: "Hardware",
    unit: "%",
    scope: StorageArrayResourceScope.Hardware,
  }),
  entry({
    id: IDS.diskUnhealthy,
    friendlyName: translationKey("Physical Drive Degraded or Failed"),
    description: translationKey(
      "One series per physical drive whose state is degraded or failed (value 1), by its component label. Absent while every drive is normal.",
    ),
    metricName: M.diskUnhealthy,
    category: "Hardware",
    unit: "count",
    scope: StorageArrayResourceScope.Hardware,
  }),
  entry({
    id: IDS.diskTemperature,
    friendlyName: translationKey("Physical Drive Temperature"),
    description: translationKey(
      "Temperature reported for each physical drive, in degrees Celsius, by its component label.",
    ),
    metricName: M.diskTemperatureCelsius,
    category: "Hardware",
    unit: "°C",
    scope: StorageArrayResourceScope.Hardware,
  }),
  entry({
    id: IDS.portOffline,
    friendlyName: translationKey("Port In Use Not Ready"),
    description: translationKey(
      "One series per configured host, disk or Remote Copy port whose link state is not ready (value 1), by its component label (such as 0:1:1). Free ports are ignored.",
    ),
    metricName: M.portOffline,
    category: "Hardware",
    unit: "count",
    scope: StorageArrayResourceScope.Hardware,
  }),
  entry({
    id: IDS.portBusy,
    friendlyName: translationKey("Port Busy (%)"),
    description: translationKey(
      "Busy utilization for each controller port, in percent, by its component label.",
    ),
    metricName: M.portBusyPercent,
    category: "Hardware",
    unit: "%",
    scope: StorageArrayResourceScope.Hardware,
  }),
  entry({
    id: IDS.portIops,
    friendlyName: translationKey("Port IOPS"),
    description: translationKey(
      "Total I/O operations per second through each controller port, by its component label.",
    ),
    metricName: M.portIops,
    category: "Hardware",
    unit: "ops/s",
    scope: StorageArrayResourceScope.Hardware,
  }),
  entry({
    id: IDS.portReadThroughput,
    friendlyName: translationKey("Port Read Throughput"),
    description: translationKey(
      "Bytes per second read through each controller port, by its component label.",
    ),
    metricName: M.portReadThroughput,
    category: "Hardware",
    unit: "bytes/s",
    scope: StorageArrayResourceScope.Hardware,
  }),
  entry({
    id: IDS.portWriteThroughput,
    friendlyName: translationKey("Port Write Throughput"),
    description: translationKey(
      "Bytes per second written through each controller port, by its component label.",
    ),
    metricName: M.portWriteThroughput,
    category: "Hardware",
    unit: "bytes/s",
    scope: StorageArrayResourceScope.Hardware,
  }),

  // ---------------- Replication ----------------
  entry({
    id: IDS.rcgNotHealthy,
    friendlyName: translationKey("Remote Copy Group Not Healthy"),
    description: translationKey(
      "One series per Remote Copy group whose state is stopped, failsafe or logging, or whose sync status is not synced or stale (value 1), by its rcg label.",
    ),
    metricName: M.rcgNotHealthy,
    category: "Replication",
    unit: "count",
    objectLabel: L.rcg,
  }),
];

export default HPE_WSAPI_METRIC_DEFINITIONS;
