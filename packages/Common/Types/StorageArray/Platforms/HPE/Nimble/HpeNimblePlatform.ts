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
import HPE_NIMBLE_ALERT_TEMPLATES, {
  HPE_NIMBLE_LATENCY_WARNING_USEC,
} from "./HpeNimbleAlertTemplates";
import HPE_NIMBLE_KIND_PAGES from "./HpeNimbleKindPages";
import HPE_NIMBLE_METRIC_DEFINITIONS, {
  HPE_NIMBLE_METRIC_IDS,
} from "./HpeNimbleMetrics";
import {
  HPE_NIMBLE_CONTROLLER_KIND,
  HPE_NIMBLE_DISK_KIND,
  HPE_NIMBLE_ENDPOINTS,
  HPE_NIMBLE_LABELS,
  HPE_NIMBLE_METRICS,
  HPE_NIMBLE_METRIC_PREFIX,
  HPE_NIMBLE_OPERATIONS,
  HPE_NIMBLE_PORT_KIND,
  HPE_NIMBLE_SHELF_KIND,
  HPE_NIMBLE_SNAPSHOT_METRIC_NAMES,
  HpeNimbleKind,
} from "./HpeNimbleSeries";

/*
 * HPE ALLETRA 6000 / 5000 & HPE NIMBLE STORAGE (NIMBLE OS REST API v1, #11856):
 * Read directly by a OneUptime probe over HTTPS port 5392 (`/v1`) with a
 * read-only `guest` user — no sidecar exporter or agent required.
 *
 * Its extractor lives in Common/Server/Utils/Telemetry/StorageArray/HPE/
 * HpeNimbleExtractor.ts and its poller in packages/Probe/Utils/StorageArray/
 * HPE/Nimble/.
 */

const HPE_VENDOR_NAME: string = "HPE";
const IDS: typeof HPE_NIMBLE_METRIC_IDS = HPE_NIMBLE_METRIC_IDS;

export const HPE_NIMBLE_INSIGHTS_SECTIONS: Array<StorageArrayInsightsSection> =
  [
    {
      key: "capacity",
      title: translationKey("Capacity"),
      description: translationKey(
        "Usable capacity, snapshot consumption, pool utilization, and data reduction, compression and deduplication ratios.",
      ),
      icon: IconProp.ChartBar,
      metricIds: [
        IDS.capacityUsedPercent,
        IDS.poolUsedPercent,
        IDS.snapshotUsed,
        IDS.dataReduction,
        IDS.compressionRatio,
        IDS.dedupeRatio,
      ],
    },
    {
      key: "performance",
      title: translationKey("Performance"),
      description: translationKey(
        "Array-wide read and write latency, IOPS and throughput averaged over 5-minute windows.",
      ),
      icon: IconProp.Signal,
      metricIds: [
        IDS.readLatency,
        IDS.writeLatency,
        IDS.readIops,
        IDS.writeIops,
        IDS.readThroughput,
        IDS.writeThroughput,
      ],
    },
    {
      key: "volumes",
      title: translationKey("Volumes"),
      description: translationKey(
        "Per-volume 5-minute average read and write latency, IOPS and throughput.",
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
      key: "hardware",
      title: translationKey("Controllers and Drives"),
      description: translationKey(
        "Controller and physical drive temperatures alongside controller, drive, shelf and port health.",
      ),
      icon: IconProp.CPUChip,
      metricIds: [
        IDS.controllerTemp,
        IDS.diskTemp,
        IDS.controllerUnhealthy,
        IDS.diskUnhealthy,
        IDS.shelfUnhealthy,
        IDS.portOffline,
      ],
      groupByObject: true,
    },
    {
      key: "replication",
      title: translationKey("Replication"),
      description: translationKey(
        "Reachability and synchronization health of configured replication partners.",
      ),
      icon: IconProp.Refresh,
      metricIds: [IDS.partnerUnhealthy],
      groupByObject: true,
    },
  ];

const HpeNimblePlatform: StorageArrayPlatform = {
  storageSystem: StorageSystem.HpeNimble,
  displayName: "HPE Alletra 6000 / Nimble",
  shortName: "Alletra 6000 / Nimble",
  vendorName: HPE_VENDOR_NAME,
  aliases: [
    "hpe.nimble",
    "hpe_nimble",
    "hpe-nimble",
    "nimble",
    "nimbleos",
    "hpe.nimbleos",
    "hpe.alletra6000",
    "hpe_alletra6000",
    "hpe-alletra6000",
    "alletra6000",
    "hpe.alletra5000",
    "hpe_alletra5000",
    "hpe-alletra5000",
    "alletra5000",
  ],

  metricPrefix: HPE_NIMBLE_METRIC_PREFIX,
  snapshotMetricNames: HPE_NIMBLE_SNAPSHOT_METRIC_NAMES,
  scrapeEndpoints: {
    [HPE_NIMBLE_ENDPOINTS.pools]: [HpeNimbleKind.Pool],
    [HPE_NIMBLE_ENDPOINTS.volumes]: [StorageArrayResourceKind.Volume],
    [HPE_NIMBLE_ENDPOINTS.hosts]: [StorageArrayResourceKind.Host],
    [HPE_NIMBLE_ENDPOINTS.controllers]: [HPE_NIMBLE_CONTROLLER_KIND],
    [HPE_NIMBLE_ENDPOINTS.disks]: [HPE_NIMBLE_DISK_KIND],
    [HPE_NIMBLE_ENDPOINTS.shelves]: [HPE_NIMBLE_SHELF_KIND],
    [HPE_NIMBLE_ENDPOINTS.ports]: [HPE_NIMBLE_PORT_KIND],
    [HPE_NIMBLE_ENDPOINTS.replicationPartners]: [
      HpeNimbleKind.ReplicationPartner,
    ],
  },

  kinds: [
    StorageArrayResourceKind.Volume,
    HpeNimbleKind.Pool,
    StorageArrayResourceKind.Host,
    HpeNimbleKind.ReplicationPartner,
    HPE_NIMBLE_CONTROLLER_KIND,
    HPE_NIMBLE_DISK_KIND,
    HPE_NIMBLE_SHELF_KIND,
    HPE_NIMBLE_PORT_KIND,
  ],
  kindDefinitions: [
    {
      kind: HpeNimbleKind.Pool,
      singularLabel: translationKey("Pool"),
      pluralLabel: translationKey("Pools"),
      countLabel: {
        one: translationKey("{{count}} pool"),
        other: translationKey("{{count}} pools"),
      },
      icon: IconProp.Database,
      description: translationKey(
        "The storage pools of this HPE Alletra 6000 or Nimble Storage group: usable capacity, consumption and media tier.",
      ),
      noItemsMessage: translationKey(
        "No storage pools in the inventory yet. They appear a few minutes after the probe first reads this array.",
      ),
    },
    {
      kind: HpeNimbleKind.ReplicationPartner,
      singularLabel: translationKey("Replication Partner"),
      pluralLabel: translationKey("Replication Partners"),
      countLabel: {
        one: translationKey("{{count}} replication partner"),
        other: translationKey("{{count}} replication partners"),
      },
      icon: IconProp.Refresh,
      description: translationKey(
        "The replication partners of this HPE Alletra 6000 or Nimble Storage group: hostname, partner type, reachability and sync health.",
      ),
      noItemsMessage: translationKey(
        "No replication partners configured on this array group.",
      ),
    },
  ],
  hardwareKinds: [
    HPE_NIMBLE_CONTROLLER_KIND,
    HPE_NIMBLE_DISK_KIND,
    HPE_NIMBLE_SHELF_KIND,
  ],
  metricFamilies: [
    { prefix: "hpenimble_volume_", kind: StorageArrayResourceKind.Volume },
    { prefix: "hpenimble_pool_", kind: HpeNimbleKind.Pool },
    { prefix: "hpenimble_host_", kind: StorageArrayResourceKind.Host },
    { prefix: "hpenimble_partner_", kind: HpeNimbleKind.ReplicationPartner },
    { prefix: "hpenimble_controller_", kind: HPE_NIMBLE_CONTROLLER_KIND },
    { prefix: "hpenimble_disk_", kind: HPE_NIMBLE_DISK_KIND },
    { prefix: "hpenimble_shelf_", kind: HPE_NIMBLE_SHELF_KIND },
    { prefix: "hpenimble_port_", kind: HPE_NIMBLE_PORT_KIND },
  ],
  /*
   * StorageArrayStatusUtil and getUnhealthyHardwareStatuses union every
   * platform's words across the product, so "down" stays neutral here as on
   * PowerStore, ONTAP and PowerScale (uncabled ports report "down"): a
   * configured Nimble port that drops its link emits hpenimble_port_offline.
   */
  componentStatuses: {
    critical: [
      ...STORAGE_ARRAY_COMPONENT_STATUSES.critical,
      "offline",
      "unreachable",
      "faulty",
      "t_fail",
      "removed",
      "absent",
      "non-operational",
      "error",
    ],
    warning: [
      ...STORAGE_ARRAY_COMPONENT_STATUSES.warning,
      "resynchronizing",
      "rebuilding",
      "sync_error",
      "solo",
      "foreign",
    ],
    healthy: [
      "online",
      "active",
      "standby",
      "valid",
      "in use",
      "spare",
      "reachable",
      "up",
      "normal",
    ],
  },
  objectLabels: {
    [StorageArrayResourceScope.Volume]: HPE_NIMBLE_LABELS.volume,
    [StorageArrayResourceScope.Host]: HPE_NIMBLE_LABELS.host,
    [StorageArrayResourceScope.Hardware]: HPE_NIMBLE_LABELS.component,
  },

  metrics: HPE_NIMBLE_METRIC_DEFINITIONS,
  heartbeat: {
    templateId: "hpenimble-array-stopped-reporting",
    metricName: HPE_NIMBLE_METRICS.arrayInfo,
    description: translationKey(
      "Alert when OneUptime has received no data from this HPE Alletra 6000 or Nimble Storage array for 15 minutes (hpenimble_array_info). Check the probe connection under Storage Arrays > Connections and verify port 5392 is reachable.",
    ),
    incidentDescription: translationKey(
      "OneUptime has not received telemetry from this HPE Alletra 6000 or Nimble Storage array for 15 minutes. Open Storage Arrays > Connections to check the connection status, verify the probe is online, and confirm HTTPS port 5392 is reachable on the array.",
    ),
  },
  alertTemplates: HPE_NIMBLE_ALERT_TEMPLATES,
  resourceFilters: [
    {
      key: "volumeName",
      description: translationKey(
        "Filter to one Nimble volume — the `volume` label of the hpenimble_volume_* series (optional).",
      ),
    },
    {
      key: "hostName",
      description: translationKey(
        "Filter to one Nimble initiator group — the `host` label of the hpenimble_host_* series (optional).",
      ),
    },
    {
      key: "componentName",
      description: translationKey(
        "Filter to one controller, drive, shelf or port — the `component` label of the hpenimble_controller_*, hpenimble_disk_*, hpenimble_shelf_* and hpenimble_port_* series (optional).",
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
        "Share of usable capacity currently consumed by compressed volumes and snapshots across the group.",
      ),
    },
    alertMetricName: HPE_NIMBLE_METRICS.alarmOpen,
    alertDetailsUnavailable: translationKey(
      "Alarm details are unavailable right now. Open the Nimble OS management UI or run alarm --list on the array for the full list.",
    ),
    countChips: [
      { kind: StorageArrayResourceKind.Volume, showWhenZero: true },
      { kind: HpeNimbleKind.Pool, showWhenZero: true },
      { kind: StorageArrayResourceKind.Host, showWhenZero: true },
      { kind: HpeNimbleKind.ReplicationPartner, showWhenZero: false },
    ],
    inventoryTile: {
      kind: StorageArrayResourceKind.Volume,
      sublabelKind: HpeNimbleKind.Pool,
    },
    listCounts: [HpeNimbleKind.Pool, StorageArrayResourceKind.Volume],
    topKind: StorageArrayResourceKind.Volume,
    latency: {
      metricName: HPE_NIMBLE_METRICS.arrayLatency,
      dimensionLabel: HPE_NIMBLE_LABELS.operation,
      readDimension: HPE_NIMBLE_OPERATIONS.read,
      writeDimension: HPE_NIMBLE_OPERATIONS.write,
      readWarningUsec: HPE_NIMBLE_LATENCY_WARNING_USEC,
      writeWarningUsec: HPE_NIMBLE_LATENCY_WARNING_USEC,
    },
  },
  insightsSections: HPE_NIMBLE_INSIGHTS_SECTIONS,
  hardwareTables: [
    {
      kind: HPE_NIMBLE_CONTROLLER_KIND,
      layout: "default",
      tableId: "storage-array-hpenimble-controllers-table",
      words: {
        title: translationKey("Controllers"),
        singularName: translationKey("Controller"),
        pluralName: translationKey("Controllers"),
      },
      description: translationKey(
        "The active and standby controllers of this HPE Alletra 6000 or Nimble Storage group, with power, fan, thermal and NVDIMM health.",
      ),
      noItemsMessage: translationKey(
        "No controllers in the inventory yet. They appear after the probe first reads this array.",
      ),
    },
    {
      kind: HPE_NIMBLE_DISK_KIND,
      layout: "default",
      tableId: "storage-array-hpenimble-disks-table",
      description: translationKey(
        "The physical SSDs and HDDs of this HPE Alletra 6000 or Nimble Storage group, with drive state, RAID health, slot, capacity and firmware.",
      ),
      noItemsMessage: translationKey(
        "No physical drives in the inventory yet. They appear after the probe first reads this array.",
      ),
    },
    {
      kind: HPE_NIMBLE_SHELF_KIND,
      layout: "default",
      tableId: "storage-array-hpenimble-shelves-table",
      words: {
        title: translationKey("Drive Shelves"),
        singularName: translationKey("Drive Shelf"),
        pluralName: translationKey("Drive Shelves"),
      },
      description: translationKey(
        "The head and expansion drive shelves of this HPE Alletra 6000 or Nimble Storage group, with power, fan and thermal health.",
      ),
      noItemsMessage: translationKey(
        "No drive shelves in the inventory yet. They appear after the probe first reads this array.",
      ),
    },
    {
      kind: HPE_NIMBLE_PORT_KIND,
      layout: "default",
      tableId: "storage-array-hpenimble-ports-table",
      description: translationKey(
        "The Ethernet network interfaces and Fibre Channel ports of this HPE Alletra 6000 or Nimble Storage group, with link state and speed.",
      ),
      noItemsMessage: translationKey(
        "No network or Fibre Channel ports in the inventory yet. They appear after the probe first reads this array.",
      ),
    },
  ],
  kindPages: HPE_NIMBLE_KIND_PAGES,

  agentConfigs: [],
};

export default HpeNimblePlatform;
