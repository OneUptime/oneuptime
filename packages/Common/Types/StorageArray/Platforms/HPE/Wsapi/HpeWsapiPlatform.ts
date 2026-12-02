import IconProp from "../../../../Icon/IconProp";
import { StorageArrayResourceScope } from "../../../../Monitor/MonitorStepStorageArrayMonitor";
import { translationKey } from "../../../../Translator";
import StorageArrayResourceKind from "../../../StorageArrayResourceKind";
import StorageSystem from "../../../StorageSystem";
import {
  STORAGE_ARRAY_COMPONENT_STATUSES,
  StorageArrayInsightsSection,
  StorageArrayPlatform,
} from "../../../StorageArrayPlatform";
import HPE_WSAPI_ALERT_TEMPLATES, {
  HPE_WSAPI_LATENCY_WARNING_USEC,
} from "./HpeWsapiAlertTemplates";
import HPE_WSAPI_KIND_PAGES from "./HpeWsapiKindPages";
import HPE_WSAPI_METRIC_DEFINITIONS, {
  HPE_WSAPI_METRIC_IDS,
} from "./HpeWsapiMetrics";
import {
  HPE_WSAPI_DISK_KIND,
  HPE_WSAPI_ENDPOINTS,
  HPE_WSAPI_LABELS,
  HPE_WSAPI_METRICS,
  HPE_WSAPI_METRIC_PREFIX,
  HPE_WSAPI_NODE_KIND,
  HPE_WSAPI_OPERATIONS,
  HPE_WSAPI_PORT_KIND,
  HPE_WSAPI_SNAPSHOT_METRIC_NAMES,
  HpeWsapiKind,
} from "./HpeWsapiSeries";

/*
 * HPE 3PAR STORESERV, HPE PRIMERA & HPE ALLETRA 9000 (WSAPI, #11842):
 * Read directly by a OneUptime probe over HPE's native Web Services API
 * (`/api/v1`) with a read-only `browse` user — no sidecar exporter or agent
 * required.
 *
 * Its extractor lives in Common/Server/Utils/Telemetry/StorageArray/HPE/
 * HpeWsapiExtractor.ts and its poller in packages/Probe/Utils/StorageArray/
 * HPE/Wsapi/.
 *
 * Note: HPE Alletra 6000 / 5000 (Nimble OS lineage, port 5392) uses a
 * different REST API and is not covered by WSAPI.
 */

export const HPE_VENDOR_NAME: string = "HPE";

const IDS: typeof HPE_WSAPI_METRIC_IDS = HPE_WSAPI_METRIC_IDS;

export const HPE_WSAPI_INSIGHTS_SECTIONS: Array<StorageArrayInsightsSection> = [
  {
    key: "capacity",
    title: translationKey("Capacity"),
    description: translationKey(
      "Allocated share of the array's capacity, CPG utilization, and data reduction and compaction ratios.",
    ),
    icon: IconProp.ChartBar,
    metricIds: [
      IDS.capacityUsedPercent,
      IDS.cpgUsedPercent,
      IDS.dataReduction,
      IDS.compactionRatio,
    ],
  },
  {
    key: "performance",
    title: translationKey("Performance"),
    description: translationKey(
      "Array-wide read and write latency, IOPS, throughput and controller CPU busy percentage from System Reporter.",
    ),
    icon: IconProp.Signal,
    metricIds: [
      IDS.readLatency,
      IDS.writeLatency,
      IDS.readIops,
      IDS.writeIops,
      IDS.readThroughput,
      IDS.writeThroughput,
      IDS.arrayCpuPercent,
    ],
  },
  {
    key: "volumes",
    title: translationKey("Volumes"),
    description: translationKey(
      "Per-volume read and write latency, IOPS and throughput from System Reporter.",
    ),
    icon: IconProp.Disc,
    metricIds: [
      IDS.volumeReadLatency,
      IDS.volumeWriteLatency,
      IDS.volumeReadIops,
      IDS.volumeWriteIops,
      IDS.volumeReadThroughput,
      IDS.volumeWriteThroughput,
    ],
    groupByObject: true,
  },
  {
    key: "controllers-and-ports",
    title: translationKey("Controllers and Ports"),
    description: translationKey(
      "Controller node CPU utilization and port traffic, IOPS and busy percentage.",
    ),
    icon: IconProp.CPUChip,
    metricIds: [
      IDS.nodeCpuPercent,
      IDS.portBusy,
      IDS.portIops,
      IDS.portReadThroughput,
      IDS.portWriteThroughput,
    ],
    groupByObject: true,
  },
  {
    key: "replication",
    title: translationKey("Replication"),
    description: translationKey(
      "Health of configured Remote Copy replication groups.",
    ),
    icon: IconProp.Refresh,
    metricIds: [IDS.rcgNotHealthy],
    groupByObject: true,
  },
];

const HpeWsapiPlatform: StorageArrayPlatform = {
  storageSystem: StorageSystem.Hpe3par,
  displayName: "HPE 3PAR / Primera / Alletra",
  shortName: "3PAR / Primera / Alletra",
  vendorName: HPE_VENDOR_NAME,
  aliases: [
    "hpe.3par",
    "hpe_3par",
    "hpe-3par",
    "hp.3par",
    "3par",
    "hpe.primera",
    "hpe_primera",
    "hpe-primera",
    "primera",
    "hpe.alletra9000",
    "hpe.alletra",
    "hpe_alletra",
    "hpe-alletra",
    "alletra9000",
    "hpe.wsapi",
  ],

  metricPrefix: HPE_WSAPI_METRIC_PREFIX,
  snapshotMetricNames: HPE_WSAPI_SNAPSHOT_METRIC_NAMES,
  scrapeEndpoints: {
    [HPE_WSAPI_ENDPOINTS.cpgs]: [HpeWsapiKind.Cpg],
    [HPE_WSAPI_ENDPOINTS.volumes]: [StorageArrayResourceKind.Volume],
    [HPE_WSAPI_ENDPOINTS.hosts]: [StorageArrayResourceKind.Host],
    [HPE_WSAPI_ENDPOINTS.nodes]: [HPE_WSAPI_NODE_KIND],
    [HPE_WSAPI_ENDPOINTS.disks]: [HPE_WSAPI_DISK_KIND],
    [HPE_WSAPI_ENDPOINTS.ports]: [HPE_WSAPI_PORT_KIND],
    [HPE_WSAPI_ENDPOINTS.remoteCopyGroups]: [HpeWsapiKind.RemoteCopyGroup],
  },

  kinds: [
    StorageArrayResourceKind.Volume,
    HpeWsapiKind.Cpg,
    StorageArrayResourceKind.Host,
    HpeWsapiKind.RemoteCopyGroup,
    HPE_WSAPI_NODE_KIND,
    HPE_WSAPI_DISK_KIND,
    HPE_WSAPI_PORT_KIND,
  ],
  kindDefinitions: [
    {
      kind: HpeWsapiKind.Cpg,
      singularLabel: translationKey("CPG"),
      pluralLabel: translationKey("CPGs"),
      countLabel: {
        one: translationKey("{{count}} CPG"),
        other: translationKey("{{count}} CPGs"),
      },
      icon: IconProp.Database,
      description: translationKey(
        "The Common Provisioning Groups (CPGs) of this HPE array: virtual storage pools backing thin, deduplicated and snapshot volumes.",
      ),
      noItemsMessage: translationKey(
        "No CPGs in the inventory yet. They appear a few minutes after the probe first reads this array over WSAPI.",
      ),
    },
    {
      kind: HpeWsapiKind.RemoteCopyGroup,
      singularLabel: translationKey("Remote Copy Group"),
      pluralLabel: translationKey("Remote Copy Groups"),
      countLabel: {
        one: translationKey("{{count}} Remote Copy group"),
        other: translationKey("{{count}} Remote Copy groups"),
      },
      icon: IconProp.Refresh,
      description: translationKey(
        "The Remote Copy replication groups of this HPE array: target system, role, replication mode and sync status.",
      ),
      noItemsMessage: translationKey(
        "No Remote Copy groups configured on this array.",
      ),
    },
  ],
  hardwareKinds: [HPE_WSAPI_NODE_KIND, HPE_WSAPI_DISK_KIND],
  metricFamilies: [
    { prefix: "hpewsapi_volume_", kind: StorageArrayResourceKind.Volume },
    { prefix: "hpewsapi_cpg_", kind: HpeWsapiKind.Cpg },
    { prefix: "hpewsapi_host_", kind: StorageArrayResourceKind.Host },
    { prefix: "hpewsapi_rcg_", kind: HpeWsapiKind.RemoteCopyGroup },
    { prefix: "hpewsapi_node_", kind: HPE_WSAPI_NODE_KIND },
    { prefix: "hpewsapi_disk_", kind: HPE_WSAPI_DISK_KIND },
    { prefix: "hpewsapi_port_", kind: HPE_WSAPI_PORT_KIND },
  ],
  componentStatuses: {
    critical: [
      ...STORAGE_ARRAY_COMPONENT_STATUSES.critical,
      "offline",
      "loss_sync",
      "error_state",
      "fwdead",
      "coredump",
      "failsafe",
      "stale",
      "failed_over",
      "active_failed",
    ],
    warning: [
      ...STORAGE_ARRAY_COMPONENT_STATUSES.warning,
      "stopped",
      "config_wait",
      "alpa_wait",
      "login_wait",
      "nonparticipate",
      "idle_for_reset",
      "pending_reset",
      "logging",
      "not_synced",
      "failover_pending",
      "failback_pending",
      "active_down",
      "no paths",
    ],
    healthy: ["normal", "synced", "syncing", "started", "active"],
  },
  objectLabels: {
    [StorageArrayResourceScope.Volume]: HPE_WSAPI_LABELS.volume,
    [StorageArrayResourceScope.Host]: HPE_WSAPI_LABELS.host,
    [StorageArrayResourceScope.Hardware]: HPE_WSAPI_LABELS.component,
  },

  metrics: HPE_WSAPI_METRIC_DEFINITIONS,
  heartbeat: {
    templateId: "hpewsapi-array-stopped-reporting",
    metricName: HPE_WSAPI_METRICS.arrayInfo,
    description: translationKey(
      "Alert when OneUptime has received no data from this HPE storage array for 15 minutes (hpewsapi_array_info). Check the probe connection under Storage Arrays > Connections and verify the array's WSAPI is reachable.",
    ),
    incidentDescription: translationKey(
      "OneUptime has not received telemetry from this HPE storage array for 15 minutes. Open Storage Arrays > Connections to check the connection status, verify the probe is online, and confirm WSAPI is reachable on the array.",
    ),
  },
  alertTemplates: HPE_WSAPI_ALERT_TEMPLATES,
  resourceFilters: [
    {
      key: "volumeName",
      description: translationKey(
        "Filter to one HPE virtual volume — the `volume` label of the hpewsapi_volume_* series (optional).",
      ),
    },
    {
      key: "hostName",
      description: translationKey(
        "Filter to one HPE host — the `host` label of the hpewsapi_host_* series (optional).",
      ),
    },
    {
      key: "componentName",
      description: translationKey(
        "Filter to one controller node, physical drive or port — the `component` label of the hpewsapi_node_*, hpewsapi_disk_* and hpewsapi_port_* series (optional).",
      ),
    },
  ],

  overview: {
    goldenCharts: {
      readLatency: IDS.readLatency,
      writeLatency: IDS.writeLatency,
      readIops: IDS.readIops,
      writeIops: IDS.writeIops,
      readBandwidth: IDS.readThroughput,
      writeBandwidth: IDS.writeThroughput,
      capacityUsed: IDS.capacityUsedPercent,
      capacityUsedDescription: translationKey(
        "Share of the array's usable capacity currently allocated across all drive tiers.",
      ),
    },
    alertMetricName: HPE_WSAPI_METRICS.alertOpen,
    alertDetailsUnavailable: translationKey(
      "Alert details are unavailable right now. Open HPE SSMC or run showalert on the array for the full list.",
    ),
    countChips: [
      { kind: StorageArrayResourceKind.Volume, showWhenZero: true },
      { kind: HpeWsapiKind.Cpg, showWhenZero: true },
      { kind: StorageArrayResourceKind.Host, showWhenZero: true },
      { kind: HpeWsapiKind.RemoteCopyGroup, showWhenZero: false },
    ],
    inventoryTile: {
      kind: StorageArrayResourceKind.Volume,
      sublabelKind: HpeWsapiKind.Cpg,
    },
    listCounts: [HpeWsapiKind.Cpg, StorageArrayResourceKind.Volume],
    topKind: StorageArrayResourceKind.Volume,
    latency: {
      metricName: HPE_WSAPI_METRICS.arrayLatency,
      dimensionLabel: HPE_WSAPI_LABELS.operation,
      readDimension: HPE_WSAPI_OPERATIONS.read,
      writeDimension: HPE_WSAPI_OPERATIONS.write,
      readWarningUsec: HPE_WSAPI_LATENCY_WARNING_USEC,
      writeWarningUsec: HPE_WSAPI_LATENCY_WARNING_USEC,
    },
  },
  insightsSections: HPE_WSAPI_INSIGHTS_SECTIONS,
  hardwareTables: [
    {
      kind: HPE_WSAPI_NODE_KIND,
      layout: "default",
      tableId: "storage-array-hpewsapi-nodes-table",
      words: {
        title: translationKey("Controller Nodes"),
        singularName: translationKey("Controller Node"),
        pluralName: translationKey("Controller Nodes"),
      },
      description: translationKey(
        "The controller nodes of this HPE array, with their online status, master role and CPU busy utilization.",
      ),
      noItemsMessage: translationKey(
        "No controller nodes in the inventory yet. They appear after the probe first reads this array over WSAPI.",
      ),
    },
    {
      kind: HPE_WSAPI_DISK_KIND,
      layout: "default",
      tableId: "storage-array-hpewsapi-disks-table",
      description: translationKey(
        "The physical drives of this HPE array, with their health state, media type, capacity, model and firmware.",
      ),
      noItemsMessage: translationKey(
        "No physical drives in the inventory. Older 3PAR OS releases without /api/v1/physicaldisks do not expose individual drives over WSAPI.",
      ),
    },
    {
      kind: HPE_WSAPI_PORT_KIND,
      layout: "default",
      tableId: "storage-array-hpewsapi-ports-table",
      description: translationKey(
        "The Fibre Channel, iSCSI, NVMe and Remote Copy ports of this HPE array (node:slot:port), with link state, protocol, speed and traffic.",
      ),
      noItemsMessage: translationKey(
        "No ports in the inventory yet. They appear after the probe first reads this array over WSAPI.",
      ),
    },
  ],
  kindPages: HPE_WSAPI_KIND_PAGES,

  agentConfigs: [],
};

export default HpeWsapiPlatform;
