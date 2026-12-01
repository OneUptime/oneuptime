import AggregationType from "../../../../BaseDatabase/AggregationType";
import { CheckOn, FilterType } from "../../../../Monitor/CriteriaFilter";
import { translationKey } from "../../../../Translator";
import { StorageArrayAlertTemplateSpec } from "../../../StorageArrayPlatform";
import {
  HPE_NIMBLE_LABELS,
  HPE_NIMBLE_METRICS,
  HPE_NIMBLE_OPERATIONS,
} from "./HpeNimbleSeries";

/*
 * HPE ALLETRA 6000 / 5000 & HPE NIMBLE STORAGE ALERT TEMPLATES (#11856).
 *
 * The array's heartbeat template is built automatically from
 * HpeNimblePlatform.heartbeat by StorageArrayAlertTemplates; this module holds
 * the 13 threshold and health templates. Evaluation windows are 10 to 15
 * minutes so every check spans at least one 5-minute probe poll cleanly.
 */

const L: typeof HPE_NIMBLE_LABELS = HPE_NIMBLE_LABELS;
const M: typeof HPE_NIMBLE_METRICS = HPE_NIMBLE_METRICS;

export const HPE_NIMBLE_LATENCY_WARNING_USEC: number = 10_000;

const HPE_NIMBLE_ALERT_TEMPLATES: Array<StorageArrayAlertTemplateSpec> = [
  {
    id: "hpenimble-capacity-high",
    name: translationKey("Nimble Array Capacity High"),
    description: translationKey(
      "Warn when usable capacity across the HPE Alletra 6000 or Nimble Storage group exceeds 80%.",
    ),
    category: "Capacity",
    severity: "Warning",
    metricName: M.arrayUsedPercent,
    aggregation: AggregationType.Avg,
    windowMinutes: 15,
    filterType: FilterType.GreaterThan,
    threshold: 80,
    recoverFilterType: FilterType.LessThan,
    recoverValue: 75,
    checkOn: CheckOn.Average,
    incidentTitle: translationKey(
      "HPE Alletra 6000 / Nimble capacity is above 80%",
    ),
    incidentDescription: translationKey(
      "Usable storage capacity on this HPE Alletra 6000 or Nimble Storage group has exceeded 80%. Review volume growth and snapshot retention before performance or space limits are hit.",
    ),
  },
  {
    id: "hpenimble-capacity-critical",
    name: translationKey("Nimble Array Capacity Critical"),
    description: translationKey(
      "Page when usable capacity across the HPE Alletra 6000 or Nimble Storage group exceeds 90%.",
    ),
    category: "Capacity",
    severity: "Critical",
    metricName: M.arrayUsedPercent,
    aggregation: AggregationType.Avg,
    windowMinutes: 10,
    filterType: FilterType.GreaterThan,
    threshold: 90,
    recoverFilterType: FilterType.LessThan,
    recoverValue: 85,
    checkOn: CheckOn.Average,
    incidentTitle: translationKey(
      "HPE Alletra 6000 / Nimble capacity is critically full (above 90%)",
    ),
    incidentDescription: translationKey(
      "Usable storage capacity on this HPE Alletra 6000 or Nimble Storage group has exceeded 90%. Free capacity, expire unneeded snapshots or add shelves immediately to avoid taking volumes offline.",
    ),
  },
  {
    id: "hpenimble-pool-capacity-high",
    name: translationKey("Nimble Pool Capacity High"),
    description: translationKey(
      "Warn when any Nimble storage pool exceeds 85% used capacity.",
    ),
    category: "Capacity",
    severity: "Warning",
    metricName: M.poolUsedPercent,
    aggregation: AggregationType.Max,
    windowMinutes: 15,
    filterType: FilterType.GreaterThan,
    threshold: 85,
    recoverFilterType: FilterType.LessThan,
    recoverValue: 80,
    checkOn: CheckOn.MaxValue,
    groupByAttribute: L.pool,
    incidentTitle: translationKey("Nimble storage pool is above 85% full"),
    incidentDescription: translationKey(
      "A storage pool on this HPE Alletra 6000 or Nimble Storage group has exceeded 85% capacity. Review volume placement, thin provisioning and snapshot space in this pool.",
    ),
  },
  {
    id: "hpenimble-read-latency-high",
    name: translationKey("Nimble Read Latency High"),
    description: translationKey(
      "Warn when array read latency stays above 10 ms (10,000 µs) for 15 minutes.",
    ),
    category: "Performance",
    severity: "Warning",
    metricName: M.arrayLatency,
    labelFilters: { [L.operation]: HPE_NIMBLE_OPERATIONS.read },
    aggregation: AggregationType.Avg,
    windowMinutes: 15,
    filterType: FilterType.GreaterThan,
    threshold: HPE_NIMBLE_LATENCY_WARNING_USEC,
    recoverFilterType: FilterType.LessThan,
    recoverValue: 5_000,
    checkOn: CheckOn.Average,
    incidentTitle: translationKey(
      "HPE Alletra 6000 / Nimble read latency is elevated (above 10 ms)",
    ),
    incidentDescription: translationKey(
      "Average read latency across this HPE Alletra 6000 or Nimble Storage group has exceeded 10 ms over the last 15 minutes. Check top volume workloads, cache pressure and SAN paths.",
    ),
  },
  {
    id: "hpenimble-write-latency-high",
    name: translationKey("Nimble Write Latency High"),
    description: translationKey(
      "Warn when array write latency stays above 10 ms (10,000 µs) for 15 minutes.",
    ),
    category: "Performance",
    severity: "Warning",
    metricName: M.arrayLatency,
    labelFilters: { [L.operation]: HPE_NIMBLE_OPERATIONS.write },
    aggregation: AggregationType.Avg,
    windowMinutes: 15,
    filterType: FilterType.GreaterThan,
    threshold: HPE_NIMBLE_LATENCY_WARNING_USEC,
    recoverFilterType: FilterType.LessThan,
    recoverValue: 5_000,
    checkOn: CheckOn.Average,
    incidentTitle: translationKey(
      "HPE Alletra 6000 / Nimble write latency is elevated (above 10 ms)",
    ),
    incidentDescription: translationKey(
      "Average write latency across this HPE Alletra 6000 or Nimble Storage group has exceeded 10 ms over the last 15 minutes. Check heavy write volumes, NVDIMM health and synchronous replication.",
    ),
  },
  {
    id: "hpenimble-controller-unhealthy",
    name: translationKey("Nimble Controller Unhealthy"),
    description: translationKey(
      "Page when any controller reports degraded or failed state, power, fan, temperature or NVDIMM battery health.",
    ),
    category: "Hardware",
    severity: "Critical",
    metricName: M.controllerUnhealthy,
    aggregation: AggregationType.Max,
    windowMinutes: 10,
    filterType: FilterType.GreaterThanOrEqualTo,
    threshold: 1,
    recoverFilterType: FilterType.LessThan,
    recoverValue: 1,
    checkOn: CheckOn.MaxValue,
    groupByAttribute: L.component,
    incidentTitle: translationKey("Nimble controller is unhealthy"),
    incidentDescription: translationKey(
      "A controller on this HPE Alletra 6000 or Nimble Storage array is reporting a degraded or failed state, power supply, fan, thermal or NVDIMM condition. Inspect hardware health immediately.",
    ),
  },
  {
    id: "hpenimble-controller-temp-high",
    name: translationKey("Nimble Controller Temperature High"),
    description: translationKey(
      "Warn when any controller temperature sensor exceeds 65 °C.",
    ),
    category: "Hardware",
    severity: "Warning",
    metricName: M.controllerTemperatureCelsius,
    aggregation: AggregationType.Max,
    windowMinutes: 10,
    filterType: FilterType.GreaterThan,
    threshold: 65,
    recoverFilterType: FilterType.LessThan,
    recoverValue: 60,
    checkOn: CheckOn.MaxValue,
    groupByAttribute: L.component,
    incidentTitle: translationKey("Nimble controller temperature is above 65 °C"),
    incidentDescription: translationKey(
      "A controller on this HPE Alletra 6000 or Nimble Storage array is running above 65 °C. Verify fan health and datacenter rack airflow.",
    ),
  },
  {
    id: "hpenimble-disk-unhealthy",
    name: translationKey("Nimble Physical Drive Failed or Degraded"),
    description: translationKey(
      "Page when any physical SSD or HDD reports a failed, faulty or degraded state.",
    ),
    category: "Hardware",
    severity: "Critical",
    metricName: M.diskUnhealthy,
    aggregation: AggregationType.Max,
    windowMinutes: 10,
    filterType: FilterType.GreaterThanOrEqualTo,
    threshold: 1,
    recoverFilterType: FilterType.LessThan,
    recoverValue: 1,
    checkOn: CheckOn.MaxValue,
    groupByAttribute: L.component,
    incidentTitle: translationKey("Nimble physical drive is failed or degraded"),
    incidentDescription: translationKey(
      "A physical drive on this HPE Alletra 6000 or Nimble Storage array is reporting a failed or degraded state. Verify Triple+ Parity RAID rebuild progress and arrange drive replacement.",
    ),
  },
  {
    id: "hpenimble-shelf-unhealthy",
    name: translationKey("Nimble Drive Shelf Unhealthy"),
    description: translationKey(
      "Page when any drive enclosure shelf reports a degraded or failed enclosure, power, fan or thermal state.",
    ),
    category: "Hardware",
    severity: "Critical",
    metricName: M.shelfUnhealthy,
    aggregation: AggregationType.Max,
    windowMinutes: 10,
    filterType: FilterType.GreaterThanOrEqualTo,
    threshold: 1,
    recoverFilterType: FilterType.LessThan,
    recoverValue: 1,
    checkOn: CheckOn.MaxValue,
    groupByAttribute: L.component,
    incidentTitle: translationKey("Nimble drive shelf is unhealthy"),
    incidentDescription: translationKey(
      "A drive shelf on this HPE Alletra 6000 or Nimble Storage array is reporting an unhealthy enclosure, power, fan or temperature state. Inspect the shelf in the Nimble UI or CLI.",
    ),
  },
  {
    id: "hpenimble-port-offline",
    name: translationKey("Nimble Network or FC Port Down"),
    description: translationKey(
      "Warn when a configured network interface or Fibre Channel port loses link.",
    ),
    category: "Hardware",
    severity: "Warning",
    metricName: M.portOffline,
    aggregation: AggregationType.Max,
    windowMinutes: 10,
    filterType: FilterType.GreaterThanOrEqualTo,
    threshold: 1,
    recoverFilterType: FilterType.LessThan,
    recoverValue: 1,
    checkOn: CheckOn.MaxValue,
    groupByAttribute: L.component,
    incidentTitle: translationKey("Nimble network or FC port link is down"),
    incidentDescription: translationKey(
      "A configured network interface or Fibre Channel port on this HPE Alletra 6000 or Nimble Storage array is offline. Check cabling, optics and switch port state to preserve multipathing.",
    ),
  },
  {
    id: "hpenimble-partner-unhealthy",
    name: translationKey("Nimble Replication Partner Unreachable"),
    description: translationKey(
      "Page when a replication partner becomes unreachable, paused or reports a synchronization error.",
    ),
    category: "Replication",
    severity: "Critical",
    metricName: M.partnerUnhealthy,
    aggregation: AggregationType.Max,
    windowMinutes: 10,
    filterType: FilterType.GreaterThanOrEqualTo,
    threshold: 1,
    recoverFilterType: FilterType.LessThan,
    recoverValue: 1,
    checkOn: CheckOn.MaxValue,
    groupByAttribute: L.partner,
    incidentTitle: translationKey("Nimble replication partner is unhealthy"),
    incidentDescription: translationKey(
      "A replication partner on this HPE Alletra 6000 or Nimble Storage group is unreachable, paused or reporting a sync error. Check WAN connectivity and partner status before RPO drifts.",
    ),
  },
  {
    id: "hpenimble-critical-alarms",
    name: translationKey("Nimble Open Critical Alarms"),
    description: translationKey(
      "Page when the array group reports any open unacknowledged critical alarm.",
    ),
    category: "Alerts",
    severity: "Critical",
    metricName: M.alarmOpen,
    labelFilters: { [L.severity]: "critical" },
    aggregation: AggregationType.Max,
    windowMinutes: 10,
    filterType: FilterType.GreaterThanOrEqualTo,
    threshold: 1,
    recoverFilterType: FilterType.LessThan,
    recoverValue: 1,
    checkOn: CheckOn.MaxValue,
    groupByAttribute: L.description,
    incidentTitle: translationKey(
      "HPE Alletra 6000 / Nimble has an open critical alarm",
    ),
    incidentDescription: translationKey(
      "This HPE Alletra 6000 or Nimble Storage group has an active unacknowledged critical alarm. Review the alarm details in OneUptime or the array's Alarms view.",
    ),
  },
  {
    id: "hpenimble-warning-alarms",
    name: translationKey("Nimble Open Warning Alarms"),
    description: translationKey(
      "Warn when the array group reports any open unacknowledged warning alarm.",
    ),
    category: "Alerts",
    severity: "Warning",
    metricName: M.alarmOpen,
    labelFilters: { [L.severity]: "warning" },
    aggregation: AggregationType.Max,
    windowMinutes: 15,
    filterType: FilterType.GreaterThanOrEqualTo,
    threshold: 1,
    recoverFilterType: FilterType.LessThan,
    recoverValue: 1,
    checkOn: CheckOn.MaxValue,
    groupByAttribute: L.description,
    incidentTitle: translationKey(
      "HPE Alletra 6000 / Nimble has an open warning alarm",
    ),
    incidentDescription: translationKey(
      "This HPE Alletra 6000 or Nimble Storage group has an active unacknowledged warning alarm. Review and resolve it before it escalates.",
    ),
  },
];

export default HPE_NIMBLE_ALERT_TEMPLATES;
