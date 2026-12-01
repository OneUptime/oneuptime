import MetricsAggregationType from "../../../../Metrics/MetricsAggregationType";
import { FilterType } from "../../../../Monitor/CriteriaFilter";
import RollingTime from "../../../../RollingTime/RollingTime";
import {
  STORAGE_ARRAY_RECOVER_WHEN_ABSENT,
  StorageArrayAlertTemplateSpec,
} from "../../../StorageArrayPlatform";
import {
  HPE_WSAPI_LABELS,
  HPE_WSAPI_METRICS,
  HPE_WSAPI_OPERATIONS,
} from "./HpeWsapiSeries";

/*
 * The HPE 3PAR / Primera / Alletra 9000 alert templates, as data
 * (StorageArrayAlertTemplates builds each one's monitor step), in the order
 * the picker lists them after Array Stopped Reporting.
 *
 * State-in-a-label series (hpewsapi_alert_open, hpewsapi_cpg_not_normal,
 * hpewsapi_node_offline, hpewsapi_disk_unhealthy, hpewsapi_port_offline,
 * hpewsapi_rcg_not_healthy) exist only while the condition is open (value 1),
 * so those templates fire on Max > 0 and recover once the series disappears
 * (STORAGE_ARRAY_RECOVER_WHEN_ABSENT).
 *
 * Ids are stored on every monitor made from a template: never change one.
 */

const M: typeof HPE_WSAPI_METRICS = HPE_WSAPI_METRICS;
const L: typeof HPE_WSAPI_LABELS = HPE_WSAPI_LABELS;

// Array-level read and write latency warning threshold (5 ms).
export const HPE_WSAPI_LATENCY_WARNING_USEC: number = 5000;

const HPE_WSAPI_ALERT_TEMPLATES: Array<StorageArrayAlertTemplateSpec> = [
  {
    id: "hpewsapi-critical-alerts",
    name: "Critical HPE Array Alert",
    summary: "The array raises a fatal, critical or major alert.",
    description:
      "Alert when the HPE array reports an open unacknowledged alert of severity Fatal, Critical or Major over WSAPI (hpewsapi_alert_open with severity critical). One incident per alert. Fixing or acknowledging the alert on the array recovers it here.",
    category: "Array Health",
    severity: "Critical",
    metricAlias: "critical_alerts",
    metricName: M.alertOpen,
    attributes: { [L.severity]: "critical" },
    groupByAttributeKey: L.description,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past10Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recover: STORAGE_ARRAY_RECOVER_WHEN_ABSENT,
    incidentTitle: "[Storage Array] CRITICAL: HPE Array Alert",
    incidentDescription:
      "The HPE storage array has an open Fatal, Critical or Major alert. Check the description, component and message_code labels, inspect the alert in SSMC or the CLI (showalert -n), and open a support case with HPE if hardware has failed.",
    criteriaName: "Critical HPE Array Alert Open",
    criteriaDescription:
      "Triggers while the array reports at least one unacknowledged Fatal, Critical or Major alert.",
  },
  {
    id: "hpewsapi-warning-alerts",
    name: "Warning HPE Array Alert",
    summary: "The array raises a minor or degraded alert.",
    description:
      "Alert when the HPE array reports an open unacknowledged alert of severity Minor or Degraded over WSAPI (hpewsapi_alert_open with severity warning). One incident per alert.",
    category: "Array Health",
    severity: "Warning",
    metricAlias: "warning_alerts",
    metricName: M.alertOpen,
    attributes: { [L.severity]: "warning" },
    groupByAttributeKey: L.description,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past10Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recover: STORAGE_ARRAY_RECOVER_WHEN_ABSENT,
    incidentTitle: "[Storage Array] HPE Array Warning Alert",
    incidentDescription:
      "The HPE storage array has an open Minor or Degraded alert. Inspect it in SSMC or with showalert -n before it escalates to a critical failure.",
    criteriaName: "Warning HPE Array Alert Open",
    criteriaDescription:
      "Triggers while the array reports at least one unacknowledged Minor or Degraded alert.",
  },
  {
    id: "hpewsapi-node-offline",
    name: "Controller Node Offline",
    summary: "A controller node of the array is offline, degraded or failed.",
    description:
      "Alert when any controller node of the HPE array is not online (hpewsapi_node_offline). One incident per controller node. Loss of a controller node removes cache redundancy and host paths on that node.",
    category: "Hardware",
    severity: "Critical",
    metricAlias: "node_offline",
    metricName: M.nodeOffline,
    groupByAttributeKey: L.component,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past10Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recover: STORAGE_ARRAY_RECOVER_WHEN_ABSENT,
    incidentTitle: "[Storage Array] CRITICAL: Controller Node Offline",
    incidentDescription:
      "A controller node on the HPE storage array is not online. Check shownode and showalert on the array, verify host multipathing failover, and engage HPE support immediately.",
    criteriaName: "Controller Node Not Online",
    criteriaDescription:
      "Triggers while any controller node on the array is offline, degraded or failed.",
  },
  {
    id: "hpewsapi-disk-unhealthy",
    name: "Physical Drive Failed or Degraded",
    summary: "A physical drive in the array is degraded or failed.",
    description:
      "Alert when any physical drive reports a degraded or failed state (hpewsapi_disk_unhealthy). One incident per drive.",
    category: "Hardware",
    severity: "Critical",
    metricAlias: "disk_unhealthy",
    metricName: M.diskUnhealthy,
    groupByAttributeKey: L.component,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past10Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recover: STORAGE_ARRAY_RECOVER_WHEN_ABSENT,
    incidentTitle: "[Storage Array] CRITICAL: Physical Drive Unhealthy",
    incidentDescription:
      "A physical drive on the HPE array is degraded or failed. Check showpd -failed -degraded on the array, confirm chunklet rebuild progress, and arrange a drive replacement.",
    criteriaName: "Physical Drive Unhealthy",
    criteriaDescription:
      "Triggers while any physical drive reports a degraded or failed state.",
  },
  {
    id: "hpewsapi-port-offline",
    name: "Port Down",
    summary: "A configured host, disk or Remote Copy port is not ready.",
    description:
      "Alert when any configured port in use (host, disk, iSCSI, NVMe or Remote Copy) is not in the ready link state (hpewsapi_port_offline). Free ports are ignored. One incident per port.",
    category: "Hardware",
    severity: "Warning",
    metricAlias: "port_offline",
    metricName: M.portOffline,
    groupByAttributeKey: L.component,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past10Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recover: STORAGE_ARRAY_RECOVER_WHEN_ABSENT,
    incidentTitle: "[Storage Array] Port Down",
    incidentDescription:
      "A configured port on the HPE storage array is not ready (the component label names it as node:slot:port). Check the SFP optic, fibre or Ethernet cable, switch port and showport output.",
    criteriaName: "Port In Use Not Ready",
    criteriaDescription:
      "Triggers while any configured host, disk or Remote Copy port is not ready.",
  },
  {
    id: "hpewsapi-cpg-not-normal",
    name: "CPG Degraded or Failed",
    summary: "A Common Provisioning Group is degraded or failed.",
    description:
      "Alert when a Common Provisioning Group (CPG) reports a degraded or failed state (hpewsapi_cpg_not_normal). One incident per CPG.",
    category: "Array Health",
    severity: "Critical",
    metricAlias: "cpg_not_normal",
    metricName: M.cpgNotNormal,
    groupByAttributeKey: L.cpg,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past10Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recover: STORAGE_ARRAY_RECOVER_WHEN_ABSENT,
    incidentTitle: "[Storage Array] CRITICAL: CPG Degraded or Failed",
    incidentDescription:
      "A Common Provisioning Group (CPG) on the HPE array is degraded or failed (the cpg label names it). Check showcpg -d and showalert on the array — thin volumes backed by this CPG may fail writes if growth is blocked.",
    criteriaName: "CPG Not Normal",
    criteriaDescription:
      "Triggers while any Common Provisioning Group is degraded or failed.",
  },
  {
    id: "hpewsapi-capacity-high",
    name: "Array Capacity Above 80%",
    summary: "The array is more than 80% full.",
    description:
      "Alert when the array's allocated capacity exceeds 80% of its total usable capacity (hpewsapi_array_capacity_used_percent), and recover at 72% or less.",
    category: "Capacity",
    severity: "Warning",
    metricAlias: "array_used_percent",
    metricName: M.arrayUsedPercent,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past15Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 80 },
    recover: { filterType: FilterType.LessThanOrEqualTo, value: 80 },
    incidentTitle: "[Storage Array] Array Capacity Above 80%",
    incidentDescription:
      "The HPE storage array is more than 80% full. Run compactcpg, remove stale snapshots or unused volumes, or plan a drive expansion before free space runs out.",
    criteriaName: "Array Capacity Used > 80%",
    criteriaDescription:
      "Triggers when the array's allocated capacity is above 80%.",
  },
  {
    id: "hpewsapi-capacity-critical",
    name: "Array Capacity Above 90%",
    summary: "The array is more than 90% full.",
    description:
      "Alert when the array's allocated capacity exceeds 90% of its total usable capacity (hpewsapi_array_capacity_used_percent), and recover at 81% or less.",
    category: "Capacity",
    severity: "Critical",
    metricAlias: "array_used_percent",
    metricName: M.arrayUsedPercent,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past15Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 90 },
    recover: { filterType: FilterType.LessThanOrEqualTo, value: 90 },
    incidentTitle: "[Storage Array] CRITICAL: Array Capacity Above 90%",
    incidentDescription:
      "The HPE storage array is more than 90% full. Thin-provisioned volumes stop accepting writes when free chunklets run out. Free space or reclaim unused allocations immediately.",
    criteriaName: "Array Capacity Used > 90%",
    criteriaDescription:
      "Triggers when the array's allocated capacity is above 90%.",
  },
  {
    id: "hpewsapi-failed-capacity",
    name: "Failed Physical Capacity Detected",
    summary: "The array reports unavailable capacity from failed drives.",
    description:
      "Alert when the array reports more than 0 bytes of failed physical capacity (hpewsapi_array_capacity_failed_bytes).",
    category: "Hardware",
    severity: "Critical",
    metricAlias: "failed_capacity_bytes",
    metricName: M.arrayFailedBytes,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past10Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recover: {
      filterType: FilterType.LessThanOrEqualTo,
      value: 0,
      isBinaryMetric: true,
    },
    incidentTitle: "[Storage Array] CRITICAL: Failed Physical Capacity",
    incidentDescription:
      "The HPE storage array reports failed physical capacity. Check showpd -failed and showsys -space on the array and replace failed drives.",
    criteriaName: "Failed Capacity > 0 bytes",
    criteriaDescription:
      "Triggers when the array reports any failed physical capacity.",
  },
  {
    id: "hpewsapi-cpg-capacity-high",
    name: "CPG Growth Limit Above 80%",
    summary: "A CPG has used more than 80% of its growth limit.",
    description:
      "Alert when a Common Provisioning Group uses more than 80% of its growth limit (hpewsapi_cpg_capacity_used_percent), and recover at 72% or less. One incident per CPG.",
    category: "Capacity",
    severity: "Warning",
    metricAlias: "cpg_used_percent",
    metricName: M.cpgUsedPercent,
    groupByAttributeKey: L.cpg,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past15Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 80 },
    recover: { filterType: FilterType.LessThanOrEqualTo, value: 80 },
    incidentTitle: "[Storage Array] CPG Growth Limit Above 80%",
    incidentDescription:
      "A Common Provisioning Group on the HPE array has used more than 80% of its growth limit (the cpg label names it). Raise the CPG growth limit or reclaim space before thin volumes stop growing.",
    criteriaName: "CPG Used > 80%",
    criteriaDescription:
      "Triggers when a CPG's used space exceeds 80% of its growth limit.",
  },
  {
    id: "hpewsapi-rcg-not-healthy",
    name: "Remote Copy Group Not Replicating",
    summary: "A Remote Copy group is stopped, failsafe, logging or stale.",
    description:
      "Alert when a Remote Copy group is stopped, in failsafe or logging state, or its sync status is not synced or stale (hpewsapi_rcg_not_healthy). One incident per group.",
    category: "Replication",
    severity: "Critical",
    metricAlias: "rcg_not_healthy",
    metricName: M.rcgNotHealthy,
    groupByAttributeKey: L.rcg,
    aggregationType: MetricsAggregationType.Max,
    rollingTime: RollingTime.Past10Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recover: STORAGE_ARRAY_RECOVER_WHEN_ABSENT,
    incidentTitle: "[Storage Array] CRITICAL: Remote Copy Group Not Healthy",
    incidentDescription:
      "A Remote Copy group on the HPE array is not replicating cleanly (the rcg label names it and status/sync_status say why). Check RCFC/RCIP links and showrcopy on both arrays.",
    criteriaName: "Remote Copy Group Not Healthy",
    criteriaDescription:
      "Triggers while any Remote Copy group is stopped, failsafe, logging, not synced or stale.",
  },
  {
    id: "hpewsapi-read-latency-high",
    name: "High Read Latency",
    summary: "Host reads on the array average more than 5 ms.",
    description:
      "Alert when the array's read service time averages more than 5 ms over 15 minutes (hpewsapi_array_latency_usec, operation read), and recover at 4.5 ms or less.",
    category: "Performance",
    severity: "Warning",
    metricAlias: "read_latency_usec",
    metricName: M.arrayLatency,
    attributes: { [L.operation]: HPE_WSAPI_OPERATIONS.read },
    aggregationType: MetricsAggregationType.Avg,
    rollingTime: RollingTime.Past15Minutes,
    fire: {
      filterType: FilterType.GreaterThan,
      value: HPE_WSAPI_LATENCY_WARNING_USEC,
    },
    recover: {
      filterType: FilterType.LessThanOrEqualTo,
      value: HPE_WSAPI_LATENCY_WARNING_USEC,
    },
    incidentTitle: "[Storage Array] High Read Latency",
    incidentDescription:
      "Host reads on the HPE array average more than 5 ms. Check the slowest volumes on the Overview, controller CPU utilization, and front-end port busy percentage.",
    criteriaName: "Read Latency > 5 ms",
    criteriaDescription:
      "Triggers when the array's read latency averages more than 5000 µs over 15 minutes.",
  },
  {
    id: "hpewsapi-write-latency-high",
    name: "High Write Latency",
    summary: "Host writes on the array average more than 5 ms.",
    description:
      "Alert when the array's write service time averages more than 5 ms over 15 minutes (hpewsapi_array_latency_usec, operation write), and recover at 4.5 ms or less.",
    category: "Performance",
    severity: "Warning",
    metricAlias: "write_latency_usec",
    metricName: M.arrayLatency,
    attributes: { [L.operation]: HPE_WSAPI_OPERATIONS.write },
    aggregationType: MetricsAggregationType.Avg,
    rollingTime: RollingTime.Past15Minutes,
    fire: {
      filterType: FilterType.GreaterThan,
      value: HPE_WSAPI_LATENCY_WARNING_USEC,
    },
    recover: {
      filterType: FilterType.LessThanOrEqualTo,
      value: HPE_WSAPI_LATENCY_WARNING_USEC,
    },
    incidentTitle: "[Storage Array] High Write Latency",
    incidentDescription:
      "Host writes on the HPE array average more than 5 ms. Check controller CPU utilization, synchronous Remote Copy links, and the busiest volumes.",
    criteriaName: "Write Latency > 5 ms",
    criteriaDescription:
      "Triggers when the array's write latency averages more than 5000 µs over 15 minutes.",
  },
  {
    id: "hpewsapi-controller-cpu-high",
    name: "High Controller CPU Utilization",
    summary: "A controller node's CPU stays above 85% busy.",
    description:
      "Alert when controller CPU utilization averages above 85% over 15 minutes (hpewsapi_array_cpu_busy_percent), and recover at 76.5% or less.",
    category: "Performance",
    severity: "Warning",
    metricAlias: "controller_cpu_percent",
    metricName: M.arrayCpuPercent,
    aggregationType: MetricsAggregationType.Avg,
    rollingTime: RollingTime.Past15Minutes,
    fire: { filterType: FilterType.GreaterThan, value: 85 },
    recover: { filterType: FilterType.LessThanOrEqualTo, value: 85 },
    incidentTitle: "[Storage Array] High Controller CPU Utilization",
    incidentDescription:
      "Controller node CPU utilization on the HPE array has stayed above 85%. Check whether one controller node failed over, causing its partner to carry double load, or whether a burst of I/O or background compaction is saturating the nodes.",
    criteriaName: "Controller CPU > 85%",
    criteriaDescription:
      "Triggers when peak controller CPU utilization averages more than 85% over 15 minutes.",
  },
];

export default HPE_WSAPI_ALERT_TEMPLATES;
