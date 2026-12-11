import {
  StorageArrayAlertTemplate,
  StorageArrayAlertTemplateArgs,
  StorageArrayAlertTemplateCategory,
  buildStorageArrayMonitorConfig,
  buildStorageArrayMonitorStep,
  buildStorageArrayOfflineCriteriaInstance,
  buildStorageArrayOnlineCriteriaInstance,
  getAllStorageArrayAlertTemplates,
  getStorageArrayAlertTemplateById,
  getStorageArrayAlertTemplatesByCategory,
  getStorageArrayAlertTemplatesForSystem,
} from "../../../Types/Monitor/StorageArrayAlertTemplates";
import {
  StorageArrayMetricDefinition,
  getStorageArrayMetric,
  getStorageArrayObjectLabel,
} from "../../../Types/Monitor/StorageArrayMetricCatalog";
import { getRecoveryThreshold } from "../../../Types/Monitor/Recommendation/RecommendationCriteriaBuilder";
import {
  getComplementFilterType,
  hasRecoveryDeadBand,
} from "./Utils/RecommendationCriteriaAssertions";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorStepStorageArrayMonitor, {
  StorageArrayResourceScope,
} from "../../../Types/Monitor/MonitorStepStorageArrayMonitor";
import MonitorCriteriaInstance from "../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorType from "../../../Types/Monitor/MonitorType";
import FilterCondition from "../../../Types/Filter/FilterCondition";
import {
  CriteriaFilter,
  EvaluateOverTimeType,
  FilterType,
  NoDataPolicy,
} from "../../../Types/Monitor/CriteriaFilter";
import CompareCriteria from "../../../Server/Utils/Monitor/Criteria/CompareCriteria";
import MetricsAggregationType from "../../../Types/Metrics/MetricsAggregationType";
import RollingTime from "../../../Types/RollingTime/RollingTime";
import StorageSystem from "../../../Types/StorageArray/StorageSystem";
import { POWERSCALE_SERIES } from "../../Helpers/StorageArray/PowerScale/PowerScaleCapture";
import ObjectID from "../../../Types/ObjectID";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";
import { getRecordedSeriesLabels } from "../../Helpers/StorageArray/NetAppHarvestRecordings";

/*
 * Lock in the storage array alert-template contracts. Same two layers as
 * the Ceph and VMware suites:
 *
 *   1. ENUMERATED invariants over getAllStorageArrayAlertTemplates(), so a
 *      newly added template is covered automatically: it must build a
 *      MonitorStep that validates as a Storage Array monitor and survives a
 *      JSON round trip, carry the array identity and platform, read only
 *      catalog metrics through labels the series really carries, group by
 *      the object label of the object its metric describes, use disjoint
 *      fire/recover thresholds, and — for the state-in-a-label series —
 *      recover with TreatAsZero, because those series exist only while the
 *      object is in the bad state.
 *
 *   2. A per-template expectation table pins every spec'd decision, and is
 *      exhaustive both ways: a template without a row fails loudly.
 */

const FA: StorageSystem = StorageSystem.PureStorageFlashArray;
const FB: StorageSystem = StorageSystem.PureStorageFlashBlade;
const PS: StorageSystem = StorageSystem.DellPowerStore;
const ONTAP: StorageSystem = StorageSystem.NetAppOntap;
// Read by a probe from Unisphere (#11004).
const PM: StorageSystem = StorageSystem.DellPowerMax;
const POWERSCALE: StorageSystem = StorageSystem.DellPowerScale;
// Read by a probe over HPE WSAPI (#11842).
const HPE: StorageSystem = StorageSystem.Hpe3par;
// Read by a probe over HPE Nimble OS REST API (#11856).
const NIMBLE: StorageSystem = StorageSystem.HpeNimble;

// Every shipped platform, with what its template ids and texts are made of.
const PLATFORMS: Array<{
  system: StorageSystem;
  templatePrefix: string;
  words: RegExp;
}> = [
  { system: FA, templatePrefix: "purefa-", words: /FlashArray|purefa_/ },
  { system: FB, templatePrefix: "purefb-", words: /FlashBlade|purefb_/ },
  {
    system: PS,
    templatePrefix: "powerstore-",
    words: /PowerStore|powerstore_/,
  },
  { system: ONTAP, templatePrefix: "netapp-", words: /ONTAP|netapp_/ },
  { system: PM, templatePrefix: "powermax-", words: /PowerMax|powermax_/ },
  {
    system: POWERSCALE,
    templatePrefix: "powerscale-",
    words: /PowerScale|powerscale_/,
  },
  {
    system: HPE,
    templatePrefix: "hpewsapi-",
    words: /3PAR|Primera|Alletra 9000|hpewsapi_/,
  },
  {
    system: NIMBLE,
    templatePrefix: "hpenimble-",
    words: /Alletra 6000|Alletra 5000|Nimble|hpenimble_/,
  },
];

/*
 * The labels of every series a template reads, from the exporters'
 * prometheus.NewDesc calls: label -> values the exporter emits, or null for
 * a free-form label.
 */
const SERIES_LABELS: Record<string, Record<string, Array<string> | null>> = {
  purefa_alerts_open: {
    category: ["array", "hardware", "software"],
    code: null,
    component_type: null,
    created: null,
    issue: null,
    name: null,
    severity: ["info", "warning", "critical", "hidden"],
    summary: null,
  },
  purefa_array_space_utilization: {},
  purefa_array_performance_latency_usec: {
    dimension: [
      "usec_per_read_op",
      "usec_per_write_op",
      "usec_per_mirrored_write_op",
      "san_usec_per_read_op",
      "san_usec_per_write_op",
      "queue_usec_per_read_op",
      "queue_usec_per_write_op",
      "service_usec_per_read_op",
      "service_usec_per_write_op",
    ],
  },
  purefa_hw_component_status: {
    component_name: null,
    component_type: null,
    component_status: [
      "ok",
      "critical",
      "degraded",
      "device_off",
      "identifying",
      "not_installed",
      "unknown",
    ],
  },
  purefa_drive_capacity_bytes: {
    component_name: null,
    component_type: null,
    component_status: [
      "empty",
      "failed",
      "healthy",
      "identifying",
      "missing",
      "recovering",
      "unadmitted",
      "unhealthy",
      "unrecognized",
      "updating",
    ],
    component_protocol: null,
  },
  purefa_host_connectivity_info: {
    host: null,
    details: null,
    status: ["unused", "critical", "healthy"],
  },
  purefa_pod_replica_links_lag_max_msec: {
    remote: null,
    local_pod: null,
    remote_pod: null,
    direction: null,
    status: null,
  },
  purefb_alerts_open: {
    action: null,
    code: null,
    component_name: null,
    component_type: null,
    created: null,
    kburl: null,
    severity: ["info", "warning", "critical"],
    summary: null,
  },
  purefb_array_space_utilization: {
    type: ["array", "file-system", "object-store"],
  },
  purefb_hardware_health: { type: null, name: null, index: null, slot: null },
  purefb_array_performance_latency_usec: {
    protocol: ["all", "HTTP", "SMB", "NFS", "S3"],
    dimension: ["usec_per_other_op", "usec_per_read_op", "usec_per_write_op"],
  },
  purefb_file_systems_space_bytes: {
    name: null,
    nfspolicy: null,
    nfs: null,
    smb: null,
    space: [
      "snapshots",
      "total_physical",
      "unique",
      "virtual",
      "total_provisioned",
      "available_provisioned",
      "available_ratio",
      "destroyed",
      "destroyed_virtual",
      "shared",
      "provisioned",
    ],
  },
  /*
   * Dell's powerstore-metrics-exporter v1.0.3 (its prometheus.NewDesc calls,
   * as packages/Common/Tests/Fixtures/DellPowerStoreExporter records them):
   * every series also carries the cluster's address as IP. The two percents
   * are the agent's own, divided from Dell's used and total series with
   * their labels.
   */
  powerstore_cluster: {
    IP: null,
    global_id: null,
    management_address: null,
    master_appliance_id: null,
    name: null,
  },
  powerstore_cap_physical_used_percent: { IP: null, appliance_id: null },
  powerstore_perf_avg_read_latency: {
    IP: null,
    appliance_id: null,
    appliance_name: null,
  },
  powerstore_perf_avg_write_latency: {
    IP: null,
    appliance_id: null,
    appliance_name: null,
  },
  powerstore_hardware_Drive_state: { IP: null, appliance_id: null, name: null },
  powerstore_hardware_node_state: {
    IP: null,
    appliance_id: null,
    name: null,
    serial_number: null,
    state: null,
  },
  powerstore_hardware_Power_Supply_state: {
    IP: null,
    appliance_id: null,
    name: null,
  },
  powerstore_hardware_Fan_state: { IP: null, appliance_id: null, name: null },
  powerstore_hardware_Battery_state: {
    IP: null,
    appliance_id: null,
    name: null,
  },
  powerstore_wear_metrics_by_drive: {
    IP: null,
    appliance_id: null,
    name: null,
  },
  powerstore_nas_server_operational_status: { IP: null, name: null },
  powerstore_volume_state: { IP: null, appliance_id: null, name: null },
  powerstore_filesystem_logical_used_percent: { IP: null, name: null },
  powerstore_metro_witness_status: { IP: null, name: null, witness_addr: null },
  /*
   * Dell PowerMax (#11004): the labels the probe writes on each series,
   * from Unisphere's answers (Probe/Utils/StorageArray/Dell/PowerMax/
   * PowerMaxOtlpBuilder.ts).
   */
  powermax_array_info: {
    symmetrix_id: null,
    model: null,
    microcode: null,
    unisphere_version: null,
  },
  powermax_alert_open: {
    alert_id: null,
    // Unisphere's CRITICAL and FATAL, then its WARNING and MINOR.
    severity: ["critical", "warning"],
    alert_type: null,
    object: null,
    object_type: null,
    description: null,
    created: null,
  },
  powermax_director_offline: {
    director: null,
    component: null,
    role: null,
    status: null,
  },
  powermax_port_offline: {
    port_id: null,
    component: null,
    director: null,
    port: null,
    protocol: null,
    status: null,
  },
  powermax_srp_capacity_used_percent: {
    srp: null,
  },
  powermax_srdf_group_not_healthy: {
    srdf_group: null,
    srdf_label: null,
    state: null,
    remote_symmetrix_id: null,
  },
  powermax_srdf_group_lag_seconds: {
    srdf_group: null,
    srdf_label: null,
  },
  powermax_storage_group_response_time_usec: {
    storage_group: null,
  },
  powermax_array_response_time_usec: {
    operation: ["read", "write"],
  },
  powermax_array_performance_collection: {
    realtime: ["true", "false"],
  },
  /*
   * Dell PowerScale's, from the agent's collector config and ISILON-MIB,
   * held to the recorded capture (PowerScaleCapture.test.ts).
   */
  ...POWERSCALE_SERIES,
  // HPE 3PAR / Primera / Alletra WSAPI series (#11842).
  hpewsapi_alert_open: {
    severity: ["critical", "warning"],
    component: null,
    message_code: null,
    description: null,
  },
  hpewsapi_node_offline: { component: null, state: null },
  hpewsapi_disk_unhealthy: { component: null, state: null, media_type: null },
  hpewsapi_port_offline: { component: null, protocol: null, state: null },
  hpewsapi_cpg_not_normal: { cpg: null, state: null },
  hpewsapi_array_capacity_used_percent: {},
  hpewsapi_array_capacity_failed_bytes: {},
  hpewsapi_cpg_capacity_used_percent: { cpg: null },
  hpewsapi_rcg_not_healthy: {
    rcg: null,
    status: null,
    sync_status: null,
    target: null,
  },
  hpewsapi_array_latency_usec: { operation: ["read", "write"] },
  hpewsapi_array_cpu_busy_percent: {},
  // HPE Alletra 6000 / 5000 & HPE Nimble Storage series (#11856).
  hpenimble_alarm_open: {
    severity: ["critical", "warning"],
    category: null,
    object_name: null,
    description: null,
  },
  hpenimble_controller_unhealthy: { component: null, status: null },
  hpenimble_controller_temperature_celsius: { component: null },
  hpenimble_disk_unhealthy: { component: null, status: null },
  hpenimble_shelf_unhealthy: { component: null, status: null },
  hpenimble_port_offline: { component: null, protocol: null, status: null },
  hpenimble_array_capacity_used_percent: {},
  hpenimble_pool_capacity_used_percent: { pool: null },
  hpenimble_partner_unhealthy: { partner: null, target: null, status: null },
  hpenimble_array_latency_usec: { operation: ["read", "write"] },
};

/*
 * ONTAP's series as the real NetApp Harvest 26.11 served them
 * (Tests/Fixtures/NetAppHarvest/26.11.0): every label, with every value
 * the recordings hold. What no recording holds is Harvest's own word: the
 * labels its Health plugin sets on an HA alert (no recorded cluster had
 * one), ONTAP's EMS severities and the events of Harvest's default EMS
 * list a template watches.
 */
const ONTAP_DOCUMENTED_SERIES: Record<string, Record<string, Array<string>>> = {
  netapp_health_ha_alerts: {
    cluster: [],
    datacenter: [],
    node: [],
    partner: [],
    partner_state: [],
    state_description: [],
    takeover_possible: ["false"],
    severity: ["error"],
  },
};
const ONTAP_DOCUMENTED_VALUES: Record<string, Record<string, Array<string>>> = {
  netapp_ems_events: {
    severity: [
      "emergency",
      "alert",
      "error",
      "notice",
      "informational",
      "debug",
    ],
    message: ["sk.panic", "disk.outOfService", "monitor.fan.failed"],
  },
};
for (const [name, labels] of Object.entries({
  ...getRecordedSeriesLabels(),
  ...ONTAP_DOCUMENTED_SERIES,
})) {
  if (!name.startsWith("netapp_")) {
    continue;
  }
  const entry: Record<string, Array<string>> = {};
  for (const [label, values] of Object.entries(labels)) {
    entry[label] = Array.from(
      new Set([...values, ...(ONTAP_DOCUMENTED_VALUES[name]?.[label] || [])]),
    );
  }
  SERIES_LABELS[name] = entry;
}

/*
 * Series that carry the state in a LABEL with the value 1 (or a drive's
 * capacity): a filtered series exists only while the object is in that
 * state. Absence is healthy, so recovery must read no data as 0.
 */
const STATE_IN_A_LABEL_METRICS: Set<string> = new Set<string>([
  "purefa_alerts_open",
  "purefb_alerts_open",
  "purefa_hw_component_status",
  "purefa_drive_capacity_bytes",
  "purefa_host_connectivity_info",
  // ONTAP's open problems (Harvest's Health plugin), events and labels.
  "netapp_health_support_alerts",
  "netapp_health_ha_alerts",
  "netapp_health_disk_alerts",
  "netapp_health_shelf_alerts",
  "netapp_health_network_ethernet_port_alerts",
  "netapp_ems_events",
  "netapp_snapmirror_labels",
  "netapp_svm_labels",
  // A PowerMax alert, director, port or SRDF group while it is wrong.
  "powermax_alert_open",
  "powermax_director_offline",
  "powermax_port_offline",
  "powermax_srdf_group_not_healthy",
  // A PowerScale drive's status is a label of its size series.
  "powerscale_drive_size_bytes",
  // An HPE WSAPI alert, CPG, node, disk, port or Remote Copy group while unhealthy.
  "hpewsapi_alert_open",
  "hpewsapi_cpg_not_normal",
  "hpewsapi_node_offline",
  "hpewsapi_disk_unhealthy",
  "hpewsapi_port_offline",
  "hpewsapi_rcg_not_healthy",
  // An HPE Nimble alarm, controller, disk, shelf, port or replication partner while unhealthy.
  "hpenimble_alarm_open",
  "hpenimble_controller_unhealthy",
  "hpenimble_disk_unhealthy",
  "hpenimble_shelf_unhealthy",
  "hpenimble_port_offline",
  "hpenimble_partner_unhealthy",
]);

/*
 * purefb_hardware_health only ever emits 0 (unhealthy), 1 (healthy) and 2
 * (unused): a code, not a level. The shared 10% recovery dead band would
 * put recovery at `>= 1.1`, reachable by an empty slot but never by a
 * repaired blade.
 */
const BINARY_FLAG_METRICS: Set<string> = new Set<string>([
  "purefb_hardware_health",
  /*
   * Dell's state series: 1 while the part, volume or NAS server is in its
   * healthy state, 0 in any other (the node's after the agent reads its
   * state label). A dead band would put recovery at an unreachable 1.1.
   */
  "powerstore_hardware_Drive_state",
  "powerstore_hardware_node_state",
  "powerstore_hardware_Power_Supply_state",
  "powerstore_hardware_Fan_state",
  "powerstore_hardware_Battery_state",
  "powerstore_nas_server_operational_status",
  "powerstore_volume_state",
  "powerstore_cluster",
  // Harvest's states: 1 healthy, up, online, running or normal, 0 not.
  "netapp_cluster_new_status",
  "netapp_node_new_status",
  "netapp_aggr_new_status",
  "netapp_volume_new_status",
  "netapp_lun_new_status",
  "netapp_shelf_psu_status",
  "netapp_shelf_fan_status",
  // 1 while Unisphere collects the array's performance, 0 while it does not.
  "powermax_array_performance_collection",
  /*
   * OneFS's health (0 ok, 1 attention, 2 down, 3 invalid), a node's
   * read-only flag and a count of offline nodes: codes and small whole
   * numbers, which recover at the very line they fire on.
   */
  "powerscale_cluster_health",
  "powerscale_node_health",
  "powerscale_node_read_only",
  "powerscale_cluster_offline_nodes",
]);

interface Threshold {
  filterType: FilterType;
  value: number;
}

interface TemplateExpectation {
  id: string;
  system: StorageSystem;
  category: StorageArrayAlertTemplateCategory;
  severity: "Critical" | "Warning";
  rollingTime: RollingTime;
  aggregation: MetricsAggregationType;
  alias: string;
  metricName: string;
  attributes: Record<string, string>;
  groupBy: string | null;
  // The labels the object is named within, grouped by after groupBy.
  scope?: Array<string> | undefined;
  // A second query, and the quotient the criteria read.
  ratio?:
    | { alias: string; metricName: string; formulaAlias: string }
    | undefined;
  // An event's: it fires on any reading of the window past the line.
  fireOnAnyReading?: boolean | undefined;
  fire: Threshold;
  recoverFilterType: FilterType;
  treatNoDataAsZero: boolean;
}

function alertTemplate(
  id: string,
  system: StorageSystem,
  severity: "critical" | "warning",
): TemplateExpectation {
  return {
    id,
    system,
    category: "Array Health",
    severity: severity === "critical" ? "Critical" : "Warning",
    rollingTime: RollingTime.Past5Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: `${severity}_alerts`,
    metricName: system === FA ? "purefa_alerts_open" : "purefb_alerts_open",
    attributes: { severity },
    groupBy: "summary",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  };
}

function capacityTemplate(
  id: string,
  system: StorageSystem,
  percent: 80 | 90,
): TemplateExpectation {
  return {
    id,
    system,
    category: "Capacity",
    severity: percent === 90 ? "Critical" : "Warning",
    rollingTime:
      percent === 90 ? RollingTime.Past5Minutes : RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "capacity_used_percent",
    metricName:
      system === FA
        ? "purefa_array_space_utilization"
        : "purefb_array_space_utilization",
    attributes: system === FA ? {} : { type: "array" },
    groupBy: null,
    fire: { filterType: FilterType.GreaterThan, value: percent },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  };
}

// Each platform's identity series: its heartbeat.
const HEARTBEAT_METRIC: Record<string, string> = {
  [FA]: "purefa_info",
  [FB]: "purefb_info",
  [PS]: "powerstore_cluster",
  [POWERSCALE]: "powerscale_cluster_health",
  [ONTAP]: "netapp_cluster_new_status",
  [PM]: "powermax_array_info",
  [HPE]: "hpewsapi_array_info",
  [NIMBLE]: "hpenimble_array_info",
};

// The heartbeat: the platform's identity series, counted over the whole array.
function stoppedReportingTemplate(
  id: string,
  system: StorageSystem,
): TemplateExpectation {
  return {
    id,
    system,
    category: "Availability",
    severity: "Critical",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Count,
    alias: "samples_received",
    metricName: HEARTBEAT_METRIC[system]!,
    attributes: {},
    groupBy: null,
    // A count is never negative: this fires only through its no-data policy.
    fire: { filterType: FilterType.LessThan, value: 0 },
    recoverFilterType: FilterType.GreaterThanOrEqualTo,
    treatNoDataAsZero: false,
  };
}

// ONTAP's state as a 0/1 number: every reading of the window bad.
function ontapState(
  id: string,
  category: StorageArrayAlertTemplateCategory,
  severity: "Critical" | "Warning",
  alias: string,
  metricName: string,
  groupBy: string | null,
  scope?: Array<string>,
): TemplateExpectation {
  return {
    id,
    system: ONTAP,
    category,
    severity,
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Min,
    alias,
    metricName,
    attributes: {},
    groupBy,
    scope,
    fire: { filterType: FilterType.LessThan, value: 1 },
    recoverFilterType: FilterType.GreaterThanOrEqualTo,
    treatNoDataAsZero: false,
  };
}

// One series per open problem: there while ONTAP reports it.
function ontapOpenProblem(
  id: string,
  category: StorageArrayAlertTemplateCategory,
  severity: "Critical" | "Warning",
  alias: string,
  metricName: string,
  attributes: Record<string, string>,
  groupBy: string,
  options?: { scope?: Array<string>; rollingTime?: RollingTime },
): TemplateExpectation {
  return {
    id,
    system: ONTAP,
    category,
    severity,
    rollingTime: options?.rollingTime || RollingTime.Past5Minutes,
    aggregation: MetricsAggregationType.Max,
    alias,
    metricName,
    attributes,
    groupBy,
    scope: options?.scope,
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  };
}

// An EMS event: exported for the one poll that collected it.
function ontapEvent(
  id: string,
  category: StorageArrayAlertTemplateCategory,
  severity: "Critical" | "Warning",
  alias: string,
  attributes: Record<string, string>,
  groupBy: string,
): TemplateExpectation {
  return {
    ...ontapOpenProblem(
      id,
      category,
      severity,
      alias,
      "netapp_ems_events",
      attributes,
      groupBy,
    ),
    rollingTime: RollingTime.Past1Hour,
    fireOnAnyReading: true,
  };
}

// A reading above a line, recovered below it.
function ontapAbove(
  id: string,
  category: StorageArrayAlertTemplateCategory,
  severity: "Critical" | "Warning",
  rollingTime: RollingTime,
  aggregation: MetricsAggregationType,
  alias: string,
  metricName: string,
  groupBy: string | null,
  value: number,
  scope?: Array<string>,
): TemplateExpectation {
  return {
    id,
    system: ONTAP,
    category,
    severity,
    rollingTime,
    aggregation,
    alias,
    metricName,
    attributes: {},
    groupBy,
    scope,
    fire: { filterType: FilterType.GreaterThan, value },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  };
}

const ONTAP_EXPECTED_TEMPLATES: Array<TemplateExpectation> = [
  stoppedReportingTemplate("netapp-cluster-stopped-reporting", ONTAP),
  ontapState(
    "netapp-cluster-not-healthy",
    "Array Health",
    "Warning",
    "cluster_healthy",
    "netapp_cluster_new_status",
    null,
  ),
  ontapOpenProblem(
    "netapp-system-health-alert",
    "Array Health",
    "Warning",
    "system_health_alerts",
    "netapp_health_support_alerts",
    {},
    "name",
  ),
  ontapEvent(
    "netapp-emergency-ems-event",
    "Array Health",
    "Critical",
    "emergency_events",
    { severity: "emergency" },
    "message",
  ),
  ontapEvent(
    "netapp-alert-ems-event",
    "Array Health",
    "Critical",
    "alert_events",
    { severity: "alert" },
    "message",
  ),
  ontapEvent(
    "netapp-disk-out-of-service",
    "Hardware",
    "Warning",
    "disk_out_of_service_events",
    { message: "disk.outOfService" },
    "disk",
  ),
  ontapEvent(
    "netapp-node-panic",
    "Hardware",
    "Critical",
    "node_panic_events",
    { message: "sk.panic" },
    "node",
  ),
  ontapAbove(
    "netapp-aggregate-nearly-full",
    "Capacity",
    "Warning",
    RollingTime.Past15Minutes,
    MetricsAggregationType.Max,
    "aggregate_used_percent",
    "netapp_aggr_space_used_percent",
    "aggr",
    80,
  ),
  ontapAbove(
    "netapp-aggregate-full",
    "Capacity",
    "Critical",
    RollingTime.Past5Minutes,
    MetricsAggregationType.Max,
    "aggregate_used_percent",
    "netapp_aggr_space_used_percent",
    "aggr",
    90,
  ),
  ontapAbove(
    "netapp-volume-nearly-full",
    "Capacity",
    "Warning",
    RollingTime.Past15Minutes,
    MetricsAggregationType.Max,
    "volume_used_percent",
    "netapp_volume_size_used_percent",
    "volume",
    90,
    ["svm"],
  ),
  ontapAbove(
    "netapp-volume-full",
    "Capacity",
    "Critical",
    RollingTime.Past5Minutes,
    MetricsAggregationType.Max,
    "volume_used_percent",
    "netapp_volume_size_used_percent",
    "volume",
    98,
    ["svm"],
  ),
  ontapAbove(
    "netapp-read-latency-high",
    "Performance",
    "Warning",
    RollingTime.Past15Minutes,
    MetricsAggregationType.Avg,
    "read_latency_usec",
    "netapp_cluster_read_latency",
    null,
    10000,
  ),
  ontapAbove(
    "netapp-write-latency-high",
    "Performance",
    "Warning",
    RollingTime.Past15Minutes,
    MetricsAggregationType.Avg,
    "write_latency_usec",
    "netapp_cluster_write_latency",
    null,
    10000,
  ),
  ontapAbove(
    "netapp-volume-latency-high",
    "Performance",
    "Warning",
    RollingTime.Past15Minutes,
    MetricsAggregationType.Avg,
    "volume_read_latency_usec",
    "netapp_volume_read_latency",
    "volume",
    20000,
    ["svm"],
  ),
  ontapState(
    "netapp-node-not-healthy",
    "Hardware",
    "Critical",
    "node_healthy",
    "netapp_node_new_status",
    "node",
  ),
  ontapOpenProblem(
    "netapp-takeover-not-possible",
    "Hardware",
    "Critical",
    "takeover_not_possible",
    "netapp_health_ha_alerts",
    {},
    "node",
  ),
  ontapOpenProblem(
    "netapp-disk-failed",
    "Hardware",
    "Critical",
    "broken_disks",
    "netapp_health_disk_alerts",
    { container_type: "broken" },
    "disk",
  ),
  ontapOpenProblem(
    "netapp-shelf-fault",
    "Hardware",
    "Critical",
    "shelf_faults",
    "netapp_health_shelf_alerts",
    { severity: "error" },
    "shelf",
  ),
  ontapAbove(
    "netapp-node-fan-failed",
    "Hardware",
    "Warning",
    RollingTime.Past10Minutes,
    MetricsAggregationType.Max,
    "failed_fans",
    "netapp_node_failed_fan",
    "node",
    0,
  ),
  ontapAbove(
    "netapp-node-power-supply-failed",
    "Hardware",
    "Critical",
    RollingTime.Past10Minutes,
    MetricsAggregationType.Max,
    "failed_power_supplies",
    "netapp_node_failed_power",
    "node",
    0,
  ),
  ontapState(
    "netapp-shelf-power-supply-failed",
    "Hardware",
    "Critical",
    "shelf_power_supply_normal",
    "netapp_shelf_psu_status",
    "shelf",
  ),
  ontapState(
    "netapp-shelf-fan-failed",
    "Hardware",
    "Warning",
    "shelf_fan_normal",
    "netapp_shelf_fan_status",
    "shelf",
  ),
  ontapOpenProblem(
    "netapp-ethernet-port-down",
    "Hardware",
    "Warning",
    "ethernet_ports_down",
    "netapp_health_network_ethernet_port_alerts",
    {},
    "port",
    { scope: ["node"] },
  ),
  {
    ...ontapAbove(
      "netapp-fc-port-link-failures",
      "Hardware",
      "Warning",
      RollingTime.Past15Minutes,
      MetricsAggregationType.Max,
      "fc_link_failures",
      "netapp_fcp_link_failure",
      "port",
      0,
      ["node"],
    ),
    fireOnAnyReading: true,
  },
  {
    ...ontapAbove(
      "netapp-snapmirror-behind-schedule",
      "Replication",
      "Warning",
      RollingTime.Past15Minutes,
      MetricsAggregationType.Max,
      "lag_seconds",
      "netapp_snapmirror_lag_time",
      "destination_location",
      1.5,
    ),
    ratio: {
      alias: "schedule_seconds",
      metricName: "netapp_snapmirror_schedule_seconds",
      formulaAlias: "lag_over_schedule",
    },
  },
  ontapOpenProblem(
    "netapp-snapmirror-unhealthy",
    "Replication",
    "Critical",
    "unhealthy_relationships",
    "netapp_snapmirror_labels",
    { healthy: "false" },
    "destination_location",
  ),
  ontapAbove(
    "netapp-snapmirror-lag-day",
    "Replication",
    "Warning",
    RollingTime.Past15Minutes,
    MetricsAggregationType.Max,
    "lag_seconds",
    "netapp_snapmirror_lag_time",
    "destination_location",
    86400,
  ),
  ontapState(
    "netapp-aggregate-offline",
    "Availability",
    "Critical",
    "aggregate_online",
    "netapp_aggr_new_status",
    "aggr",
  ),
  ontapState(
    "netapp-volume-offline",
    "Availability",
    "Warning",
    "volume_online",
    "netapp_volume_new_status",
    "volume",
    ["svm"],
  ),
  ontapState(
    "netapp-lun-offline",
    "Availability",
    "Critical",
    "lun_online",
    "netapp_lun_new_status",
    "lun",
    ["volume", "svm"],
  ),
  ontapOpenProblem(
    "netapp-svm-stopped",
    "Availability",
    "Warning",
    "stopped_svms",
    "netapp_svm_labels",
    { state: "stopped", type: "data" },
    "svm",
    { rollingTime: RollingTime.Past10Minutes },
  ),
];

// A Dell PowerScale template: a code or a level, never a state label.
function powerScaleTemplate(
  expectation: Omit<
    TemplateExpectation,
    "system" | "attributes" | "treatNoDataAsZero"
  > & {
    attributes?: Record<string, string> | undefined;
    treatNoDataAsZero?: boolean | undefined;
  },
): TemplateExpectation {
  return {
    ...expectation,
    system: POWERSCALE,
    attributes: expectation.attributes || {},
    treatNoDataAsZero: expectation.treatNoDataAsZero || false,
  };
}

const POWERSCALE_TEMPLATES: Array<TemplateExpectation> = [
  stoppedReportingTemplate("powerscale-cluster-stopped-reporting", POWERSCALE),
  powerScaleTemplate({
    id: "powerscale-cluster-needs-attention",
    category: "Array Health",
    severity: "Warning",
    rollingTime: RollingTime.Past5Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "cluster_health",
    metricName: "powerscale_cluster_health",
    groupBy: null,
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
  }),
  powerScaleTemplate({
    id: "powerscale-cluster-down",
    category: "Array Health",
    severity: "Critical",
    rollingTime: RollingTime.Past5Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "cluster_health",
    metricName: "powerscale_cluster_health",
    groupBy: null,
    fire: { filterType: FilterType.GreaterThanOrEqualTo, value: 2 },
    recoverFilterType: FilterType.LessThan,
  }),
  powerScaleTemplate({
    id: "powerscale-node-offline",
    category: "Hardware",
    severity: "Critical",
    rollingTime: RollingTime.Past5Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "offline_nodes",
    metricName: "powerscale_cluster_offline_nodes",
    groupBy: null,
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
  }),
  powerScaleTemplate({
    id: "powerscale-node-needs-attention",
    category: "Hardware",
    severity: "Warning",
    rollingTime: RollingTime.Past5Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "node_health",
    metricName: "powerscale_node_health",
    groupBy: "node",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
  }),
  powerScaleTemplate({
    id: "powerscale-node-read-only",
    category: "Hardware",
    severity: "Warning",
    rollingTime: RollingTime.Past5Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "node_read_only",
    metricName: "powerscale_node_read_only",
    groupBy: "node",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
  }),
  powerScaleTemplate({
    id: "powerscale-drive-dead",
    category: "Hardware",
    severity: "Critical",
    rollingTime: RollingTime.Past5Minutes,
    aggregation: MetricsAggregationType.Count,
    alias: "dead_drives",
    metricName: "powerscale_drive_size_bytes",
    attributes: { status: "DEAD" },
    groupBy: "drive",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  }),
  powerScaleTemplate({
    id: "powerscale-drive-smartfailed",
    category: "Hardware",
    severity: "Warning",
    rollingTime: RollingTime.Past5Minutes,
    aggregation: MetricsAggregationType.Count,
    alias: "smartfailed_drives",
    metricName: "powerscale_drive_size_bytes",
    attributes: { status: "SMARTFAIL" },
    groupBy: "drive",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  }),
  powerScaleTemplate({
    id: "powerscale-capacity-high",
    category: "Capacity",
    severity: "Warning",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "capacity_used_percent",
    metricName: "powerscale_ifs_used_percent",
    groupBy: null,
    fire: { filterType: FilterType.GreaterThan, value: 80 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
  }),
  powerScaleTemplate({
    id: "powerscale-capacity-critical",
    category: "Capacity",
    severity: "Critical",
    rollingTime: RollingTime.Past5Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "capacity_used_percent",
    metricName: "powerscale_ifs_used_percent",
    groupBy: null,
    fire: { filterType: FilterType.GreaterThan, value: 90 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
  }),
  powerScaleTemplate({
    id: "powerscale-quota-near-limit",
    category: "Capacity",
    severity: "Warning",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "quota_used_percent",
    metricName: "powerscale_quota_used_percent",
    groupBy: "quota",
    fire: { filterType: FilterType.GreaterThan, value: 90 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
  }),
  powerScaleTemplate({
    id: "powerscale-quota-full",
    category: "Capacity",
    severity: "Critical",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "quota_used_percent",
    metricName: "powerscale_quota_used_percent",
    groupBy: "quota",
    fire: { filterType: FilterType.GreaterThanOrEqualTo, value: 100 },
    recoverFilterType: FilterType.LessThan,
  }),
  powerScaleTemplate({
    id: "powerscale-protocol-latency-high",
    category: "Performance",
    severity: "Warning",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "protocol_latency_usec",
    metricName: "powerscale_protocol_latency_microseconds",
    groupBy: "protocol",
    fire: { filterType: FilterType.GreaterThan, value: 20000 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
  }),
];

const EXPECTED_TEMPLATES: Array<TemplateExpectation> = [
  ...POWERSCALE_TEMPLATES,
  stoppedReportingTemplate("purefa-array-stopped-reporting", FA),
  stoppedReportingTemplate("purefb-array-stopped-reporting", FB),
  alertTemplate("purefa-critical-alerts", FA, "critical"),
  alertTemplate("purefa-warning-alerts", FA, "warning"),
  capacityTemplate("purefa-capacity-high", FA, 80),
  capacityTemplate("purefa-capacity-critical", FA, 90),
  {
    id: "purefa-read-latency-high",
    system: FA,
    category: "Performance",
    severity: "Warning",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Avg,
    alias: "read_latency_usec",
    metricName: "purefa_array_performance_latency_usec",
    attributes: { dimension: "usec_per_read_op" },
    groupBy: null,
    // 5 ms, in the series' own microseconds.
    fire: { filterType: FilterType.GreaterThan, value: 5000 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  {
    id: "purefa-write-latency-high",
    system: FA,
    category: "Performance",
    severity: "Warning",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Avg,
    alias: "write_latency_usec",
    metricName: "purefa_array_performance_latency_usec",
    attributes: { dimension: "usec_per_write_op" },
    groupBy: null,
    fire: { filterType: FilterType.GreaterThan, value: 5000 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  {
    id: "purefa-hardware-critical",
    system: FA,
    category: "Hardware",
    severity: "Critical",
    rollingTime: RollingTime.Past5Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "critical_components",
    metricName: "purefa_hw_component_status",
    attributes: { component_status: "critical" },
    groupBy: "component_name",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "purefa-hardware-degraded",
    system: FA,
    category: "Hardware",
    severity: "Warning",
    rollingTime: RollingTime.Past5Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "degraded_components",
    metricName: "purefa_hw_component_status",
    attributes: { component_status: "degraded" },
    groupBy: "component_name",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "purefa-drive-failed",
    system: FA,
    category: "Hardware",
    severity: "Critical",
    rollingTime: RollingTime.Past5Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "failed_drives",
    metricName: "purefa_drive_capacity_bytes",
    attributes: { component_status: "failed" },
    groupBy: "component_name",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "purefa-host-connectivity-critical",
    system: FA,
    category: "Hosts",
    severity: "Warning",
    rollingTime: RollingTime.Past5Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "hosts_without_redundancy",
    metricName: "purefa_host_connectivity_info",
    attributes: { status: "critical" },
    groupBy: "host",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "purefa-replica-link-lag",
    system: FA,
    category: "Replication",
    severity: "Warning",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "replica_lag_ms",
    metricName: "purefa_pod_replica_links_lag_max_msec",
    attributes: {},
    groupBy: "local_pod",
    // 60 s, in the series' own milliseconds.
    fire: { filterType: FilterType.GreaterThan, value: 60000 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  alertTemplate("purefb-critical-alerts", FB, "critical"),
  alertTemplate("purefb-warning-alerts", FB, "warning"),
  capacityTemplate("purefb-capacity-high", FB, 80),
  capacityTemplate("purefb-capacity-critical", FB, 90),
  {
    id: "purefb-hardware-unhealthy",
    system: FB,
    category: "Hardware",
    severity: "Critical",
    rollingTime: RollingTime.Past5Minutes,
    aggregation: MetricsAggregationType.Min,
    alias: "hardware_health",
    metricName: "purefb_hardware_health",
    attributes: {},
    groupBy: "name",
    fire: { filterType: FilterType.LessThan, value: 1 },
    recoverFilterType: FilterType.GreaterThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  {
    id: "purefb-read-latency-high",
    system: FB,
    category: "Performance",
    severity: "Warning",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Avg,
    alias: "read_latency_usec",
    metricName: "purefb_array_performance_latency_usec",
    attributes: { dimension: "usec_per_read_op", protocol: "all" },
    groupBy: null,
    // 10 ms, in microseconds.
    fire: { filterType: FilterType.GreaterThan, value: 10000 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  {
    id: "purefb-file-system-near-full",
    system: FB,
    category: "File Systems",
    severity: "Warning",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Min,
    alias: "available_ratio",
    metricName: "purefb_file_systems_space_bytes",
    attributes: { space: "available_ratio" },
    groupBy: "name",
    fire: { filterType: FilterType.LessThan, value: 0.1 },
    recoverFilterType: FilterType.GreaterThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  ...getPowerStoreTemplates(),
  ...ONTAP_EXPECTED_TEMPLATES,
  // Dell PowerMax, read by a probe from Unisphere (#11004).
  stoppedReportingTemplate("powermax-array-stopped-reporting", PM),
  {
    id: "powermax-critical-alerts",
    system: PM,
    category: "Array Health",
    severity: "Critical",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "critical_alerts",
    metricName: "powermax_alert_open",
    attributes: { severity: "critical" },
    groupBy: "description",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "powermax-warning-alerts",
    system: PM,
    category: "Array Health",
    severity: "Warning",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "warning_alerts",
    metricName: "powermax_alert_open",
    attributes: { severity: "warning" },
    groupBy: "description",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "powermax-director-offline",
    system: PM,
    category: "Hardware",
    severity: "Critical",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "director_offline",
    metricName: "powermax_director_offline",
    attributes: {},
    groupBy: "component",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "powermax-port-offline",
    system: PM,
    category: "Hardware",
    severity: "Warning",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "port_offline",
    metricName: "powermax_port_offline",
    attributes: {},
    groupBy: "component",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "powermax-srp-capacity-high",
    system: PM,
    category: "Capacity",
    severity: "Warning",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "srp_used_percent",
    metricName: "powermax_srp_capacity_used_percent",
    attributes: {},
    groupBy: "srp",
    fire: { filterType: FilterType.GreaterThan, value: 80 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  {
    id: "powermax-srp-capacity-critical",
    system: PM,
    category: "Capacity",
    severity: "Critical",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "srp_used_percent",
    metricName: "powermax_srp_capacity_used_percent",
    attributes: {},
    groupBy: "srp",
    fire: { filterType: FilterType.GreaterThan, value: 90 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  {
    id: "powermax-srdf-group-not-healthy",
    system: PM,
    category: "Replication",
    severity: "Critical",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "srdf_not_healthy",
    metricName: "powermax_srdf_group_not_healthy",
    attributes: {},
    groupBy: "srdf_group",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "powermax-srdf-lag-high",
    system: PM,
    category: "Replication",
    severity: "Warning",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Avg,
    alias: "srdf_lag_seconds",
    metricName: "powermax_srdf_group_lag_seconds",
    attributes: {},
    groupBy: "srdf_group",
    // Two minutes, in the series' own seconds.
    fire: { filterType: FilterType.GreaterThan, value: 120 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  {
    id: "powermax-storage-group-response-time-high",
    system: PM,
    category: "Performance",
    severity: "Warning",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Avg,
    alias: "storage_group_response_time_usec",
    metricName: "powermax_storage_group_response_time_usec",
    attributes: {},
    groupBy: "storage_group",
    // 5 ms, in the series' own microseconds.
    fire: { filterType: FilterType.GreaterThan, value: 5000 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  {
    id: "powermax-read-response-time-high",
    system: PM,
    category: "Performance",
    severity: "Warning",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Avg,
    alias: "read_response_time_usec",
    metricName: "powermax_array_response_time_usec",
    attributes: { operation: "read" },
    groupBy: null,
    fire: { filterType: FilterType.GreaterThan, value: 3000 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  {
    id: "powermax-write-response-time-high",
    system: PM,
    category: "Performance",
    severity: "Warning",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Avg,
    alias: "write_response_time_usec",
    metricName: "powermax_array_response_time_usec",
    attributes: { operation: "write" },
    groupBy: null,
    fire: { filterType: FilterType.GreaterThan, value: 3000 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  {
    id: "powermax-performance-collection-off",
    system: PM,
    category: "Array Health",
    severity: "Warning",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Min,
    alias: "performance_collection",
    metricName: "powermax_array_performance_collection",
    attributes: {},
    groupBy: null,
    // A 0-or-1 flag: fires at 0, recovers at exactly 1.
    fire: { filterType: FilterType.LessThan, value: 1 },
    recoverFilterType: FilterType.GreaterThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  // HPE 3PAR / Primera / Alletra WSAPI templates (#11842).
  stoppedReportingTemplate("hpewsapi-array-stopped-reporting", HPE),
  {
    id: "hpewsapi-critical-alerts",
    system: HPE,
    category: "Array Health",
    severity: "Critical",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "critical_alerts",
    metricName: "hpewsapi_alert_open",
    attributes: { severity: "critical" },
    groupBy: "description",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "hpewsapi-warning-alerts",
    system: HPE,
    category: "Array Health",
    severity: "Warning",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "warning_alerts",
    metricName: "hpewsapi_alert_open",
    attributes: { severity: "warning" },
    groupBy: "description",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "hpewsapi-node-offline",
    system: HPE,
    category: "Hardware",
    severity: "Critical",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "node_offline",
    metricName: "hpewsapi_node_offline",
    attributes: {},
    groupBy: "component",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "hpewsapi-disk-unhealthy",
    system: HPE,
    category: "Hardware",
    severity: "Critical",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "disk_unhealthy",
    metricName: "hpewsapi_disk_unhealthy",
    attributes: {},
    groupBy: "component",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "hpewsapi-port-offline",
    system: HPE,
    category: "Hardware",
    severity: "Warning",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "port_offline",
    metricName: "hpewsapi_port_offline",
    attributes: {},
    groupBy: "component",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "hpewsapi-cpg-not-normal",
    system: HPE,
    category: "Array Health",
    severity: "Critical",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "cpg_not_normal",
    metricName: "hpewsapi_cpg_not_normal",
    attributes: {},
    groupBy: "cpg",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "hpewsapi-capacity-high",
    system: HPE,
    category: "Capacity",
    severity: "Warning",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "array_used_percent",
    metricName: "hpewsapi_array_capacity_used_percent",
    attributes: {},
    groupBy: null,
    fire: { filterType: FilterType.GreaterThan, value: 80 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  {
    id: "hpewsapi-capacity-critical",
    system: HPE,
    category: "Capacity",
    severity: "Critical",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "array_used_percent",
    metricName: "hpewsapi_array_capacity_used_percent",
    attributes: {},
    groupBy: null,
    fire: { filterType: FilterType.GreaterThan, value: 90 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  {
    id: "hpewsapi-failed-capacity",
    system: HPE,
    category: "Hardware",
    severity: "Critical",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "failed_capacity_bytes",
    metricName: "hpewsapi_array_capacity_failed_bytes",
    attributes: {},
    groupBy: null,
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  {
    id: "hpewsapi-cpg-capacity-high",
    system: HPE,
    category: "Capacity",
    severity: "Warning",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "cpg_used_percent",
    metricName: "hpewsapi_cpg_capacity_used_percent",
    attributes: {},
    groupBy: "cpg",
    fire: { filterType: FilterType.GreaterThan, value: 80 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  {
    id: "hpewsapi-rcg-not-healthy",
    system: HPE,
    category: "Replication",
    severity: "Critical",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "rcg_not_healthy",
    metricName: "hpewsapi_rcg_not_healthy",
    attributes: {},
    groupBy: "rcg",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "hpewsapi-read-latency-high",
    system: HPE,
    category: "Performance",
    severity: "Warning",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Avg,
    alias: "read_latency_usec",
    metricName: "hpewsapi_array_latency_usec",
    attributes: { operation: "read" },
    groupBy: null,
    fire: { filterType: FilterType.GreaterThan, value: 5000 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  {
    id: "hpewsapi-write-latency-high",
    system: HPE,
    category: "Performance",
    severity: "Warning",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Avg,
    alias: "write_latency_usec",
    metricName: "hpewsapi_array_latency_usec",
    attributes: { operation: "write" },
    groupBy: null,
    fire: { filterType: FilterType.GreaterThan, value: 5000 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  {
    id: "hpewsapi-controller-cpu-high",
    system: HPE,
    category: "Performance",
    severity: "Warning",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Avg,
    alias: "controller_cpu_percent",
    metricName: "hpewsapi_array_cpu_busy_percent",
    attributes: {},
    groupBy: null,
    fire: { filterType: FilterType.GreaterThan, value: 85 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  // HPE Alletra 6000 / 5000 & HPE Nimble Storage templates (#11856).
  stoppedReportingTemplate("hpenimble-array-stopped-reporting", NIMBLE),
  {
    id: "hpenimble-critical-alarms",
    system: NIMBLE,
    category: "Array Health",
    severity: "Critical",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "critical_alarms",
    metricName: "hpenimble_alarm_open",
    attributes: { severity: "critical" },
    groupBy: "description",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "hpenimble-warning-alarms",
    system: NIMBLE,
    category: "Array Health",
    severity: "Warning",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "warning_alarms",
    metricName: "hpenimble_alarm_open",
    attributes: { severity: "warning" },
    groupBy: "description",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "hpenimble-controller-unhealthy",
    system: NIMBLE,
    category: "Hardware",
    severity: "Critical",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "controller_unhealthy",
    metricName: "hpenimble_controller_unhealthy",
    attributes: {},
    groupBy: "component",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "hpenimble-controller-temp-high",
    system: NIMBLE,
    category: "Hardware",
    severity: "Warning",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "controller_temp_celsius",
    metricName: "hpenimble_controller_temperature_celsius",
    attributes: {},
    groupBy: "component",
    fire: { filterType: FilterType.GreaterThan, value: 65 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  {
    id: "hpenimble-disk-unhealthy",
    system: NIMBLE,
    category: "Hardware",
    severity: "Critical",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "disk_unhealthy",
    metricName: "hpenimble_disk_unhealthy",
    attributes: {},
    groupBy: "component",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "hpenimble-shelf-unhealthy",
    system: NIMBLE,
    category: "Hardware",
    severity: "Critical",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "shelf_unhealthy",
    metricName: "hpenimble_shelf_unhealthy",
    attributes: {},
    groupBy: "component",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "hpenimble-port-offline",
    system: NIMBLE,
    category: "Hardware",
    severity: "Warning",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "port_offline",
    metricName: "hpenimble_port_offline",
    attributes: {},
    groupBy: "component",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "hpenimble-capacity-high",
    system: NIMBLE,
    category: "Capacity",
    severity: "Warning",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "capacity_used_percent",
    metricName: "hpenimble_array_capacity_used_percent",
    attributes: {},
    groupBy: null,
    fire: { filterType: FilterType.GreaterThan, value: 80 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  {
    id: "hpenimble-capacity-critical",
    system: NIMBLE,
    category: "Capacity",
    severity: "Critical",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "capacity_used_percent",
    metricName: "hpenimble_array_capacity_used_percent",
    attributes: {},
    groupBy: null,
    fire: { filterType: FilterType.GreaterThan, value: 90 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  {
    id: "hpenimble-pool-capacity-high",
    system: NIMBLE,
    category: "Capacity",
    severity: "Warning",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "pool_used_percent",
    metricName: "hpenimble_pool_capacity_used_percent",
    attributes: {},
    groupBy: "pool",
    fire: { filterType: FilterType.GreaterThan, value: 85 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  {
    id: "hpenimble-partner-unhealthy",
    system: NIMBLE,
    category: "Replication",
    severity: "Critical",
    rollingTime: RollingTime.Past10Minutes,
    aggregation: MetricsAggregationType.Max,
    alias: "partner_unhealthy",
    metricName: "hpenimble_partner_unhealthy",
    attributes: {},
    groupBy: "partner",
    fire: { filterType: FilterType.GreaterThan, value: 0 },
    recoverFilterType: FilterType.EqualTo,
    treatNoDataAsZero: true,
  },
  {
    id: "hpenimble-read-latency-high",
    system: NIMBLE,
    category: "Performance",
    severity: "Warning",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Avg,
    alias: "read_latency_usec",
    metricName: "hpenimble_array_latency_usec",
    attributes: { operation: "read" },
    groupBy: null,
    fire: { filterType: FilterType.GreaterThan, value: 10000 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
  {
    id: "hpenimble-write-latency-high",
    system: NIMBLE,
    category: "Performance",
    severity: "Warning",
    rollingTime: RollingTime.Past15Minutes,
    aggregation: MetricsAggregationType.Avg,
    alias: "write_latency_usec",
    metricName: "hpenimble_array_latency_usec",
    attributes: { operation: "write" },
    groupBy: null,
    fire: { filterType: FilterType.GreaterThan, value: 10000 },
    recoverFilterType: FilterType.LessThanOrEqualTo,
    treatNoDataAsZero: false,
  },
];

/*
 * Dell PowerStore's: one incident per appliance for its space and latency,
 * per part, volume, NAS server, file system and witness for theirs.
 * PowerStore samples every five minutes, so every window holds two samples
 * or more. Its own alerts arrive as logs (StorageArrayLogAlertTemplates).
 */
function getPowerStoreTemplates(): Array<TemplateExpectation> {
  const perAppliance: (
    id: string,
    data: Partial<TemplateExpectation>,
  ) => TemplateExpectation = (
    id: string,
    data: Partial<TemplateExpectation>,
  ): TemplateExpectation => {
    return {
      id,
      system: PS,
      category: "Capacity",
      severity: "Warning",
      rollingTime: RollingTime.Past15Minutes,
      aggregation: MetricsAggregationType.Max,
      alias: "",
      metricName: "",
      attributes: {},
      groupBy: "appliance_id",
      fire: { filterType: FilterType.GreaterThan, value: 0 },
      recoverFilterType: FilterType.LessThanOrEqualTo,
      treatNoDataAsZero: false,
      ...data,
    };
  };
  // A 1-while-healthy state, one incident per object.
  const unhealthy: (
    id: string,
    data: Partial<TemplateExpectation>,
  ) => TemplateExpectation = (
    id: string,
    data: Partial<TemplateExpectation>,
  ): TemplateExpectation => {
    return {
      id,
      system: PS,
      category: "Hardware",
      severity: "Warning",
      rollingTime: RollingTime.Past10Minutes,
      aggregation: MetricsAggregationType.Min,
      alias: "",
      metricName: "",
      attributes: {},
      groupBy: "name",
      fire: { filterType: FilterType.LessThan, value: 1 },
      recoverFilterType: FilterType.GreaterThanOrEqualTo,
      treatNoDataAsZero: false,
      ...data,
    };
  };
  return [
    stoppedReportingTemplate("powerstore-array-stopped-reporting", PS),
    perAppliance("powerstore-capacity-high", {
      alias: "capacity_used_percent",
      metricName: "powerstore_cap_physical_used_percent",
      fire: { filterType: FilterType.GreaterThan, value: 80 },
    }),
    perAppliance("powerstore-capacity-critical", {
      severity: "Critical",
      alias: "capacity_used_percent",
      metricName: "powerstore_cap_physical_used_percent",
      fire: { filterType: FilterType.GreaterThan, value: 90 },
    }),
    perAppliance("powerstore-read-latency-high", {
      category: "Performance",
      aggregation: MetricsAggregationType.Avg,
      alias: "read_latency_usec",
      metricName: "powerstore_perf_avg_read_latency",
      // 5 ms, in the series' own microseconds.
      fire: { filterType: FilterType.GreaterThan, value: 5000 },
    }),
    perAppliance("powerstore-write-latency-high", {
      category: "Performance",
      aggregation: MetricsAggregationType.Avg,
      alias: "write_latency_usec",
      metricName: "powerstore_perf_avg_write_latency",
      fire: { filterType: FilterType.GreaterThan, value: 5000 },
    }),
    unhealthy("powerstore-drive-unhealthy", {
      severity: "Critical",
      alias: "drive_healthy",
      metricName: "powerstore_hardware_Drive_state",
    }),
    unhealthy("powerstore-node-unhealthy", {
      severity: "Critical",
      alias: "node_healthy",
      metricName: "powerstore_hardware_node_state",
    }),
    unhealthy("powerstore-power-supply-unhealthy", {
      alias: "power_supply_healthy",
      metricName: "powerstore_hardware_Power_Supply_state",
    }),
    unhealthy("powerstore-fan-unhealthy", {
      alias: "fan_healthy",
      metricName: "powerstore_hardware_Fan_state",
    }),
    unhealthy("powerstore-battery-unhealthy", {
      alias: "battery_healthy",
      metricName: "powerstore_hardware_Battery_state",
    }),
    unhealthy("powerstore-drive-endurance-low", {
      rollingTime: RollingTime.Past15Minutes,
      alias: "endurance_remaining_percent",
      metricName: "powerstore_wear_metrics_by_drive",
      // Below 10% of its rated endurance left.
      fire: { filterType: FilterType.LessThan, value: 10 },
    }),
    unhealthy("powerstore-nas-server-not-started", {
      category: "File Systems",
      aggregation: MetricsAggregationType.Max,
      alias: "nas_server_started",
      metricName: "powerstore_nas_server_operational_status",
    }),
    unhealthy("powerstore-volume-not-ready", {
      category: "Array Health",
      rollingTime: RollingTime.Past15Minutes,
      aggregation: MetricsAggregationType.Max,
      alias: "volume_ready",
      metricName: "powerstore_volume_state",
    }),
    {
      id: "powerstore-file-system-near-full",
      system: PS,
      category: "File Systems",
      severity: "Warning",
      rollingTime: RollingTime.Past15Minutes,
      aggregation: MetricsAggregationType.Max,
      alias: "file_system_used_percent",
      metricName: "powerstore_filesystem_logical_used_percent",
      attributes: {},
      groupBy: "name",
      fire: { filterType: FilterType.GreaterThan, value: 90 },
      recoverFilterType: FilterType.LessThanOrEqualTo,
      treatNoDataAsZero: false,
    },
    unhealthy("powerstore-cluster-not-configured", {
      category: "Array Health",
      aggregation: MetricsAggregationType.Max,
      alias: "cluster_configured",
      metricName: "powerstore_cluster",
      groupBy: null,
    }),
    {
      id: "powerstore-metro-witness-not-ok",
      system: PS,
      category: "Replication",
      severity: "Warning",
      rollingTime: RollingTime.Past10Minutes,
      aggregation: MetricsAggregationType.Min,
      alias: "witness_state",
      metricName: "powerstore_metro_witness_status",
      attributes: {},
      groupBy: "name",
      // 0 is OK; any other state, held for the whole window, fires.
      fire: { filterType: FilterType.GreaterThan, value: 0 },
      recoverFilterType: FilterType.EqualTo,
      treatNoDataAsZero: false,
    },
  ];
}

// The expectation of one template, by its id.
function expectationOf(id: string): TemplateExpectation {
  return EXPECTED_TEMPLATES.find((t: TemplateExpectation): boolean => {
    return t.id === id;
  })!;
}

function buildArgs(): StorageArrayAlertTemplateArgs {
  return {
    arrayIdentifier: "pure-prod-01",
    onlineMonitorStatusId: ObjectID.generate(),
    offlineMonitorStatusId: ObjectID.generate(),
    defaultIncidentSeverityId: ObjectID.generate(),
    defaultAlertSeverityId: ObjectID.generate(),
    monitorName: "Test Monitor",
  };
}

function getStorageArrayMonitor(
  step: MonitorStep,
): MonitorStepStorageArrayMonitor {
  const monitor: MonitorStepStorageArrayMonitor | undefined =
    step.data?.storageArrayMonitor;
  if (!monitor) {
    throw new Error("storageArrayMonitor missing from monitor step");
  }
  return monitor;
}

function getCriteriaInstances(
  step: MonitorStep,
): Array<MonitorCriteriaInstance> {
  const instances: Array<MonitorCriteriaInstance> | undefined =
    step.data?.monitorCriteria.data?.monitorCriteriaInstanceArray;
  if (!instances || instances.length === 0) {
    throw new Error("monitorCriteria missing from monitor step");
  }
  return instances;
}

function queryConfigsOf(step: MonitorStep): Array<any> {
  return getStorageArrayMonitor(step).metricViewConfig
    .queryConfigs as Array<any>;
}

function filtersOf(instance: MonitorCriteriaInstance): Array<CriteriaFilter> {
  return (instance.data?.filters || []) as Array<CriteriaFilter>;
}

function systemOf(template: StorageArrayAlertTemplate): StorageSystem {
  expect(template.storageSystems).toHaveLength(1);
  return template.storageSystems[0]!;
}

function isBinaryFlagTemplate(step: MonitorStep): boolean {
  return queryConfigsOf(step).some((queryConfig: any) => {
    return BINARY_FLAG_METRICS.has(
      queryConfig.metricQueryData.filterData.metricName,
    );
  });
}

function expectedRecoveryValue(fire: Threshold, isBinary: boolean): number {
  if (isBinary) {
    return fire.value;
  }
  return (
    getRecoveryThreshold({ filterType: fire.filterType, value: fire.value }) ??
    fire.value
  );
}

// Run a filter through the real evaluator against a window holding one value.
function matchesSustainedWindow(
  filter: CriteriaFilter,
  value: number,
): boolean {
  return (
    CompareCriteria.compareCriteriaNumbers({
      value: [value, value, value, value, value],
      threshold: filter.value as number,
      criteriaFilter: filter,
    }) !== null
  );
}

const ALL_TEMPLATES: Array<StorageArrayAlertTemplate> =
  getAllStorageArrayAlertTemplates();

const TEMPLATE_CASES: Array<[string, StorageArrayAlertTemplate]> =
  ALL_TEMPLATES.map(
    (
      template: StorageArrayAlertTemplate,
    ): [string, StorageArrayAlertTemplate] => {
      return [template.id, template];
    },
  );

/*
 * The heartbeats, one per platform: they count the platform's identity
 * series over the whole array (no object, no filter, no group-by) and fire
 * only on an empty window, so the per-object invariants below run over
 * every OTHER template and the heartbeats have their own suite.
 */
const STOPPED_REPORTING_IDS: Array<string> = [
  "purefa-array-stopped-reporting",
  "purefb-array-stopped-reporting",
  "powerstore-array-stopped-reporting",
  "netapp-cluster-stopped-reporting",
  "powermax-array-stopped-reporting",
  "powerscale-cluster-stopped-reporting",
  "hpewsapi-array-stopped-reporting",
  "hpenimble-array-stopped-reporting",
];

const PER_OBJECT_TEMPLATE_CASES: Array<[string, StorageArrayAlertTemplate]> =
  TEMPLATE_CASES.filter(
    (templateCase: [string, StorageArrayAlertTemplate]): boolean => {
      return !STOPPED_REPORTING_IDS.includes(templateCase[0]);
    },
  );

describe("StorageArrayAlertTemplates - registry", () => {
  test("template ids are unique and match the expectation table exactly", () => {
    const ids: Array<string> = ALL_TEMPLATES.map(
      (t: StorageArrayAlertTemplate) => {
        return t.id;
      },
    );
    expect(new Set(ids).size).toBe(ids.length);
    expect([...ids].sort()).toEqual(
      EXPECTED_TEMPLATES.map((t: TemplateExpectation) => {
        return t.id;
      }).sort(),
    );
  });

  test("ships one hundred and twenty-two templates: twelve FlashArray, eight FlashBlade, sixteen PowerStore, thirty-one ONTAP, thirteen PowerMax, thirteen PowerScale, fifteen HPE 3PAR/Primera/Alletra and fourteen HPE Alletra 6000/Nimble, each led by its heartbeat", () => {
    expect(ALL_TEMPLATES).toHaveLength(122);
    expect(getStorageArrayAlertTemplatesForSystem(FA)).toHaveLength(12);
    expect(getStorageArrayAlertTemplatesForSystem(FB)).toHaveLength(8);
    expect(getStorageArrayAlertTemplatesForSystem(PS)).toHaveLength(16);
    expect(getStorageArrayAlertTemplatesForSystem(ONTAP)).toHaveLength(31);
    expect(getStorageArrayAlertTemplatesForSystem(PM)).toHaveLength(13);
    expect(getStorageArrayAlertTemplatesForSystem(PM)[0]!.id).toBe(
      "powermax-array-stopped-reporting",
    );
    expect(getStorageArrayAlertTemplatesForSystem(POWERSCALE)).toHaveLength(13);
    expect(getStorageArrayAlertTemplatesForSystem(POWERSCALE)[0]!.id).toBe(
      "powerscale-cluster-stopped-reporting",
    );
    expect(getStorageArrayAlertTemplatesForSystem(HPE)).toHaveLength(15);
    expect(getStorageArrayAlertTemplatesForSystem(HPE)[0]!.id).toBe(
      "hpewsapi-array-stopped-reporting",
    );
    expect(getStorageArrayAlertTemplatesForSystem(NIMBLE)).toHaveLength(14);
    expect(getStorageArrayAlertTemplatesForSystem(NIMBLE)[0]!.id).toBe(
      "hpenimble-array-stopped-reporting",
    );
    expect(getStorageArrayAlertTemplatesForSystem(FA)[0]!.id).toBe(
      "purefa-array-stopped-reporting",
    );
    expect(getStorageArrayAlertTemplatesForSystem(FB)[0]!.id).toBe(
      "purefb-array-stopped-reporting",
    );
    expect(getStorageArrayAlertTemplatesForSystem(PS)[0]!.id).toBe(
      "powerstore-array-stopped-reporting",
    );
    expect(getStorageArrayAlertTemplatesForSystem(ONTAP)[0]!.id).toBe(
      "netapp-cluster-stopped-reporting",
    );
  });

  test("every template id carries its platform's prefix", () => {
    for (const template of ALL_TEMPLATES) {
      const platform: { templatePrefix: string } | undefined = PLATFORMS.find(
        (candidate: { system: StorageSystem }): boolean => {
          return candidate.system === systemOf(template);
        },
      );
      expect(platform).toBeDefined();
      expect(template.id.startsWith(platform!.templatePrefix)).toBe(true);
      expect(template.id).toMatch(/^[a-z0-9-]+$/);
    }
  });

  test("template names are unique within a platform", () => {
    for (const system of [FA, FB, PS, ONTAP, PM, POWERSCALE, HPE, NIMBLE]) {
      const names: Array<string> = getStorageArrayAlertTemplatesForSystem(
        system,
      ).map((t: StorageArrayAlertTemplate) => {
        return t.name;
      });
      expect(new Set(names).size).toBe(names.length);
    }
  });

  test("getStorageArrayAlertTemplateById round-trips every template and misses unknown ids", () => {
    for (const template of ALL_TEMPLATES) {
      expect(getStorageArrayAlertTemplateById(template.id)?.id).toBe(
        template.id,
      );
    }
    expect(
      getStorageArrayAlertTemplateById("ceph-health-error"),
    ).toBeUndefined();
    expect(getStorageArrayAlertTemplateById("")).toBeUndefined();
  });

  test("getStorageArrayAlertTemplatesByCategory partitions the registry", () => {
    const categories: Array<StorageArrayAlertTemplateCategory> = [
      "Availability",
      "Array Health",
      "Capacity",
      "Performance",
      "Hardware",
      "Hosts",
      "Replication",
      "File Systems",
    ];

    let total: number = 0;
    for (const category of categories) {
      const templates: Array<StorageArrayAlertTemplate> =
        getStorageArrayAlertTemplatesByCategory(category);
      expect(templates.length).toBeGreaterThan(0);
      for (const template of templates) {
        expect(template.category).toBe(category);
      }
      total += templates.length;
    }
    expect(total).toBe(ALL_TEMPLATES.length);
  });

  test("getStorageArrayAlertTemplatesForSystem returns only that platform's templates", () => {
    for (const system of [FA, FB, PS, ONTAP, PM, POWERSCALE, HPE, NIMBLE]) {
      for (const template of getStorageArrayAlertTemplatesForSystem(system)) {
        expect(template.storageSystems).toEqual([system]);
      }
    }
  });

  test.each([
    ["null", null],
    ["undefined", undefined],
    ["the empty string", ""],
    ["an unknown platform", "hitachi.vsp"],
  ])(
    "an array whose platform is %s gets every template",
    (_: string, system: string | null | undefined) => {
      expect(
        getStorageArrayAlertTemplatesForSystem(system).map(
          (t: StorageArrayAlertTemplate) => {
            return t.id;
          },
        ),
      ).toEqual(
        ALL_TEMPLATES.map((t: StorageArrayAlertTemplate) => {
          return t.id;
        }),
      );
    },
  );

  test("the every-template list names each template with its platform, so names stay unique", () => {
    const mixed: Array<StorageArrayAlertTemplate> =
      getStorageArrayAlertTemplatesForSystem(null);
    const names: Array<string> = mixed.map((t: StorageArrayAlertTemplate) => {
      return t.name;
    });
    expect(new Set(names).size).toBe(names.length);
    expect(names).toContain("Capacity Above 80% (FlashArray)");
    expect(names).toContain("Capacity Above 80% (FlashBlade)");
    expect(names).toContain("Capacity Above 80% (PowerStore)");
    // The platform's own list keeps the plain names.
    expect(
      getStorageArrayAlertTemplatesForSystem(FA).map(
        (t: StorageArrayAlertTemplate) => {
          return t.name;
        },
      ),
    ).toContain("Capacity Above 80%");
    // Renaming the copies never touches the shared template objects.
    expect(getStorageArrayAlertTemplateById("purefa-capacity-high")?.name).toBe(
      "Capacity Above 80%",
    );
  });

  test("every platform covers alerts, capacity, latency and hardware", () => {
    for (const system of [FA, FB, PS, ONTAP, PM, POWERSCALE, HPE, NIMBLE]) {
      const categories: Set<string> = new Set(
        getStorageArrayAlertTemplatesForSystem(system).map(
          (t: StorageArrayAlertTemplate) => {
            return t.category;
          },
        ),
      );
      for (const category of [
        "Array Health",
        "Capacity",
        "Performance",
        "Hardware",
      ]) {
        expect(categories.has(category)).toBe(true);
      }
    }
  });

  test("severities are the two-member vocabulary the recommendation mapper understands", () => {
    for (const template of ALL_TEMPLATES) {
      expect(["Critical", "Warning"]).toContain(template.severity);
    }
  });
});

describe("StorageArrayAlertTemplates - enumerated invariants (every template)", () => {
  test.each(TEMPLATE_CASES)(
    "%s builds a valid Storage Array MonitorStep",
    (_id: string, template: StorageArrayAlertTemplate) => {
      const args: StorageArrayAlertTemplateArgs = buildArgs();
      const step: MonitorStep = template.getMonitorStep(args);
      const monitor: MonitorStepStorageArrayMonitor =
        getStorageArrayMonitor(step);

      // The array identity and platform are injected from the template.
      expect(monitor.arrayIdentifier).toBe(args.arrayIdentifier);
      expect(monitor.storageSystem).toBe(systemOf(template));
      expect(monitor.resourceFilters).toEqual({});
      if (expectationOf(template.id).ratio) {
        expect(monitor.metricViewConfig.queryConfigs).toHaveLength(2);
        expect(monitor.metricViewConfig.formulaConfigs).toHaveLength(1);
      } else {
        expect(monitor.metricViewConfig.queryConfigs).toHaveLength(1);
        expect(monitor.metricViewConfig.formulaConfigs).toEqual([]);
      }

      // Only the storage array sub-config is populated.
      expect(step.data?.cephMonitor).toBeUndefined();
      expect(step.data?.metricMonitor).toBeUndefined();
      expect(step.data?.kubernetesMonitor).toBeUndefined();
      expect(step.data?.proxmoxMonitor).toBeUndefined();
      expect(step.data?.vmwareMonitor).toBeUndefined();
      expect(step.data?.logMonitor).toBeUndefined();

      // One unhealthy instance, then the Healthy recovery.
      const instances: Array<MonitorCriteriaInstance> =
        getCriteriaInstances(step);
      expect(instances).toHaveLength(2);
      const [offline, online] = instances as [
        MonitorCriteriaInstance,
        MonitorCriteriaInstance,
      ];

      expect(offline.data?.monitorStatusId).toBe(args.offlineMonitorStatusId);
      expect(offline.data?.changeMonitorStatus).toBe(true);
      expect(offline.data?.createIncidents).toBe(true);
      expect(offline.data?.createAlerts).toBe(true);
      expect(offline.data?.incidents).toHaveLength(1);
      expect(offline.data?.alerts).toHaveLength(1);
      expect(offline.data?.incidents?.[0]?.autoResolveIncident).toBe(true);
      expect(offline.data?.alerts?.[0]?.autoResolveAlert).toBe(true);
      expect(offline.data?.incidents?.[0]?.incidentSeverityId).toBe(
        args.defaultIncidentSeverityId,
      );
      expect(offline.data?.alerts?.[0]?.alertSeverityId).toBe(
        args.defaultAlertSeverityId,
      );

      expect(online.data?.monitorStatusId).toBe(args.onlineMonitorStatusId);
      expect(online.data?.createIncidents).toBe(false);
      expect(online.data?.createAlerts).toBe(false);
      expect(online.data?.incidents).toEqual([]);
      expect(online.data?.name).toBe("Healthy");
    },
  );

  test.each(TEMPLATE_CASES)(
    "%s passes MonitorStep validation for MonitorType.StorageArray",
    (_id: string, template: StorageArrayAlertTemplate) => {
      const step: MonitorStep = template.getMonitorStep(buildArgs());
      expect(
        MonitorStep.getValidationError(step, MonitorType.StorageArray),
      ).toBeNull();
    },
  );

  test.each(TEMPLATE_CASES)(
    "%s survives a JSON round trip",
    (_id: string, template: StorageArrayAlertTemplate) => {
      const step: MonitorStep = template.getMonitorStep(buildArgs());
      const json: JSONObject = step.toJSON();
      const restored: MonitorStep = MonitorStep.fromJSON(
        JSON.parse(JSON.stringify(json)) as JSONObject,
      );

      expect(restored.data?.storageArrayMonitor).toEqual(
        step.data?.storageArrayMonitor,
      );
      expect(getCriteriaInstances(restored)).toHaveLength(2);
      expect(
        filtersOf(getCriteriaInstances(restored)[0]!).map(
          (f: CriteriaFilter) => {
            return [f.filterType, f.value];
          },
        ),
      ).toEqual(
        filtersOf(getCriteriaInstances(step)[0]!).map((f: CriteriaFilter) => {
          return [f.filterType, f.value];
        }),
      );
      expect(
        MonitorStep.getValidationError(restored, MonitorType.StorageArray),
      ).toBeNull();
    },
  );

  test.each(PER_OBJECT_TEMPLATE_CASES)(
    "%s reads a catalog metric of its own platform, and the entry means exactly the template's filter",
    (_id: string, template: StorageArrayAlertTemplate) => {
      for (const queryConfig of queryConfigsOf(
        template.getMonitorStep(buildArgs()),
      )) {
        const filterData: any = queryConfig.metricQueryData.filterData;
        const definition: StorageArrayMetricDefinition | undefined =
          getStorageArrayMetric(filterData.metricName, filterData.attributes);

        expect(definition).toBeDefined();
        expect(definition!.metricName).toBe(filterData.metricName);
        expect(definition!.storageSystems).toContain(systemOf(template));
        // Everything the catalog entry pins, the template pins too.
        expect(filterData.attributes).toMatchObject(
          definition!.attributes || {},
        );
      }
    },
  );

  test.each(TEMPLATE_CASES)(
    "%s resolves every criteria alias",
    (_id: string, template: StorageArrayAlertTemplate) => {
      const step: MonitorStep = template.getMonitorStep(buildArgs());
      const aliases: Set<string> = new Set([
        ...queryConfigsOf(step).map((queryConfig: any) => {
          return queryConfig.metricAliasData.metricVariable;
        }),
        ...(
          step.data?.storageArrayMonitor?.metricViewConfig.formulaConfigs || []
        ).map((formula: any) => {
          return formula.metricAliasData.metricVariable;
        }),
      ]);
      for (const instance of getCriteriaInstances(step)) {
        for (const filter of filtersOf(instance)) {
          expect(aliases).toContain(filter.metricMonitorOptions?.metricAlias);
        }
      }
    },
  );

  test.each(PER_OBJECT_TEMPLATE_CASES)(
    "%s filters only on bare labels its series carries, with values the exporter emits",
    (_id: string, template: StorageArrayAlertTemplate) => {
      for (const queryConfig of queryConfigsOf(
        template.getMonitorStep(buildArgs()),
      )) {
        const filterData: any = queryConfig.metricQueryData.filterData;
        const labels: Record<string, Array<string> | null> | undefined =
          SERIES_LABELS[filterData.metricName];
        expect(labels).toBeDefined();

        for (const [key, value] of Object.entries(
          filterData.attributes as Record<string, unknown>,
        )) {
          // Datapoint labels are stored bare; a prefix would match nothing.
          expect(key.startsWith("resource.")).toBe(false);
          expect(typeof value).toBe("string");
          expect(Object.keys(labels!)).toContain(key);
          const allowed: Array<string> | null | undefined = labels![key];
          if (allowed) {
            expect(allowed).toContain(value);
          }
        }
      }
    },
  );

  test.each(PER_OBJECT_TEMPLATE_CASES)(
    "%s groups by the label naming the object its metric describes",
    (_id: string, template: StorageArrayAlertTemplate) => {
      const step: MonitorStep = template.getMonitorStep(buildArgs());

      for (const queryConfig of queryConfigsOf(step)) {
        const filterData: any = queryConfig.metricQueryData.filterData;
        const groupBys: Array<string> =
          queryConfig.metricQueryData.groupByAttributeKeys || [];
        const definition: StorageArrayMetricDefinition = getStorageArrayMetric(
          filterData.metricName,
          filterData.attributes,
        )!;

        expect(groupBys.length).toBeLessThanOrEqual(3);
        for (const key of groupBys) {
          expect(key.startsWith("resource.")).toBe(false);
          expect(Object.keys(SERIES_LABELS[filterData.metricName]!)).toContain(
            key,
          );
        }

        if (
          definition.defaultResourceScope !== StorageArrayResourceScope.Array
        ) {
          /*
           * A per-object metric must fire one incident per object, grouped
           * by the very label a resource filter on it would use.
           */
          expect(groupBys[0]).toEqual(
            getStorageArrayObjectLabel(
              definition.defaultResourceScope,
              systemOf(template),
              filterData.metricName,
            ),
          );
          // Then the labels its name is unique within (an ONTAP volume's svm).
          expect(groupBys.slice(1)).toEqual(
            expectationOf(template.id).scope || [],
          );
        }
      }

      // The worker and the evaluator agree on what the step is grouped by.
      expect(MonitorStep.getGroupByAttributeKeys(step)).toEqual(
        queryConfigsOf(step)[0].metricQueryData.groupByAttributeKeys || [],
      );
    },
  );

  test.each(TEMPLATE_CASES)(
    "%s has disjoint fire/recover thresholds on the same alias",
    (_id: string, template: StorageArrayAlertTemplate) => {
      const step: MonitorStep = template.getMonitorStep(buildArgs());
      const instances: Array<MonitorCriteriaInstance> =
        getCriteriaInstances(step);
      const onlineFilters: Array<CriteriaFilter> = filtersOf(
        instances[instances.length - 1]!,
      );
      const isBinary: boolean = isBinaryFlagTemplate(step);

      for (const offline of instances.slice(0, -1)) {
        for (const fireFilter of filtersOf(offline)) {
          const recoverFilter: CriteriaFilter | undefined = onlineFilters.find(
            (f: CriteriaFilter) => {
              return (
                f.metricMonitorOptions?.metricAlias ===
                fireFilter.metricMonitorOptions?.metricAlias
              );
            },
          );
          expect(recoverFilter).toBeDefined();

          const fire: Threshold = {
            filterType: fireFilter.filterType!,
            value: fireFilter.value as number,
          };
          const recover: Threshold = {
            filterType: recoverFilter!.filterType!,
            value: recoverFilter!.value as number,
          };

          if (isBinary) {
            // A 0/1/2 code: exact complements on the identical threshold.
            expect(recover.filterType).toBe(
              getComplementFilterType(fire.filterType),
            );
            expect(recover.value).toBe(fire.value);
          } else {
            expect(hasRecoveryDeadBand(fire, recover)).toBe(true);
          }
        }
      }
    },
  );

  test.each(TEMPLATE_CASES)(
    "%s evaluates sustained over the whole window, not on a single sample (an event fires on its one)",
    (_id: string, template: StorageArrayAlertTemplate) => {
      const [offline, ...rest] = getCriteriaInstances(
        template.getMonitorStep(buildArgs()),
      );
      /*
       * An ONTAP EMS event is a series for the one Harvest poll that
       * collected it: it could never cover the window, so it fires on any
       * reading. Every recovery is sustained.
       */
      const onAnyReading: boolean = Boolean(
        expectationOf(template.id).fireOnAnyReading,
      );
      for (const filter of filtersOf(offline!)) {
        expect(filter.metricMonitorOptions?.metricAggregationType).toBe(
          onAnyReading
            ? EvaluateOverTimeType.AnyValue
            : EvaluateOverTimeType.AllValues,
        );
      }
      for (const instance of rest) {
        for (const filter of filtersOf(instance)) {
          expect(filter.metricMonitorOptions?.metricAggregationType).toBe(
            EvaluateOverTimeType.AllValues,
          );
        }
      }
    },
  );

  test.each(PER_OBJECT_TEMPLATE_CASES)(
    "%s treats missing data as healthy exactly when its series carries the state in a label",
    (_id: string, template: StorageArrayAlertTemplate) => {
      /*
       * purefa_alerts_open, purefa_hw_component_status,
       * purefa_drive_capacity_bytes and purefa_host_connectivity_info exist
       * only while the object is in the filtered state. Without TreatAsZero
       * the "= 0" recovery would never see data once the problem cleared,
       * and the monitor would stay Offline forever.
       */
      const step: MonitorStep = template.getMonitorStep(buildArgs());
      const stateInALabel: boolean = queryConfigsOf(step).some(
        (queryConfig: any) => {
          return STATE_IN_A_LABEL_METRICS.has(
            queryConfig.metricQueryData.filterData.metricName,
          );
        },
      );
      const [offline, online] = getCriteriaInstances(step) as [
        MonitorCriteriaInstance,
        MonitorCriteriaInstance,
      ];

      for (const filter of filtersOf(online)) {
        if (stateInALabel) {
          expect(filter.metricMonitorOptions?.onNoDataPolicy).toBe(
            NoDataPolicy.TreatAsZero,
          );
          expect(filter.filterType).toBe(FilterType.EqualTo);
          expect(filter.value).toBe(0);
        } else {
          expect(filter.metricMonitorOptions?.onNoDataPolicy).toBeUndefined();
        }
      }

      // Absence never fires: the unhealthy side keeps the default policy.
      for (const filter of filtersOf(offline)) {
        expect(filter.metricMonitorOptions?.onNoDataPolicy).toBeUndefined();
        if (stateInALabel) {
          expect(filter.filterType).toBe(FilterType.GreaterThan);
          expect(filter.value).toBe(0);
        }
      }
    },
  );

  test.each(PER_OBJECT_TEMPLATE_CASES)(
    "%s fires on a breached window and recovers on a healthy one",
    (_id: string, template: StorageArrayAlertTemplate) => {
      const expectation: TemplateExpectation = expectationOf(template.id);
      const [offline, online] = getCriteriaInstances(
        template.getMonitorStep(buildArgs()),
      ) as [MonitorCriteriaInstance, MonitorCriteriaInstance];
      const fire: CriteriaFilter = filtersOf(offline)[0]!;
      const recover: CriteriaFilter = filtersOf(online)[0]!;

      const above: boolean =
        expectation.fire.filterType === FilterType.GreaterThan ||
        expectation.fire.filterType === FilterType.GreaterThanOrEqualTo;
      const breached: number = above
        ? expectation.fire.value * 2 + 1
        : expectation.fire.value / 2;
      const healthy: number = above ? 0 : expectation.fire.value * 2;

      expect(matchesSustainedWindow(fire, breached)).toBe(true);
      expect(matchesSustainedWindow(fire, healthy)).toBe(false);
      expect(matchesSustainedWindow(recover, healthy)).toBe(true);
      expect(matchesSustainedWindow(recover, breached)).toBe(false);
    },
  );

  test.each(PER_OBJECT_TEMPLATE_CASES)(
    "%s titles itself as a storage array alert and says where to look",
    (_id: string, template: StorageArrayAlertTemplate) => {
      const step: MonitorStep = template.getMonitorStep(buildArgs());
      const fireInstance: MonitorCriteriaInstance =
        getCriteriaInstances(step)[0]!;
      const incident: any = fireInstance.data?.incidents?.[0];
      const alert: any = fireInstance.data?.alerts?.[0];

      expect(incident.title).toMatch(/^\[Storage Array\] /);
      expect(incident.title.endsWith(" - Test Monitor")).toBe(true);
      expect(alert.title).toBe(incident.title);
      expect(alert.description).toBe(incident.description);
      expect(incident.description.length).toBeGreaterThan(40);

      if (template.severity === "Critical") {
        expect(incident.title).toContain("CRITICAL:");
      } else {
        expect(incident.title).not.toContain("CRITICAL:");
      }

      // Named criteria, not the builder's generic fallback.
      expect(fireInstance.data?.name).not.toBe("Test Monitor - Unhealthy");
      expect(fireInstance.data?.description).not.toBe(
        "Criteria for detecting unhealthy state.",
      );
      expect(fireInstance.data?.description).toMatch(/^Triggers /);

      // The template description names the series it reads.
      const metricName: string =
        queryConfigsOf(step)[0].metricQueryData.filterData.metricName;
      expect(template.description).toContain(metricName);
    },
  );

  test.each(TEMPLATE_CASES)(
    "%s speaks only about its own platform",
    (_id: string, template: StorageArrayAlertTemplate) => {
      const step: MonitorStep = template.getMonitorStep(buildArgs());
      const fireInstance: MonitorCriteriaInstance =
        getCriteriaInstances(step)[0]!;
      const texts: Array<string> = [
        template.name,
        template.description,
        fireInstance.data?.incidents?.[0]?.title || "",
        fireInstance.data?.incidents?.[0]?.description || "",
        fireInstance.data?.name || "",
        fireInstance.data?.description || "",
      ];
      const otherPlatforms: Array<RegExp> = PLATFORMS.filter(
        (platform: { system: StorageSystem }): boolean => {
          return platform.system !== systemOf(template);
        },
      ).map((platform: { words: RegExp }): RegExp => {
        return platform.words;
      });

      for (const text of texts) {
        for (const otherPlatform of otherPlatforms) {
          expect(text).not.toMatch(otherPlatform);
        }
        // Cloned from Ceph: no Ceph, Proxmox or vSphere vocabulary.
        expect(text).not.toMatch(/ceph|proxmox|pve|vcenter|vsphere|osd\b/i);
      }
    },
  );
});

describe("StorageArrayAlertTemplates - spec table expectations", () => {
  test.each(
    EXPECTED_TEMPLATES.map(
      (t: TemplateExpectation): [string, TemplateExpectation] => {
        return [t.id, t];
      },
    ),
  )(
    "%s matches the spec'd metric / aggregation / threshold contract",
    (_id: string, tc: TemplateExpectation) => {
      const template: StorageArrayAlertTemplate | undefined =
        getStorageArrayAlertTemplateById(tc.id);
      expect(template).toBeDefined();

      expect(template!.category).toBe(tc.category);
      expect(template!.severity).toBe(tc.severity);
      expect(template!.storageSystems).toEqual([tc.system]);

      const step: MonitorStep = template!.getMonitorStep(buildArgs());
      const monitor: MonitorStepStorageArrayMonitor =
        getStorageArrayMonitor(step);
      expect(monitor.rollingTime).toBe(tc.rollingTime);

      const queryConfigs: Array<any> = queryConfigsOf(step);
      expect(queryConfigs).toHaveLength(tc.ratio ? 2 : 1);
      const queryConfig: any = queryConfigs[0];
      if (tc.ratio) {
        expect(queryConfigs[1].metricAliasData.metricVariable).toBe(
          tc.ratio.alias,
        );
        expect(queryConfigs[1].metricQueryData.filterData.metricName).toBe(
          tc.ratio.metricName,
        );
        // Both grouped alike, so the quotient is one object's.
        expect(queryConfigs[1].metricQueryData.groupByAttributeKeys).toEqual(
          queryConfig.metricQueryData.groupByAttributeKeys,
        );
        expect(
          monitor.metricViewConfig.formulaConfigs[0]!.metricFormulaData
            .metricFormula,
        ).toBe(`${tc.alias} / ${tc.ratio.alias}`);
        expect(
          monitor.metricViewConfig.formulaConfigs[0]!.metricAliasData
            .metricVariable,
        ).toBe(tc.ratio.formulaAlias);
      }
      expect(queryConfig.metricAliasData.metricVariable).toBe(tc.alias);
      expect(queryConfig.metricQueryData.filterData.metricName).toBe(
        tc.metricName,
      );
      expect(queryConfig.metricQueryData.filterData.aggegationType).toBe(
        tc.aggregation,
      );
      expect(queryConfig.metricQueryData.filterData.attributes).toEqual(
        tc.attributes,
      );
      if (tc.groupBy) {
        expect(queryConfig.metricQueryData.groupByAttributeKeys).toEqual([
          tc.groupBy,
          ...(tc.scope || []),
        ]);
      } else {
        // Ungrouped: the key is absent, not an empty list.
        expect("groupByAttributeKeys" in queryConfig.metricQueryData).toBe(
          false,
        );
      }

      const [offline, online] = getCriteriaInstances(step) as [
        MonitorCriteriaInstance,
        MonitorCriteriaInstance,
      ];
      expect(offline.data?.filterCondition).toBe(FilterCondition.Any);
      expect(filtersOf(offline)).toHaveLength(1);
      // A ratio template's criteria read the quotient.
      const criteriaAlias: string = tc.ratio?.formulaAlias || tc.alias;
      expect(filtersOf(offline)[0]!.metricMonitorOptions?.metricAlias).toBe(
        criteriaAlias,
      );
      expect(filtersOf(offline)[0]!.filterType).toBe(tc.fire.filterType);
      expect(filtersOf(offline)[0]!.value).toBe(tc.fire.value);

      expect(online.data?.filterCondition).toBe(FilterCondition.Any);
      expect(filtersOf(online)).toHaveLength(1);
      const recover: CriteriaFilter = filtersOf(online)[0]!;
      expect(recover.metricMonitorOptions?.metricAlias).toBe(criteriaAlias);
      expect(recover.filterType).toBe(tc.recoverFilterType);
      /*
       * The table states the FIRING threshold; the recovery threshold is
       * derived from it, so a change to the dead band shows up as a
       * behaviour change in one place.
       */
      expect(recover.value).toBe(
        expectedRecoveryValue(tc.fire, BINARY_FLAG_METRICS.has(tc.metricName)),
      );
      expect(
        recover.metricMonitorOptions?.onNoDataPolicy ===
          NoDataPolicy.TreatAsZero,
      ).toBe(tc.treatNoDataAsZero);
    },
  );
});

describe("StorageArrayAlertTemplates - FlashBlade hardware health code (regression)", () => {
  /*
   * purefb_hardware_health is 1 healthy, 2 unused (an empty slot), 0
   * anything else. Without isBinaryMetric the recovery would be `>= 1.1`:
   * matched by an empty slot, never by a repaired blade, so the monitor
   * would stay Offline after the repair.
   */
  const template: StorageArrayAlertTemplate = getStorageArrayAlertTemplateById(
    "purefb-hardware-unhealthy",
  )!;
  const [offline, online] = getCriteriaInstances(
    template.getMonitorStep(buildArgs()),
  ) as [MonitorCriteriaInstance, MonitorCriteriaInstance];
  const fire: CriteriaFilter = filtersOf(offline)[0]!;
  const recover: CriteriaFilter = filtersOf(online)[0]!;

  test("fires below 1 and recovers at exactly 1, never at the unreachable 1.1", () => {
    expect(fire.filterType).toBe(FilterType.LessThan);
    expect(fire.value).toBe(1);
    expect(recover.filterType).toBe(FilterType.GreaterThanOrEqualTo);
    expect(recover.value).toBe(1);
    expect(recover.value).not.toBe(1.1);
  });

  test.each([
    [0, "unhealthy", true, false],
    [1, "healthy", false, true],
    [2, "unused", false, true],
  ])(
    "a component reporting %p (%s) fires: %p, recovers: %p",
    (value: number, _state: string, fires: boolean, recovers: boolean) => {
      expect(matchesSustainedWindow(fire, value)).toBe(fires);
      expect(matchesSustainedWindow(recover, value)).toBe(recovers);
    },
  );

  test("takes the minimum per component, so one unhealthy scrape is never averaged away", () => {
    const queryConfig: any = queryConfigsOf(
      template.getMonitorStep(buildArgs()),
    )[0];
    expect(queryConfig.metricQueryData.filterData.aggegationType).toBe(
      MetricsAggregationType.Min,
    );
    expect(queryConfig.metricQueryData.groupByAttributeKeys).toEqual(["name"]);
  });

  /*
   * PowerMax's performance collection flag (#11004) - 1 while Unisphere
   * collects, 0 while it does not - and FlashBlade's hardware code are the
   * 0-or-1 codes, and the only `< 1` thresholds, beside Dell PowerStore's
   * and ONTAP's state series, which are binary too: their rows above pin
   * them. PowerScale's health codes are binary-coded and fire above 0.
   */
  test("it and PowerMax's performance collection are the binary-coded templates beside PowerStore's, ONTAP's and PowerScale's, and the only `< 1` thresholds", () => {
    const binary: Array<string> = [
      "purefb-hardware-unhealthy",
      "powermax-performance-collection-off",
    ];
    for (const other of ALL_TEMPLATES.filter(
      (template: StorageArrayAlertTemplate): boolean => {
        return systemOf(template) !== PS && systemOf(template) !== ONTAP;
      },
    )) {
      const step: MonitorStep = other.getMonitorStep(buildArgs());
      const usesLessThanOne: boolean = filtersOf(
        getCriteriaInstances(step)[0]!,
      ).some((f: CriteriaFilter) => {
        return f.filterType === FilterType.LessThan && f.value === 1;
      });
      expect({ id: other.id, usesLessThanOne }).toEqual({
        id: other.id,
        usesLessThanOne: binary.includes(other.id),
      });
      // PowerScale's health codes and HPE's failed-capacity (> 0 / <= 0) recover at 0.
      if (
        systemOf(other) === POWERSCALE ||
        other.id === "hpewsapi-failed-capacity"
      ) {
        continue;
      }
      expect({ id: other.id, binary: isBinaryFlagTemplate(step) }).toEqual({
        id: other.id,
        binary: binary.includes(other.id),
      });
    }
  });
});

describe("StorageArrayAlertTemplates - capacity tiering", () => {
  test.each([
    [FA, "purefa-capacity-high", "purefa-capacity-critical"],
    [FB, "purefb-capacity-high", "purefb-capacity-critical"],
  ])(
    "%s: the warning tier fires below the critical tier, and the critical tier reacts faster",
    (_system: StorageSystem, warningId: string, criticalId: string) => {
      const firing: (id: string) => CriteriaFilter = (
        id: string,
      ): CriteriaFilter => {
        return filtersOf(
          getCriteriaInstances(
            getStorageArrayAlertTemplateById(id)!.getMonitorStep(buildArgs()),
          )[0]!,
        )[0]!;
      };
      const recovering: (id: string) => CriteriaFilter = (
        id: string,
      ): CriteriaFilter => {
        return filtersOf(
          getCriteriaInstances(
            getStorageArrayAlertTemplateById(id)!.getMonitorStep(buildArgs()),
          )[1]!,
        )[0]!;
      };

      expect(firing(warningId).value).toBe(80);
      expect(firing(criticalId).value).toBe(90);
      // Each tier recovers inside its own band, below where it fires.
      expect(recovering(warningId).value as number).toBeLessThan(80);
      expect(recovering(criticalId).value as number).toBeLessThan(90);
      expect(recovering(criticalId).value as number).toBeGreaterThan(80);

      const warning: StorageArrayAlertTemplate =
        getStorageArrayAlertTemplateById(warningId)!;
      const critical: StorageArrayAlertTemplate =
        getStorageArrayAlertTemplateById(criticalId)!;
      expect(warning.severity).toBe("Warning");
      expect(critical.severity).toBe("Critical");
      expect(
        getStorageArrayMonitor(critical.getMonitorStep(buildArgs()))
          .rollingTime,
      ).toBe(RollingTime.Past5Minutes);
      expect(
        getStorageArrayMonitor(warning.getMonitorStep(buildArgs())).rollingTime,
      ).toBe(RollingTime.Past15Minutes);
    },
  );
});

describe("StorageArrayAlertTemplates - builders", () => {
  /*
   * The threshold read as a bare number in the metric's own unit, with no
   * unit list: a latency threshold of 5 meant 5 microseconds. The display
   * unit is the catalog's, for the metric's label filters.
   */
  test("buildStorageArrayMonitorConfig: the display unit is the catalog's, for the metric's filters", () => {
    const unitOf: (
      metricName: string,
      attributes?: Record<string, string>,
    ) => string | undefined = (
      metricName: string,
      attributes?: Record<string, string>,
    ): string | undefined => {
      return buildStorageArrayMonitorConfig({
        arrayIdentifier: "pure-prod-01",
        storageSystem: FA,
        metricName,
        metricAlias: "m",
        rollingTime: RollingTime.Past5Minutes,
        aggregationType: MetricsAggregationType.Max,
        ...(attributes ? { attributes } : {}),
      }).metricViewConfig.queryConfigs[0]!.metricAliasData!.legendUnit;
    };

    expect(
      unitOf("purefa_array_performance_latency_usec", {
        dimension: "usec_per_read_op",
      }),
    ).toBe("µs");
    expect(unitOf("purefa_array_space_utilization")).toBe("%");
    // A 0-1 ratio, spelled so a "%" threshold converts to it.
    expect(
      unitOf("purefb_file_systems_space_bytes", { space: "available_ratio" }),
    ).toBe("1");
    // A metric the catalog does not know, and a count, have none.
    expect(unitOf("purefa_not_a_metric")).toBeUndefined();
    // A unit asked for wins.
    expect(
      buildStorageArrayMonitorConfig({
        arrayIdentifier: "pure-prod-01",
        metricName: "purefa_array_performance_latency_usec",
        metricAlias: "m",
        rollingTime: RollingTime.Past5Minutes,
        aggregationType: MetricsAggregationType.Avg,
        legendUnit: "ms",
      }).metricViewConfig.queryConfigs[0]!.metricAliasData!.legendUnit,
    ).toBe("ms");
  });

  test("buildStorageArrayMonitorConfig: one query, no group-by key unless asked, platform carried", () => {
    const config: MonitorStepStorageArrayMonitor =
      buildStorageArrayMonitorConfig({
        arrayIdentifier: "pure-prod-01",
        storageSystem: FA,
        metricName: "purefa_array_space_utilization",
        metricAlias: "used",
        rollingTime: RollingTime.Past5Minutes,
        aggregationType: MetricsAggregationType.Max,
      });

    expect(config).toEqual({
      arrayIdentifier: "pure-prod-01",
      storageSystem: FA,
      resourceFilters: {},
      metricViewConfig: {
        queryConfigs: [
          {
            metricAliasData: {
              metricVariable: "used",
              title: "used",
              description: "used",
              legend: "used",
              // The catalog's unit for the metric (see the next test).
              legendUnit: "%",
            },
            metricQueryData: {
              filterData: {
                metricName: "purefa_array_space_utilization",
                attributes: {},
                aggegationType: MetricsAggregationType.Max,
                aggregateBy: {},
              },
            },
          },
        ],
        formulaConfigs: [],
      },
      rollingTime: RollingTime.Past5Minutes,
    });
    expect(
      "groupByAttributeKeys" in
        (config.metricViewConfig.queryConfigs[0] as any).metricQueryData,
    ).toBe(false);
  });

  test("buildStorageArrayMonitorConfig: attributes and a group-by key pass through", () => {
    const config: MonitorStepStorageArrayMonitor =
      buildStorageArrayMonitorConfig({
        arrayIdentifier: "pure-fb-01",
        metricName: "purefb_hardware_health",
        metricAlias: "health",
        rollingTime: RollingTime.Past1Minute,
        aggregationType: MetricsAggregationType.Min,
        attributes: { type: "fb" },
        groupByAttributeKey: "name",
      });

    const queryData: any = (config.metricViewConfig.queryConfigs[0] as any)
      .metricQueryData;
    expect(config.storageSystem).toBeUndefined();
    expect(queryData.filterData.attributes).toEqual({ type: "fb" });
    expect(queryData.groupByAttributeKeys).toEqual(["name"]);
  });

  test("buildStorageArrayMonitorStep orders the unhealthy criteria before the recovery", () => {
    const offline: MonitorCriteriaInstance =
      buildStorageArrayOfflineCriteriaInstance({
        offlineMonitorStatusId: ObjectID.generate(),
        incidentSeverityId: ObjectID.generate(),
        alertSeverityId: ObjectID.generate(),
        monitorName: "Array",
        metricAlias: "a",
        filterType: FilterType.GreaterThan,
        value: 1,
      });
    const online: MonitorCriteriaInstance =
      buildStorageArrayOnlineCriteriaInstance({
        onlineMonitorStatusId: ObjectID.generate(),
        metricAlias: "a",
        filterType: FilterType.LessThanOrEqualTo,
        value: 1,
      });
    const monitor: MonitorStepStorageArrayMonitor =
      buildStorageArrayMonitorConfig({
        arrayIdentifier: "pure-prod-01",
        metricName: "purefa_alerts_open",
        metricAlias: "a",
        rollingTime: RollingTime.Past5Minutes,
        aggregationType: MetricsAggregationType.Max,
      });

    const step: MonitorStep = buildStorageArrayMonitorStep({
      storageArrayMonitor: monitor,
      offlineCriteriaInstance: offline,
      onlineCriteriaInstance: online,
    });

    expect(step.data?.storageArrayMonitor).toBe(monitor);
    expect(getCriteriaInstances(step)).toEqual([offline, online]);
    expect(step.data?.id).toBeTruthy();
    // Two steps never share an id.
    expect(
      buildStorageArrayMonitorStep({
        storageArrayMonitor: monitor,
        offlineCriteriaInstance: offline,
        onlineCriteriaInstance: online,
      }).data?.id,
    ).not.toBe(step.data?.id);
  });

  test("the offline criteria's default text names a storage array", () => {
    const offline: MonitorCriteriaInstance =
      buildStorageArrayOfflineCriteriaInstance({
        offlineMonitorStatusId: ObjectID.generate(),
        incidentSeverityId: ObjectID.generate(),
        alertSeverityId: ObjectID.generate(),
        monitorName: "Array",
        metricAlias: "a",
        filterType: FilterType.GreaterThan,
        value: 1,
      });
    expect(offline.data?.incidents?.[0]?.description).toContain(
      "storage array",
    );
    expect(offline.data?.incidents?.[0]?.title).toBe("Array - Alert Triggered");
  });

  test("the online criteria: TreatAsZero on request, and no dead band for a binary metric", () => {
    const treat: MonitorCriteriaInstance =
      buildStorageArrayOnlineCriteriaInstance({
        onlineMonitorStatusId: ObjectID.generate(),
        metricAlias: "a",
        filterType: FilterType.EqualTo,
        value: 0,
        treatNoDataAsZero: true,
      });
    expect(filtersOf(treat)[0]!.metricMonitorOptions?.onNoDataPolicy).toBe(
      NoDataPolicy.TreatAsZero,
    );

    const banded: MonitorCriteriaInstance =
      buildStorageArrayOnlineCriteriaInstance({
        onlineMonitorStatusId: ObjectID.generate(),
        metricAlias: "a",
        filterType: FilterType.GreaterThanOrEqualTo,
        value: 1,
      });
    expect(filtersOf(banded)[0]!.value).toBeCloseTo(1.1, 10);

    const binary: MonitorCriteriaInstance =
      buildStorageArrayOnlineCriteriaInstance({
        onlineMonitorStatusId: ObjectID.generate(),
        metricAlias: "a",
        filterType: FilterType.GreaterThanOrEqualTo,
        value: 1,
        isBinaryMetric: true,
      });
    expect(filtersOf(binary)[0]!.value).toBe(1);
  });

  test("validation refuses a Storage Array step without its monitor config or array", () => {
    const step: MonitorStep = getStorageArrayAlertTemplateById(
      "purefa-critical-alerts",
    )!.getMonitorStep(buildArgs());

    step.data!.storageArrayMonitor!.arrayIdentifier = "";
    expect(MonitorStep.getValidationError(step, MonitorType.StorageArray)).toBe(
      "Storage array is required",
    );

    step.data!.storageArrayMonitor = undefined;
    expect(MonitorStep.getValidationError(step, MonitorType.StorageArray)).toBe(
      "Storage array monitor configuration is required",
    );
  });
});
