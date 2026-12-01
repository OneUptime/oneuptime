import AggregationType from "../../../../BaseDatabase/AggregationType";
import { translationKey } from "../../../../Translator";
import StorageSystem from "../../../StorageSystem";
import {
  StorageArrayMetricCategory,
  StorageArrayMetricDefinition,
  StorageArrayMetricUnit,
} from "../../../StorageArrayPlatform";
import {
  HPE_NIMBLE_LABELS,
  HPE_NIMBLE_METRICS,
  HPE_NIMBLE_OPERATIONS,
} from "./HpeNimbleSeries";

/*
 * HPE ALLETRA 6000 / 5000 & HPE NIMBLE STORAGE METRIC CATALOG (#11856).
 *
 * Every chart, alert template and custom monitor metric reads from this
 * catalog. Series names and labels come from HpeNimbleSeries so the probe,
 * extractor, catalog and templates never drift.
 */

const L: typeof HPE_NIMBLE_LABELS = HPE_NIMBLE_LABELS;
const M: typeof HPE_NIMBLE_METRICS = HPE_NIMBLE_METRICS;

export const HPE_NIMBLE_METRIC_IDS: {
  // Capacity
  readonly capacityUsedPercent: "hpenimble-capacity-used-percent";
  readonly capacityTotal: "hpenimble-capacity-total";
  readonly capacityUsed: "hpenimble-capacity-used";
  readonly capacityFree: "hpenimble-capacity-free";
  readonly snapshotUsed: "hpenimble-snapshot-used";
  readonly dataReduction: "hpenimble-data-reduction";
  readonly compressionRatio: "hpenimble-compression-ratio";
  readonly dedupeRatio: "hpenimble-dedupe-ratio";
  readonly poolUsedPercent: "hpenimble-pool-used-percent";
  readonly poolTotal: "hpenimble-pool-total";
  readonly poolUsed: "hpenimble-pool-used";
  // Performance
  readonly readLatency: "hpenimble-read-latency";
  readonly writeLatency: "hpenimble-write-latency";
  readonly readIops: "hpenimble-read-iops";
  readonly writeIops: "hpenimble-write-iops";
  readonly readThroughput: "hpenimble-read-throughput";
  readonly writeThroughput: "hpenimble-write-throughput";
  // Volumes
  readonly volumeCapacity: "hpenimble-volume-capacity";
  readonly volumeUsed: "hpenimble-volume-used";
  readonly volumeSnapshotUsed: "hpenimble-volume-snapshot-used";
  readonly volumeDataReduction: "hpenimble-volume-data-reduction";
  readonly volumeReadLatency: "hpenimble-volume-read-latency";
  readonly volumeWriteLatency: "hpenimble-volume-write-latency";
  readonly volumeReadIops: "hpenimble-volume-read-iops";
  readonly volumeWriteIops: "hpenimble-volume-write-iops";
  readonly volumeReadThroughput: "hpenimble-volume-read-throughput";
  readonly volumeWriteThroughput: "hpenimble-volume-write-throughput";
  // Hosts (Initiator Groups)
  readonly hostInitiators: "hpenimble-host-initiators";
  // Hardware & Ports
  readonly controllerUnhealthy: "hpenimble-controller-unhealthy";
  readonly controllerTemp: "hpenimble-controller-temp";
  readonly diskUnhealthy: "hpenimble-disk-unhealthy";
  readonly diskTemp: "hpenimble-disk-temp";
  readonly shelfUnhealthy: "hpenimble-shelf-unhealthy";
  readonly portOffline: "hpenimble-port-offline";
  // Replication
  readonly partnerUnhealthy: "hpenimble-partner-unhealthy";
  // Alarms
  readonly criticalAlarms: "hpenimble-critical-alarms";
  readonly warningAlarms: "hpenimble-warning-alarms";
} = {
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

  criticalAlarms: "hpenimble-critical-alarms",
  warningAlarms: "hpenimble-warning-alarms",
};

const SYSTEM: StorageSystem = StorageSystem.HpeNimble;

const HPE_NIMBLE_METRIC_DEFINITIONS: Array<StorageArrayMetricDefinition> = [
  // ---- Capacity ----
  {
    id: HPE_NIMBLE_METRIC_IDS.capacityUsedPercent,
    friendlyName: translationKey("Array Capacity Used %"),
    description: translationKey(
      "Percentage of usable capacity currently consumed by compressed volumes and snapshots across the array group.",
    ),
    category: StorageArrayMetricCategory.Capacity,
    storageSystem: SYSTEM,
    metricName: M.arrayUsedPercent,
    unit: StorageArrayMetricUnit.Percent,
    unitLabel: "%",
    defaultAggregation: AggregationType.Avg,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.capacityTotal,
    friendlyName: translationKey("Array Usable Capacity"),
    description: translationKey(
      "Total usable storage capacity of the HPE Alletra 6000 or Nimble Storage group, in bytes.",
    ),
    category: StorageArrayMetricCategory.Capacity,
    storageSystem: SYSTEM,
    metricName: M.arrayCapacityBytes,
    unit: StorageArrayMetricUnit.Bytes,
    unitLabel: translationKey("bytes"),
    defaultAggregation: AggregationType.Avg,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.capacityUsed,
    friendlyName: translationKey("Array Used Space"),
    description: translationKey(
      "Physical capacity consumed by compressed volumes and snapshots across the group, in bytes.",
    ),
    category: StorageArrayMetricCategory.Capacity,
    storageSystem: SYSTEM,
    metricName: M.arrayUsedBytes,
    unit: StorageArrayMetricUnit.Bytes,
    unitLabel: translationKey("bytes"),
    defaultAggregation: AggregationType.Avg,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.capacityFree,
    friendlyName: translationKey("Array Free Space"),
    description: translationKey(
      "Remaining usable capacity available for new writes across the group, in bytes.",
    ),
    category: StorageArrayMetricCategory.Capacity,
    storageSystem: SYSTEM,
    metricName: M.arrayFreeBytes,
    unit: StorageArrayMetricUnit.Bytes,
    unitLabel: translationKey("bytes"),
    defaultAggregation: AggregationType.Avg,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.snapshotUsed,
    friendlyName: translationKey("Array Snapshot Space"),
    description: translationKey(
      "Compressed physical capacity consumed by snapshots across the group, in bytes.",
    ),
    category: StorageArrayMetricCategory.Capacity,
    storageSystem: SYSTEM,
    metricName: M.arraySnapshotUsedBytes,
    unit: StorageArrayMetricUnit.Bytes,
    unitLabel: translationKey("bytes"),
    defaultAggregation: AggregationType.Avg,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.dataReduction,
    friendlyName: translationKey("Array Data Reduction Ratio"),
    description: translationKey(
      "Combined deduplication and compression data reduction ratio across the group (for example, 4.2 means 4.2:1).",
    ),
    category: StorageArrayMetricCategory.Capacity,
    storageSystem: SYSTEM,
    metricName: M.arrayDataReductionRatio,
    unit: StorageArrayMetricUnit.Ratio,
    unitLabel: ":1",
    defaultAggregation: AggregationType.Avg,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.compressionRatio,
    friendlyName: translationKey("Array Compression Ratio"),
    description: translationKey(
      "Inline compression ratio reported across the group (for example, 2.4 means 2.4:1).",
    ),
    category: StorageArrayMetricCategory.Capacity,
    storageSystem: SYSTEM,
    metricName: M.arrayCompressionRatio,
    unit: StorageArrayMetricUnit.Ratio,
    unitLabel: ":1",
    defaultAggregation: AggregationType.Avg,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.dedupeRatio,
    friendlyName: translationKey("Array Deduplication Ratio"),
    description: translationKey(
      "Inline deduplication ratio reported across the group (for example, 1.8 means 1.8:1).",
    ),
    category: StorageArrayMetricCategory.Capacity,
    storageSystem: SYSTEM,
    metricName: M.arrayDedupeRatio,
    unit: StorageArrayMetricUnit.Ratio,
    unitLabel: ":1",
    defaultAggregation: AggregationType.Avg,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.poolUsedPercent,
    friendlyName: translationKey("Pool Used %"),
    description: translationKey(
      "Percentage of each storage pool's usable capacity currently consumed, by its pool label.",
    ),
    category: StorageArrayMetricCategory.Capacity,
    storageSystem: SYSTEM,
    metricName: M.poolUsedPercent,
    unit: StorageArrayMetricUnit.Percent,
    unitLabel: "%",
    defaultAggregation: AggregationType.Max,
    objectLabel: L.pool,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.poolTotal,
    friendlyName: translationKey("Pool Capacity"),
    description: translationKey(
      "Total usable capacity of each storage pool in bytes, by its pool label.",
    ),
    category: StorageArrayMetricCategory.Capacity,
    storageSystem: SYSTEM,
    metricName: M.poolTotalBytes,
    unit: StorageArrayMetricUnit.Bytes,
    unitLabel: translationKey("bytes"),
    defaultAggregation: AggregationType.Avg,
    objectLabel: L.pool,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.poolUsed,
    friendlyName: translationKey("Pool Used Space"),
    description: translationKey(
      "Physical capacity consumed in each storage pool in bytes, by its pool label.",
    ),
    category: StorageArrayMetricCategory.Capacity,
    storageSystem: SYSTEM,
    metricName: M.poolUsedBytes,
    unit: StorageArrayMetricUnit.Bytes,
    unitLabel: translationKey("bytes"),
    defaultAggregation: AggregationType.Avg,
    objectLabel: L.pool,
  },

  // ---- Performance ----
  {
    id: HPE_NIMBLE_METRIC_IDS.readLatency,
    friendlyName: translationKey("Array Read Latency"),
    description: translationKey(
      "IOPS-weighted average read latency across the array over the last 5 minutes, in microseconds.",
    ),
    category: StorageArrayMetricCategory.Performance,
    storageSystem: SYSTEM,
    metricName: M.arrayLatency,
    unit: StorageArrayMetricUnit.Microseconds,
    unitLabel: "µs",
    defaultAggregation: AggregationType.Avg,
    labelFilters: { [L.operation]: HPE_NIMBLE_OPERATIONS.read },
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.writeLatency,
    friendlyName: translationKey("Array Write Latency"),
    description: translationKey(
      "IOPS-weighted average write latency across the array over the last 5 minutes, in microseconds.",
    ),
    category: StorageArrayMetricCategory.Performance,
    storageSystem: SYSTEM,
    metricName: M.arrayLatency,
    unit: StorageArrayMetricUnit.Microseconds,
    unitLabel: "µs",
    defaultAggregation: AggregationType.Avg,
    labelFilters: { [L.operation]: HPE_NIMBLE_OPERATIONS.write },
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.readIops,
    friendlyName: translationKey("Array Read IOPS"),
    description: translationKey(
      "Total read I/O operations per second across the array over the last 5 minutes.",
    ),
    category: StorageArrayMetricCategory.Performance,
    storageSystem: SYSTEM,
    metricName: M.arrayReadIops,
    unit: StorageArrayMetricUnit.Iops,
    unitLabel: "IOPS",
    defaultAggregation: AggregationType.Avg,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.writeIops,
    friendlyName: translationKey("Array Write IOPS"),
    description: translationKey(
      "Total write I/O operations per second across the array over the last 5 minutes.",
    ),
    category: StorageArrayMetricCategory.Performance,
    storageSystem: SYSTEM,
    metricName: M.arrayWriteIops,
    unit: StorageArrayMetricUnit.Iops,
    unitLabel: "IOPS",
    defaultAggregation: AggregationType.Avg,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.readThroughput,
    friendlyName: translationKey("Array Read Throughput"),
    description: translationKey(
      "Total read bandwidth across the array over the last 5 minutes, in bytes per second.",
    ),
    category: StorageArrayMetricCategory.Performance,
    storageSystem: SYSTEM,
    metricName: M.arrayReadThroughput,
    unit: StorageArrayMetricUnit.BytesPerSecond,
    unitLabel: "B/s",
    defaultAggregation: AggregationType.Avg,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.writeThroughput,
    friendlyName: translationKey("Array Write Throughput"),
    description: translationKey(
      "Total write bandwidth across the array over the last 5 minutes, in bytes per second.",
    ),
    category: StorageArrayMetricCategory.Performance,
    storageSystem: SYSTEM,
    metricName: M.arrayWriteThroughput,
    unit: StorageArrayMetricUnit.BytesPerSecond,
    unitLabel: "B/s",
    defaultAggregation: AggregationType.Avg,
  },

  // ---- Volumes ----
  {
    id: HPE_NIMBLE_METRIC_IDS.volumeCapacity,
    friendlyName: translationKey("Volume Provisioned Size"),
    description: translationKey(
      "Provisioned size of each volume in bytes, by its volume label.",
    ),
    category: StorageArrayMetricCategory.Volumes,
    storageSystem: SYSTEM,
    metricName: M.volumeCapacityBytes,
    unit: StorageArrayMetricUnit.Bytes,
    unitLabel: translationKey("bytes"),
    defaultAggregation: AggregationType.Avg,
    objectLabel: L.volume,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.volumeUsed,
    friendlyName: translationKey("Volume Used Space"),
    description: translationKey(
      "Compressed physical space consumed by each volume and its snapshots in bytes, by its volume label.",
    ),
    category: StorageArrayMetricCategory.Volumes,
    storageSystem: SYSTEM,
    metricName: M.volumeUsedBytes,
    unit: StorageArrayMetricUnit.Bytes,
    unitLabel: translationKey("bytes"),
    defaultAggregation: AggregationType.Avg,
    objectLabel: L.volume,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.volumeSnapshotUsed,
    friendlyName: translationKey("Volume Snapshot Space"),
    description: translationKey(
      "Compressed space consumed by snapshots for each volume in bytes, by its volume label.",
    ),
    category: StorageArrayMetricCategory.Volumes,
    storageSystem: SYSTEM,
    metricName: M.volumeSnapshotUsedBytes,
    unit: StorageArrayMetricUnit.Bytes,
    unitLabel: translationKey("bytes"),
    defaultAggregation: AggregationType.Avg,
    objectLabel: L.volume,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.volumeDataReduction,
    friendlyName: translationKey("Volume Data Reduction Ratio"),
    description: translationKey(
      "Effective data reduction ratio for each volume, by its volume label.",
    ),
    category: StorageArrayMetricCategory.Volumes,
    storageSystem: SYSTEM,
    metricName: M.volumeDataReductionRatio,
    unit: StorageArrayMetricUnit.Ratio,
    unitLabel: ":1",
    defaultAggregation: AggregationType.Avg,
    objectLabel: L.volume,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.volumeReadLatency,
    friendlyName: translationKey("Volume Read Latency"),
    description: translationKey(
      "5-minute average read latency for each volume in microseconds, by its volume label.",
    ),
    category: StorageArrayMetricCategory.Volumes,
    storageSystem: SYSTEM,
    metricName: M.volumeReadLatency,
    unit: StorageArrayMetricUnit.Microseconds,
    unitLabel: "µs",
    defaultAggregation: AggregationType.Avg,
    objectLabel: L.volume,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.volumeWriteLatency,
    friendlyName: translationKey("Volume Write Latency"),
    description: translationKey(
      "5-minute average write latency for each volume in microseconds, by its volume label.",
    ),
    category: StorageArrayMetricCategory.Volumes,
    storageSystem: SYSTEM,
    metricName: M.volumeWriteLatency,
    unit: StorageArrayMetricUnit.Microseconds,
    unitLabel: "µs",
    defaultAggregation: AggregationType.Avg,
    objectLabel: L.volume,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.volumeReadIops,
    friendlyName: translationKey("Volume Read IOPS"),
    description: translationKey(
      "5-minute average read IOPS for each volume, by its volume label.",
    ),
    category: StorageArrayMetricCategory.Volumes,
    storageSystem: SYSTEM,
    metricName: M.volumeReadIops,
    unit: StorageArrayMetricUnit.Iops,
    unitLabel: "IOPS",
    defaultAggregation: AggregationType.Avg,
    objectLabel: L.volume,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.volumeWriteIops,
    friendlyName: translationKey("Volume Write IOPS"),
    description: translationKey(
      "5-minute average write IOPS for each volume, by its volume label.",
    ),
    category: StorageArrayMetricCategory.Volumes,
    storageSystem: SYSTEM,
    metricName: M.volumeWriteIops,
    unit: StorageArrayMetricUnit.Iops,
    unitLabel: "IOPS",
    defaultAggregation: AggregationType.Avg,
    objectLabel: L.volume,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.volumeReadThroughput,
    friendlyName: translationKey("Volume Read Throughput"),
    description: translationKey(
      "5-minute average read bandwidth for each volume in bytes per second, by its volume label.",
    ),
    category: StorageArrayMetricCategory.Volumes,
    storageSystem: SYSTEM,
    metricName: M.volumeReadThroughput,
    unit: StorageArrayMetricUnit.BytesPerSecond,
    unitLabel: "B/s",
    defaultAggregation: AggregationType.Avg,
    objectLabel: L.volume,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.volumeWriteThroughput,
    friendlyName: translationKey("Volume Write Throughput"),
    description: translationKey(
      "5-minute average write bandwidth for each volume in bytes per second, by its volume label.",
    ),
    category: StorageArrayMetricCategory.Volumes,
    storageSystem: SYSTEM,
    metricName: M.volumeWriteThroughput,
    unit: StorageArrayMetricUnit.BytesPerSecond,
    unitLabel: "B/s",
    defaultAggregation: AggregationType.Avg,
    objectLabel: L.volume,
  },

  // ---- Hosts (Initiator Groups) ----
  {
    id: HPE_NIMBLE_METRIC_IDS.hostInitiators,
    friendlyName: translationKey("Initiator Group Members"),
    description: translationKey(
      "Number of Fibre Channel or iSCSI initiators registered in each initiator group, by its host label.",
    ),
    category: StorageArrayMetricCategory.Hosts,
    storageSystem: SYSTEM,
    metricName: M.hostInitiators,
    unit: StorageArrayMetricUnit.Count,
    unitLabel: "",
    defaultAggregation: AggregationType.Avg,
    objectLabel: L.host,
  },

  // ---- Hardware & Ports ----
  {
    id: HPE_NIMBLE_METRIC_IDS.controllerUnhealthy,
    friendlyName: translationKey("Unhealthy Controllers"),
    description: translationKey(
      "Emitted as 1 for each array controller whose state, power supply, fan, temperature or NVDIMM battery is degraded or failed, by its component label.",
    ),
    category: StorageArrayMetricCategory.Hardware,
    storageSystem: SYSTEM,
    metricName: M.controllerUnhealthy,
    unit: StorageArrayMetricUnit.Count,
    unitLabel: "",
    defaultAggregation: AggregationType.Max,
    objectLabel: L.component,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.controllerTemp,
    friendlyName: translationKey("Controller Temperature"),
    description: translationKey(
      "Highest temperature sensor reading reported on each array controller, in degrees Celsius, by its component label.",
    ),
    category: StorageArrayMetricCategory.Hardware,
    storageSystem: SYSTEM,
    metricName: M.controllerTemperatureCelsius,
    unit: StorageArrayMetricUnit.Celsius,
    unitLabel: "°C",
    defaultAggregation: AggregationType.Max,
    objectLabel: L.component,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.diskUnhealthy,
    friendlyName: translationKey("Unhealthy Physical Drives"),
    description: translationKey(
      "Emitted as 1 for each physical SSD or HDD whose state or RAID status is failed, faulty or degraded, by its component label.",
    ),
    category: StorageArrayMetricCategory.Hardware,
    storageSystem: SYSTEM,
    metricName: M.diskUnhealthy,
    unit: StorageArrayMetricUnit.Count,
    unitLabel: "",
    defaultAggregation: AggregationType.Max,
    objectLabel: L.component,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.diskTemp,
    friendlyName: translationKey("Physical Drive Temperature"),
    description: translationKey(
      "Reported temperature of each physical drive in degrees Celsius, by its component label.",
    ),
    category: StorageArrayMetricCategory.Hardware,
    storageSystem: SYSTEM,
    metricName: M.diskTemperatureCelsius,
    unit: StorageArrayMetricUnit.Celsius,
    unitLabel: "°C",
    defaultAggregation: AggregationType.Max,
    objectLabel: L.component,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.shelfUnhealthy,
    friendlyName: translationKey("Unhealthy Drive Shelves"),
    description: translationKey(
      "Emitted as 1 for each drive shelf whose enclosure, power, fan or temperature status is degraded or failed, by its component label.",
    ),
    category: StorageArrayMetricCategory.Hardware,
    storageSystem: SYSTEM,
    metricName: M.shelfUnhealthy,
    unit: StorageArrayMetricUnit.Count,
    unitLabel: "",
    defaultAggregation: AggregationType.Max,
    objectLabel: L.component,
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.portOffline,
    friendlyName: translationKey("Offline Network or FC Ports"),
    description: translationKey(
      "Emitted as 1 for each configured network interface or Fibre Channel port whose link is down, by its component label.",
    ),
    category: StorageArrayMetricCategory.Hardware,
    storageSystem: SYSTEM,
    metricName: M.portOffline,
    unit: StorageArrayMetricUnit.Count,
    unitLabel: "",
    defaultAggregation: AggregationType.Max,
    objectLabel: L.component,
  },

  // ---- Replication ----
  {
    id: HPE_NIMBLE_METRIC_IDS.partnerUnhealthy,
    friendlyName: translationKey("Unhealthy Replication Partners"),
    description: translationKey(
      "Emitted as 1 for each replication partner that is unreachable, paused or reporting a sync error, by its partner label.",
    ),
    category: StorageArrayMetricCategory.Replication,
    storageSystem: SYSTEM,
    metricName: M.partnerUnhealthy,
    unit: StorageArrayMetricUnit.Count,
    unitLabel: "",
    defaultAggregation: AggregationType.Max,
    objectLabel: L.partner,
  },

  // ---- Alarms ----
  {
    id: HPE_NIMBLE_METRIC_IDS.criticalAlarms,
    friendlyName: translationKey("Open Critical Alarms"),
    description: translationKey(
      "Active unacknowledged critical alarms reported by the array group, by alarm description.",
    ),
    category: StorageArrayMetricCategory.Alerts,
    storageSystem: SYSTEM,
    metricName: M.alarmOpen,
    unit: StorageArrayMetricUnit.Count,
    unitLabel: "",
    defaultAggregation: AggregationType.Max,
    labelFilters: { [L.severity]: "critical" },
  },
  {
    id: HPE_NIMBLE_METRIC_IDS.warningAlarms,
    friendlyName: translationKey("Open Warning Alarms"),
    description: translationKey(
      "Active unacknowledged warning alarms reported by the array group, by alarm description.",
    ),
    category: StorageArrayMetricCategory.Alerts,
    storageSystem: SYSTEM,
    metricName: M.alarmOpen,
    unit: StorageArrayMetricUnit.Count,
    unitLabel: "",
    defaultAggregation: AggregationType.Max,
    labelFilters: { [L.severity]: "warning" },
  },
];

export default HPE_NIMBLE_METRIC_DEFINITIONS;
