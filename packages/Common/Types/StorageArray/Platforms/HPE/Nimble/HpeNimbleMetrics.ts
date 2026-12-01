import { StorageArrayResourceScope } from "../../../../Monitor/MonitorStepStorageArrayMonitor";
import MetricsAggregationType from "../../../../Metrics/MetricsAggregationType";
import { translationKey } from "../../../../Translator";
import StorageSystem from "../../../StorageSystem";
import {
  StorageArrayMetricCategory,
  StorageArrayMetricDefinition,
} from "../../../StorageArrayPlatform";
import {
  HPE_NIMBLE_LABELS,
  HPE_NIMBLE_METRICS,
  HPE_NIMBLE_OPERATIONS,
} from "./HpeNimbleSeries";

/*
 * The HPE Alletra 6000 / 5000 & HPE Nimble Storage metric catalog: what a
 * monitor's metric picker offers, the unit each series is read in, and the
 * charts' labels (#11856).
 *
 * Every series is written by a OneUptime probe from the array's Nimble OS REST
 * API v1 (port 5392). Latency is in microseconds, throughput in bytes per
 * second, capacity in bytes, and temperature in degrees Celsius.
 *
 * Ids are stored on dashboards and monitors: never change one.
 */
const NIMBLE: Array<StorageSystem> = [StorageSystem.HpeNimble];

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
    storageSystems: NIMBLE,
    defaultAggregation: data.aggregation || MetricsAggregationType.Max,
    defaultResourceScope: data.scope || StorageArrayResourceScope.Array,
    objectLabel: data.objectLabel,
    unit: data.unit,
  };
}

export const HPE_NIMBLE_METRIC_IDS: {
  readonly alarmsOpen: string;
  readonly capacityUsedPercent: string;
  readonly capacityTotal: string;
  readonly capacityUsed: string;
  readonly capacityFree: string;
  readonly snapshotUsed: string;
  readonly dataReduction: string;
  readonly compressionRatio: string;
  readonly dedupeRatio: string;
  readonly poolUsedPercent: string;
  readonly poolTotal: string;
  readonly poolUsed: string;
  readonly readLatency: string;
  readonly writeLatency: string;
  readonly readIops: string;
  readonly writeIops: string;
  readonly readThroughput: string;
  readonly writeThroughput: string;
  readonly volumeCapacity: string;
  readonly volumeUsed: string;
  readonly volumeSnapshotUsed: string;
  readonly volumeDataReduction: string;
  readonly volumeReadLatency: string;
  readonly volumeWriteLatency: string;
  readonly volumeReadIops: string;
  readonly volumeWriteIops: string;
  readonly volumeReadThroughput: string;
  readonly volumeWriteThroughput: string;
  readonly hostInitiators: string;
  readonly controllerUnhealthy: string;
  readonly controllerTemp: string;
  readonly diskUnhealthy: string;
  readonly diskTemp: string;
  readonly shelfUnhealthy: string;
  readonly portOffline: string;
  readonly partnerUnhealthy: string;
} = {
  alarmsOpen: "hpenimble-alarms-open",
  capacityUsedPercent: "hpenimble-capacity-used-percent",
  capacityTotal: "hpenimble-capacity-total",
  capacityUsed: "hpenimble-capacity-used",
  capacityFree: "hpenimble-capacity-free",
  snapshotUsed: "hpenimble-snapshot-used",
  dataReduction: "hpenimble-data-reduction",
  compressionRatio: "hpenimble-compression-ratio",
  dedupeRatio: "hpenimble-dedupe-ratio",
  poolUsedPercent: "hpenimble-pool-used-percent",
  poolTotal: "hpenimble-pool-total",
  poolUsed: "hpenimble-pool-used",
  readLatency: "hpenimble-read-latency",
  writeLatency: "hpenimble-write-latency",
  readIops: "hpenimble-read-iops",
  writeIops: "hpenimble-write-iops",
  readThroughput: "hpenimble-read-throughput",
  writeThroughput: "hpenimble-write-throughput",
  volumeCapacity: "hpenimble-volume-capacity",
  volumeUsed: "hpenimble-volume-used",
  volumeSnapshotUsed: "hpenimble-volume-snapshot-used",
  volumeDataReduction: "hpenimble-volume-data-reduction",
  volumeReadLatency: "hpenimble-volume-read-latency",
  volumeWriteLatency: "hpenimble-volume-write-latency",
  volumeReadIops: "hpenimble-volume-read-iops",
  volumeWriteIops: "hpenimble-volume-write-iops",
  volumeReadThroughput: "hpenimble-volume-read-throughput",
  volumeWriteThroughput: "hpenimble-volume-write-throughput",
  hostInitiators: "hpenimble-host-initiators",
  controllerUnhealthy: "hpenimble-controller-unhealthy",
  controllerTemp: "hpenimble-controller-temp",
  diskUnhealthy: "hpenimble-disk-unhealthy",
  diskTemp: "hpenimble-disk-temp",
  shelfUnhealthy: "hpenimble-shelf-unhealthy",
  portOffline: "hpenimble-port-offline",
  partnerUnhealthy: "hpenimble-partner-unhealthy",
};

const IDS: typeof HPE_NIMBLE_METRIC_IDS = HPE_NIMBLE_METRIC_IDS;
const M: typeof HPE_NIMBLE_METRICS = HPE_NIMBLE_METRICS;
const L: typeof HPE_NIMBLE_LABELS = HPE_NIMBLE_LABELS;

const HPE_NIMBLE_METRIC_DEFINITIONS: Array<StorageArrayMetricDefinition> = [
  // ---- Array Health ----
  entry({
    id: IDS.alarmsOpen,
    friendlyName: translationKey("Open Nimble Alarms"),
    description: translationKey(
      "One series per open unacknowledged alarm reported over the Nimble OS REST API (value 1), warning or critical, with severity, category, object_name and description labels.",
    ),
    metricName: M.alarmOpen,
    category: "Array Health",
    unit: "count",
    objectLabel: L.description,
    aggregation: MetricsAggregationType.Max,
  }),

  // ---- Capacity ----
  entry({
    id: IDS.capacityUsedPercent,
    friendlyName: translationKey("Array Capacity Used %"),
    description: translationKey(
      "Share of usable capacity currently consumed by compressed volumes and snapshots across the group, in percent.",
    ),
    metricName: M.arrayUsedPercent,
    category: "Capacity",
    unit: "%",
    aggregation: MetricsAggregationType.Max,
  }),
  entry({
    id: IDS.capacityTotal,
    friendlyName: translationKey("Array Usable Capacity"),
    description: translationKey(
      "Total usable storage capacity of the HPE Alletra 6000 or Nimble Storage group, in bytes.",
    ),
    metricName: M.arrayCapacityBytes,
    category: "Capacity",
    unit: "bytes",
    aggregation: MetricsAggregationType.Avg,
  }),
  entry({
    id: IDS.capacityUsed,
    friendlyName: translationKey("Array Used Space"),
    description: translationKey(
      "Physical capacity consumed by compressed volumes and snapshots across the group, in bytes.",
    ),
    metricName: M.arrayUsedBytes,
    category: "Capacity",
    unit: "bytes",
    aggregation: MetricsAggregationType.Avg,
  }),
  entry({
    id: IDS.capacityFree,
    friendlyName: translationKey("Array Free Space"),
    description: translationKey(
      "Remaining usable capacity available for new writes across the group, in bytes.",
    ),
    metricName: M.arrayFreeBytes,
    category: "Capacity",
    unit: "bytes",
    aggregation: MetricsAggregationType.Avg,
  }),
  entry({
    id: IDS.snapshotUsed,
    friendlyName: translationKey("Array Snapshot Space"),
    description: translationKey(
      "Compressed physical capacity consumed by snapshots across the group, in bytes.",
    ),
    metricName: M.arraySnapshotUsedBytes,
    category: "Capacity",
    unit: "bytes",
    aggregation: MetricsAggregationType.Avg,
  }),
  entry({
    id: IDS.dataReduction,
    friendlyName: translationKey("Array Data Reduction Ratio"),
    description: translationKey(
      "Combined deduplication and compression data reduction ratio across the group (for example, 4.2 means 4.2:1).",
    ),
    metricName: M.arrayDataReductionRatio,
    category: "Capacity",
    unit: "ratio",
    aggregation: MetricsAggregationType.Avg,
  }),
  entry({
    id: IDS.compressionRatio,
    friendlyName: translationKey("Array Compression Ratio"),
    description: translationKey(
      "Inline compression ratio reported across the group (for example, 2.4 means 2.4:1).",
    ),
    metricName: M.arrayCompressionRatio,
    category: "Capacity",
    unit: "ratio",
    aggregation: MetricsAggregationType.Avg,
  }),
  entry({
    id: IDS.dedupeRatio,
    friendlyName: translationKey("Array Deduplication Ratio"),
    description: translationKey(
      "Inline deduplication ratio reported across the group (for example, 1.8 means 1.8:1).",
    ),
    metricName: M.arrayDedupeRatio,
    category: "Capacity",
    unit: "ratio",
    aggregation: MetricsAggregationType.Avg,
  }),
  entry({
    id: IDS.poolUsedPercent,
    friendlyName: translationKey("Pool Used %"),
    description: translationKey(
      "Share of each storage pool's usable capacity currently consumed, in percent, by its `pool` label.",
    ),
    metricName: M.poolUsedPercent,
    category: "Capacity",
    unit: "%",
    objectLabel: L.pool,
    aggregation: MetricsAggregationType.Max,
  }),
  entry({
    id: IDS.poolTotal,
    friendlyName: translationKey("Pool Capacity"),
    description: translationKey(
      "Total usable capacity of each storage pool, in bytes, by its `pool` label.",
    ),
    metricName: M.poolTotalBytes,
    category: "Capacity",
    unit: "bytes",
    objectLabel: L.pool,
    aggregation: MetricsAggregationType.Avg,
  }),
  entry({
    id: IDS.poolUsed,
    friendlyName: translationKey("Pool Used Space"),
    description: translationKey(
      "Physical capacity consumed in each storage pool, in bytes, by its `pool` label.",
    ),
    metricName: M.poolUsedBytes,
    category: "Capacity",
    unit: "bytes",
    objectLabel: L.pool,
    aggregation: MetricsAggregationType.Avg,
  }),

  // ---- Performance ----
  entry({
    id: IDS.readLatency,
    friendlyName: translationKey("Array Read Latency"),
    description: translationKey(
      "IOPS-weighted average read latency across the array over the last 5 minutes, in microseconds.",
    ),
    metricName: M.arrayLatency,
    attributes: { [L.operation]: HPE_NIMBLE_OPERATIONS.read },
    category: "Performance",
    unit: "µs",
    aggregation: MetricsAggregationType.Max,
  }),
  entry({
    id: IDS.writeLatency,
    friendlyName: translationKey("Array Write Latency"),
    description: translationKey(
      "IOPS-weighted average write latency across the array over the last 5 minutes, in microseconds.",
    ),
    metricName: M.arrayLatency,
    attributes: { [L.operation]: HPE_NIMBLE_OPERATIONS.write },
    category: "Performance",
    unit: "µs",
    aggregation: MetricsAggregationType.Max,
  }),
  entry({
    id: IDS.readIops,
    friendlyName: translationKey("Array Read IOPS"),
    description: translationKey(
      "Total read I/O operations per second across the array over the last 5 minutes.",
    ),
    metricName: M.arrayReadIops,
    category: "Performance",
    unit: "ops/s",
    aggregation: MetricsAggregationType.Avg,
  }),
  entry({
    id: IDS.writeIops,
    friendlyName: translationKey("Array Write IOPS"),
    description: translationKey(
      "Total write I/O operations per second across the array over the last 5 minutes.",
    ),
    metricName: M.arrayWriteIops,
    category: "Performance",
    unit: "ops/s",
    aggregation: MetricsAggregationType.Avg,
  }),
  entry({
    id: IDS.readThroughput,
    friendlyName: translationKey("Array Read Throughput"),
    description: translationKey(
      "Total read bandwidth across the array over the last 5 minutes, in bytes per second.",
    ),
    metricName: M.arrayReadThroughput,
    category: "Performance",
    unit: "bytes/s",
    aggregation: MetricsAggregationType.Avg,
  }),
  entry({
    id: IDS.writeThroughput,
    friendlyName: translationKey("Array Write Throughput"),
    description: translationKey(
      "Total write bandwidth across the array over the last 5 minutes, in bytes per second.",
    ),
    metricName: M.arrayWriteThroughput,
    category: "Performance",
    unit: "bytes/s",
    aggregation: MetricsAggregationType.Avg,
  }),

  // ---- Volumes ----
  entry({
    id: IDS.volumeCapacity,
    friendlyName: translationKey("Volume Provisioned Size"),
    description: translationKey(
      "Provisioned size of each volume in bytes, by its volume label.",
    ),
    metricName: M.volumeCapacityBytes,
    category: "Volumes",
    unit: "bytes",
    scope: StorageArrayResourceScope.Volume,
    aggregation: MetricsAggregationType.Avg,
  }),
  entry({
    id: IDS.volumeUsed,
    friendlyName: translationKey("Volume Used Space"),
    description: translationKey(
      "Compressed physical space consumed by each volume and its snapshots in bytes, by its volume label.",
    ),
    metricName: M.volumeUsedBytes,
    category: "Volumes",
    unit: "bytes",
    scope: StorageArrayResourceScope.Volume,
    aggregation: MetricsAggregationType.Avg,
  }),
  entry({
    id: IDS.volumeSnapshotUsed,
    friendlyName: translationKey("Volume Snapshot Space"),
    description: translationKey(
      "Compressed space consumed by snapshots for each volume in bytes, by its volume label.",
    ),
    metricName: M.volumeSnapshotUsedBytes,
    category: "Volumes",
    unit: "bytes",
    scope: StorageArrayResourceScope.Volume,
    aggregation: MetricsAggregationType.Avg,
  }),
  entry({
    id: IDS.volumeDataReduction,
    friendlyName: translationKey("Volume Data Reduction Ratio"),
    description: translationKey(
      "Effective data reduction ratio for each volume, by its volume label.",
    ),
    metricName: M.volumeDataReductionRatio,
    category: "Volumes",
    unit: "ratio",
    scope: StorageArrayResourceScope.Volume,
    aggregation: MetricsAggregationType.Avg,
  }),
  entry({
    id: IDS.volumeReadLatency,
    friendlyName: translationKey("Volume Read Latency"),
    description: translationKey(
      "5-minute average read latency for each volume in microseconds, by its volume label.",
    ),
    metricName: M.volumeReadLatency,
    category: "Volumes",
    unit: "µs",
    scope: StorageArrayResourceScope.Volume,
    aggregation: MetricsAggregationType.Max,
  }),
  entry({
    id: IDS.volumeWriteLatency,
    friendlyName: translationKey("Volume Write Latency"),
    description: translationKey(
      "5-minute average write latency for each volume in microseconds, by its volume label.",
    ),
    metricName: M.volumeWriteLatency,
    category: "Volumes",
    unit: "µs",
    scope: StorageArrayResourceScope.Volume,
    aggregation: MetricsAggregationType.Max,
  }),
  entry({
    id: IDS.volumeReadIops,
    friendlyName: translationKey("Volume Read IOPS"),
    description: translationKey(
      "5-minute average read IOPS for each volume, by its volume label.",
    ),
    metricName: M.volumeReadIops,
    category: "Volumes",
    unit: "ops/s",
    scope: StorageArrayResourceScope.Volume,
    aggregation: MetricsAggregationType.Avg,
  }),
  entry({
    id: IDS.volumeWriteIops,
    friendlyName: translationKey("Volume Write IOPS"),
    description: translationKey(
      "5-minute average write IOPS for each volume, by its volume label.",
    ),
    metricName: M.volumeWriteIops,
    category: "Volumes",
    unit: "ops/s",
    scope: StorageArrayResourceScope.Volume,
    aggregation: MetricsAggregationType.Avg,
  }),
  entry({
    id: IDS.volumeReadThroughput,
    friendlyName: translationKey("Volume Read Throughput"),
    description: translationKey(
      "5-minute average read bandwidth for each volume in bytes per second, by its volume label.",
    ),
    metricName: M.volumeReadThroughput,
    category: "Volumes",
    unit: "bytes/s",
    scope: StorageArrayResourceScope.Volume,
    aggregation: MetricsAggregationType.Avg,
  }),
  entry({
    id: IDS.volumeWriteThroughput,
    friendlyName: translationKey("Volume Write Throughput"),
    description: translationKey(
      "5-minute average write bandwidth for each volume in bytes per second, by its volume label.",
    ),
    metricName: M.volumeWriteThroughput,
    category: "Volumes",
    unit: "bytes/s",
    scope: StorageArrayResourceScope.Volume,
    aggregation: MetricsAggregationType.Avg,
  }),

  // ---- Hosts (Initiator Groups) ----
  entry({
    id: IDS.hostInitiators,
    friendlyName: translationKey("Initiator Group Members"),
    description: translationKey(
      "Number of Fibre Channel or iSCSI initiators registered in each initiator group, by its host label.",
    ),
    metricName: M.hostInitiators,
    category: "Hosts",
    unit: "count",
    scope: StorageArrayResourceScope.Host,
    aggregation: MetricsAggregationType.Avg,
  }),

  // ---- Hardware ----
  entry({
    id: IDS.controllerUnhealthy,
    friendlyName: translationKey("Unhealthy Controllers"),
    description: translationKey(
      "One series per array controller whose state, power supply, fan, temperature or NVDIMM battery is degraded or failed (value 1), by its component label.",
    ),
    metricName: M.controllerUnhealthy,
    category: "Hardware",
    unit: "count",
    scope: StorageArrayResourceScope.Hardware,
    aggregation: MetricsAggregationType.Max,
  }),
  entry({
    id: IDS.controllerTemp,
    friendlyName: translationKey("Controller Temperature"),
    description: translationKey(
      "Highest temperature sensor reading reported on each array controller, in degrees Celsius, by its component label.",
    ),
    metricName: M.controllerTemperatureCelsius,
    category: "Hardware",
    unit: "°C",
    scope: StorageArrayResourceScope.Hardware,
    aggregation: MetricsAggregationType.Max,
  }),
  entry({
    id: IDS.diskUnhealthy,
    friendlyName: translationKey("Unhealthy Physical Drives"),
    description: translationKey(
      "One series per physical SSD or HDD whose state or RAID status is failed, faulty or degraded (value 1), by its component label.",
    ),
    metricName: M.diskUnhealthy,
    category: "Hardware",
    unit: "count",
    scope: StorageArrayResourceScope.Hardware,
    aggregation: MetricsAggregationType.Max,
  }),
  entry({
    id: IDS.diskTemp,
    friendlyName: translationKey("Physical Drive Temperature"),
    description: translationKey(
      "Reported temperature of each physical drive in degrees Celsius, by its component label.",
    ),
    metricName: M.diskTemperatureCelsius,
    category: "Hardware",
    unit: "°C",
    scope: StorageArrayResourceScope.Hardware,
    aggregation: MetricsAggregationType.Max,
  }),
  entry({
    id: IDS.shelfUnhealthy,
    friendlyName: translationKey("Unhealthy Drive Shelves"),
    description: translationKey(
      "One series per drive shelf whose enclosure, power, fan or temperature status is degraded or failed (value 1), by its component label.",
    ),
    metricName: M.shelfUnhealthy,
    category: "Hardware",
    unit: "count",
    scope: StorageArrayResourceScope.Hardware,
    aggregation: MetricsAggregationType.Max,
  }),
  entry({
    id: IDS.portOffline,
    friendlyName: translationKey("Offline Network or FC Ports"),
    description: translationKey(
      "One series per configured network interface or Fibre Channel port whose link is down (value 1), by its component label.",
    ),
    metricName: M.portOffline,
    category: "Hardware",
    unit: "count",
    scope: StorageArrayResourceScope.Hardware,
    aggregation: MetricsAggregationType.Max,
  }),

  // ---- Replication ----
  entry({
    id: IDS.partnerUnhealthy,
    friendlyName: translationKey("Unhealthy Replication Partners"),
    description: translationKey(
      "One series per replication partner that is unreachable, paused or reporting a sync error (value 1), by its partner label.",
    ),
    metricName: M.partnerUnhealthy,
    category: "Replication",
    unit: "count",
    objectLabel: L.partner,
    aggregation: MetricsAggregationType.Max,
  }),
];

export default HPE_NIMBLE_METRIC_DEFINITIONS;
