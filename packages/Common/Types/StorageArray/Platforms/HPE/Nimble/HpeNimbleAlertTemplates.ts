import MetricsAggregationType from "../../../../Metrics/MetricsAggregationType";
import { FilterType } from "../../../../Monitor/CriteriaFilter";
import RollingTime from "../../../../RollingTime/RollingTime";
import {
  STORAGE_ARRAY_RECOVER_WHEN_ABSENT,
  StorageArrayAlertTemplateSpec,
} from "../../../StorageArrayPlatform";
import {
  HPE_NIMBLE_LABELS,
  HPE_NIMBLE_METRICS,
  HPE_NIMBLE_OPERATIONS,
} from "./HpeNimbleSeries";

/*
 * The HPE Alletra 6000 / 5000 & HPE Nimble Storage alert templates, as data
 * (StorageArrayAlertTemplates builds each one's monitor step), in the order
 * the picker lists them after Array Stopped Reporting (#11856).
 *
 * State-in-a-label series (hpenimble_alarm_open, hpenimble_controller_unhealthy,
 * hpenimble_disk_unhealthy, hpenimble_shelf_unhealthy, hpenimble_port_offline,
 * hpenimble_partner_unhealthy) exist only while the condition is open (value 1),
 * so those templates fire on Max > 0 and recover once the series disappears
 * (STORAGE_ARRAY_RECOVER_WHEN_ABSENT).
 *
 * Ids are stored on every monitor made from a template: never change one.
 */

const M: typeof HPE_NIMBLE_METRICS = HPE_NIMBLE_METRICS;
const L: typeof HPE_NIMBLE_LABELS = HPE_NIMBLE_LABELS;

// Array-level read and write latency warning threshold (10 ms).
export const HPE_NIMBLE_LATENCY_WARNING_USEC: number = 10_000;

const HPE_NIMBLE_ALERT_TEMPLATES: Array<StorageArrayAlertTemplateSpec> = [
  {
    id: "hpenimble-critical-alarms",
    name: "Critical Nimble Alarm",
    summary: "The array group raises an open critical alarm.",
    description:
      "Alert when the HPE Alletra 6000 or Nimble Storage group reports an open unacknowledged critical alarm (hpenimble_alarm_open with severity critical). One incident per alarm. Acknowledging or closing the alarm on the array recovers it here.",
    category: "Array Health",
    severity: "Critical",
    metricAlias: "critical_alarms",
    metricName: M.alarmOpen,
    attributes: { [L.severity]: "critical" },
    groupByAttributeKey: L.description,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past10Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recover: STORAGE_ARRAY_RECOVER_WHEN_ABSENT,
    incidentTitle: "[Storage Array] CRITICAL: HPE Nimble Alarm",
    incidentDescription:
      "The HPE Alletra 6000 or Nimble Storage group has an open critical alarm. Review the alarm description and affected object in OneUptime or the array's Alarms view, and open an HPE support case if hardware has failed.",
    criteriaName: "Critical Nimble Alarm Open",
    criteriaDescription:
      "Triggers while the array group reports at least one unacknowledged critical alarm.",
  },
  {
    id: "hpenimble-warning-alarms",
    name: "Warning Nimble Alarm",
    summary: "The array group raises an open warning alarm.",
    description:
      "Alert when the HPE Alletra 6000 or Nimble Storage group reports an open unacknowledged warning alarm (hpenimble_alarm_open with severity warning). One incident per alarm.",
    category: "Array Health",
    severity: "Warning",
    metricAlias: "warning_alarms",
    metricName: M.alarmOpen,
    attributes: { [L.severity]: "warning" },
    groupByAttributeKey: L.description,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past10Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recover: STORAGE_ARRAY_RECOVER_WHEN_ABSENT,
    incidentTitle: "[Storage Array] HPE Nimble Warning Alarm",
    incidentDescription:
      "The HPE Alletra 6000 or Nimble Storage group has an open warning alarm. Inspect and resolve it in the Nimble UI or CLI (alarm --list) before it escalates.",
    criteriaName: "Warning Nimble Alarm Open",
    criteriaDescription:
      "Triggers while the array group reports at least one unacknowledged warning alarm.",
  },
  {
    id: "hpenimble-controller-unhealthy",
    name: "Controller Unhealthy",
    summary:
      "A controller reports a degraded or failed state, power, fan, thermal or NVDIMM condition.",
    description:
      "Alert when any controller on the HPE Alletra 6000 or Nimble Storage array is unhealthy (hpenimble_controller_unhealthy). One incident per controller.",
    category: "Hardware",
    severity: "Critical",
    metricAlias: "controller_unhealthy",
    metricName: M.controllerUnhealthy,
    groupByAttributeKey: L.component,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past10Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recover: STORAGE_ARRAY_RECOVER_WHEN_ABSENT,
    incidentTitle: "[Storage Array] CRITICAL: Nimble Controller Unhealthy",
    incidentDescription:
      "A controller on this HPE Alletra 6000 or Nimble Storage array is reporting a degraded or failed state, power supply, fan, thermal or NVDIMM condition. Inspect hardware status immediately.",
    criteriaName: "Controller Unhealthy",
    criteriaDescription:
      "Triggers while any controller reports an unhealthy state or subsystem fault.",
  },
  {
    id: "hpenimble-controller-temp-high",
    name: "Controller Temperature Above 65 °C",
    summary: "A controller temperature sensor stays above 65 °C.",
    description:
      "Alert when the highest temperature sensor on any controller exceeds 65 °C (hpenimble_controller_temperature_celsius). Recovers at or below 58.5 °C.",
    category: "Hardware",
    severity: "Warning",
    metricAlias: "controller_temp_celsius",
    metricName: M.controllerTemperatureCelsius,
    groupByAttributeKey: L.component,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past10Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 65 },
    recover: { filterType: FilterType.LessThanOrEqualTo, value: 65 },
    incidentTitle: "[Storage Array] Nimble Controller Temperature Above 65 °C",
    incidentDescription:
      "A controller on this HPE Alletra 6000 or Nimble Storage array is running above 65 °C. Verify fan health and datacenter rack airflow.",
    criteriaName: "Controller Temperature Above 65 °C",
    criteriaDescription:
      "Triggers when any controller temperature sensor exceeds 65 °C for 10 minutes.",
  },
  {
    id: "hpenimble-disk-unhealthy",
    name: "Physical Drive Failed or Degraded",
    summary: "A physical SSD or HDD is failed, faulty or degraded.",
    description:
      "Alert when any physical drive reports a failed, faulty or degraded state (hpenimble_disk_unhealthy). One incident per drive.",
    category: "Hardware",
    severity: "Critical",
    metricAlias: "disk_unhealthy",
    metricName: M.diskUnhealthy,
    groupByAttributeKey: L.component,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past10Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recover: STORAGE_ARRAY_RECOVER_WHEN_ABSENT,
    incidentTitle: "[Storage Array] CRITICAL: Nimble Physical Drive Unhealthy",
    incidentDescription:
      "A physical drive on this HPE Alletra 6000 or Nimble Storage array is failed or degraded. Verify Triple+ Parity RAID rebuild progress and arrange a replacement drive.",
    criteriaName: "Physical Drive Unhealthy",
    criteriaDescription:
      "Triggers while any physical drive reports a failed, faulty or degraded state.",
  },
  {
    id: "hpenimble-shelf-unhealthy",
    name: "Drive Shelf Unhealthy",
    summary: "A head or expansion drive shelf reports a hardware fault.",
    description:
      "Alert when any drive shelf reports a degraded or failed enclosure, power, fan or temperature state (hpenimble_shelf_unhealthy). One incident per shelf.",
    category: "Hardware",
    severity: "Critical",
    metricAlias: "shelf_unhealthy",
    metricName: M.shelfUnhealthy,
    groupByAttributeKey: L.component,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past10Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recover: STORAGE_ARRAY_RECOVER_WHEN_ABSENT,
    incidentTitle: "[Storage Array] CRITICAL: Nimble Drive Shelf Unhealthy",
    incidentDescription:
      "A drive shelf on this HPE Alletra 6000 or Nimble Storage array is reporting an unhealthy enclosure, PSU, fan or temperature status. Check the shelf in the Nimble UI or CLI (shelf --list).",
    criteriaName: "Drive Shelf Unhealthy",
    criteriaDescription:
      "Triggers while any drive shelf reports a degraded or failed hardware status.",
  },
  {
    id: "hpenimble-port-offline",
    name: "Network or FC Port Down",
    summary: "A configured Ethernet interface or Fibre Channel port is down.",
    description:
      "Alert when any configured network interface or Fibre Channel port loses link (hpenimble_port_offline). Unconfigured ports are ignored. One incident per port.",
    category: "Hardware",
    severity: "Warning",
    metricAlias: "port_offline",
    metricName: M.portOffline,
    groupByAttributeKey: L.component,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past10Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recover: STORAGE_ARRAY_RECOVER_WHEN_ABSENT,
    incidentTitle: "[Storage Array] Nimble Network or FC Port Down",
    incidentDescription:
      "A configured network interface or Fibre Channel port on this HPE Alletra 6000 or Nimble Storage array is down. Inspect cabling, optics and switch port status to preserve host multipathing.",
    criteriaName: "Configured Port Down",
    criteriaDescription:
      "Triggers while any configured Ethernet interface or Fibre Channel port has lost link.",
  },
  {
    id: "hpenimble-capacity-high",
    name: "Array Capacity Above 80%",
    summary: "Usable storage capacity across the group exceeds 80%.",
    description:
      "Warn when usable capacity consumed across the HPE Alletra 6000 or Nimble Storage group exceeds 80% (hpenimble_array_capacity_used_percent). Recovers at or below 72%.",
    category: "Capacity",
    severity: "Warning",
    metricAlias: "capacity_used_percent",
    metricName: M.arrayUsedPercent,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past15Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 80 },
    recover: { filterType: FilterType.LessThanOrEqualTo, value: 80 },
    incidentTitle: "[Storage Array] HPE Nimble Capacity Above 80%",
    incidentDescription:
      "Usable capacity on this HPE Alletra 6000 or Nimble Storage group has exceeded 80%. Review volume growth and snapshot retention before space limits are hit.",
    criteriaName: "Array Capacity Above 80%",
    criteriaDescription:
      "Triggers when group usable capacity stays above 80% for 15 minutes.",
  },
  {
    id: "hpenimble-capacity-critical",
    name: "Array Capacity Above 90%",
    summary: "Usable storage capacity across the group exceeds 90%.",
    description:
      "Page when usable capacity consumed across the HPE Alletra 6000 or Nimble Storage group exceeds 90% (hpenimble_array_capacity_used_percent). Recovers at or below 81%.",
    category: "Capacity",
    severity: "Critical",
    metricAlias: "capacity_used_percent",
    metricName: M.arrayUsedPercent,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past15Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 90 },
    recover: { filterType: FilterType.LessThanOrEqualTo, value: 90 },
    incidentTitle: "[Storage Array] CRITICAL: HPE Nimble Capacity Above 90%",
    incidentDescription:
      "Usable capacity on this HPE Alletra 6000 or Nimble Storage group has exceeded 90%. Free capacity, expire unneeded snapshots or expand storage immediately to prevent volumes from going offline.",
    criteriaName: "Array Capacity Above 90%",
    criteriaDescription:
      "Triggers when group usable capacity stays above 90% for 15 minutes.",
  },
  {
    id: "hpenimble-pool-capacity-high",
    name: "Pool Capacity Above 85%",
    summary:
      "A storage pool has consumed more than 85% of its usable capacity.",
    description:
      "Warn when any Nimble storage pool exceeds 85% used capacity (hpenimble_pool_capacity_used_percent). One incident per pool. Recovers at or below 76.5%.",
    category: "Capacity",
    severity: "Warning",
    metricAlias: "pool_used_percent",
    metricName: M.poolUsedPercent,
    groupByAttributeKey: L.pool,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past15Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 85 },
    recover: { filterType: FilterType.LessThanOrEqualTo, value: 85 },
    incidentTitle: "[Storage Array] Nimble Storage Pool Above 85% Full",
    incidentDescription:
      "A storage pool on this HPE Alletra 6000 or Nimble Storage group has exceeded 85% usable capacity. Review volume placement and snapshot consumption in this pool.",
    criteriaName: "Storage Pool Capacity Above 85%",
    criteriaDescription:
      "Triggers when any storage pool stays above 85% capacity for 15 minutes.",
  },
  {
    id: "hpenimble-partner-unhealthy",
    name: "Replication Partner Unhealthy",
    summary:
      "A replication partner is unreachable, paused or reporting a sync error.",
    description:
      "Page when any replication partner becomes unreachable, paused or reports a synchronization error (hpenimble_partner_unhealthy). One incident per partner.",
    category: "Replication",
    severity: "Critical",
    metricAlias: "partner_unhealthy",
    metricName: M.partnerUnhealthy,
    groupByAttributeKey: L.partner,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past10Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recover: STORAGE_ARRAY_RECOVER_WHEN_ABSENT,
    incidentTitle:
      "[Storage Array] CRITICAL: Nimble Replication Partner Unhealthy",
    incidentDescription:
      "A replication partner on this HPE Alletra 6000 or Nimble Storage group is unreachable, paused or reporting a sync error. Check WAN connectivity and partner health before RPO drifts.",
    criteriaName: "Replication Partner Unhealthy",
    criteriaDescription:
      "Triggers while any replication partner is unreachable, paused or failing sync.",
  },
  {
    id: "hpenimble-read-latency-high",
    name: "High Read Latency",
    summary: "Array read latency stays above 10 ms for 15 minutes.",
    description:
      "Warn when IOPS-weighted average read latency across the group exceeds 10 ms (10,000 µs) for 15 minutes (hpenimble_array_latency_usec with operation read). Recovers at or below 9 ms.",
    category: "Performance",
    severity: "Warning",
    metricAlias: "read_latency_usec",
    metricName: M.arrayLatency,
    attributes: { [L.operation]: HPE_NIMBLE_OPERATIONS.read },
    aggregationType: MetricsAggregationType.Avg,
    rollingTime: RollingTime.Past15Minutes,
    fire: {
      filterType: FilterType.GreaterThan,
      value: HPE_NIMBLE_LATENCY_WARNING_USEC,
    },
    recover: {
      filterType: FilterType.LessThanOrEqualTo,
      value: HPE_NIMBLE_LATENCY_WARNING_USEC,
    },
    incidentTitle: "[Storage Array] HPE Nimble High Read Latency",
    incidentDescription:
      "Average read latency across this HPE Alletra 6000 or Nimble Storage group has exceeded 10 ms over the past 15 minutes. Check busiest volumes, cache hit ratio and SAN fabric.",
    criteriaName: "Read Latency Above 10 ms",
    criteriaDescription:
      "Triggers when average read latency exceeds 10,000 µs (10 ms) for 15 minutes.",
  },
  {
    id: "hpenimble-write-latency-high",
    name: "High Write Latency",
    summary: "Array write latency stays above 10 ms for 15 minutes.",
    description:
      "Warn when IOPS-weighted average write latency across the group exceeds 10 ms (10,000 µs) for 15 minutes (hpenimble_array_latency_usec with operation write). Recovers at or below 9 ms.",
    category: "Performance",
    severity: "Warning",
    metricAlias: "write_latency_usec",
    metricName: M.arrayLatency,
    attributes: { [L.operation]: HPE_NIMBLE_OPERATIONS.write },
    aggregationType: MetricsAggregationType.Avg,
    rollingTime: RollingTime.Past15Minutes,
    fire: {
      filterType: FilterType.GreaterThan,
      value: HPE_NIMBLE_LATENCY_WARNING_USEC,
    },
    recover: {
      filterType: FilterType.LessThanOrEqualTo,
      value: HPE_NIMBLE_LATENCY_WARNING_USEC,
    },
    incidentTitle: "[Storage Array] HPE Nimble High Write Latency",
    incidentDescription:
      "Average write latency across this HPE Alletra 6000 or Nimble Storage group has exceeded 10 ms over the past 15 minutes. Check heavy write volumes, NVDIMM health and synchronous replication.",
    criteriaName: "Write Latency Above 10 ms",
    criteriaDescription:
      "Triggers when average write latency exceeds 10,000 µs (10 ms) for 15 minutes.",
  },
];

export default HPE_NIMBLE_ALERT_TEMPLATES;
