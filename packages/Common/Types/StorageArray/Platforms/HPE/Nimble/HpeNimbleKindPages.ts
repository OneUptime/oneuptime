import { translationKey } from "../../../../Translator";
import StorageArrayResourceKind from "../../../StorageArrayResourceKind";
import {
  StorageArrayKindColumn,
  StorageArrayKindField,
  StorageArrayKindPage,
} from "../../../StorageArrayPlatform";
import { HPE_NIMBLE_METRIC_IDS } from "./HpeNimbleMetrics";
import { HPE_NIMBLE_LABELS, HpeNimbleKind } from "./HpeNimbleSeries";

/*
 * What an HPE Alletra 6000 / 5000 or Nimble Storage group's inventory pages
 * say, list and chart (StorageArrayPlatform.kindPages): its volumes, pools,
 * initiator groups (hosts) and replication partners.
 */

const IDS: typeof HPE_NIMBLE_METRIC_IDS = HPE_NIMBLE_METRIC_IDS;
const L: typeof HPE_NIMBLE_LABELS = HPE_NIMBLE_LABELS;

const STATUS_COLUMN: StorageArrayKindColumn = {
  type: "status",
  title: translationKey("Status"),
};

const PERFORMANCE_FIELDS: ReadonlyArray<StorageArrayKindField> = [
  {
    title: translationKey("Read Latency"),
    value: { column: "readLatencyUsec", format: "latencyUsec" },
  },
  {
    title: translationKey("Write Latency"),
    value: { column: "writeLatencyUsec", format: "latencyUsec" },
  },
  {
    title: translationKey("Read IOPS"),
    value: { column: "readIops", format: "iops" },
  },
  {
    title: translationKey("Write IOPS"),
    value: { column: "writeIops", format: "iops" },
  },
  {
    title: translationKey("Read Throughput"),
    value: { column: "readBytesPerSec", format: "bytesPerSec" },
  },
  {
    title: translationKey("Write Throughput"),
    value: { column: "writeBytesPerSec", format: "bytesPerSec" },
  },
];

const HPE_NIMBLE_KIND_PAGES: Partial<Record<string, StorageArrayKindPage>> = {
  [StorageArrayResourceKind.Volume]: {
    description: translationKey(
      "The volumes of this HPE Alletra 6000 or Nimble Storage group: pool membership, provisioning, compressed space used and 5-minute performance.",
    ),
    noItemsMessage: translationKey(
      "No volumes in the inventory yet. They appear a few minutes after the probe first reads this array over the Nimble OS REST API.",
    ),
    tileDescription: translationKey(
      "Volumes reported over the Nimble OS REST API, with storage pools below.",
    ),
    topLists: {
      largestDescription: translationKey(
        "Volumes consuming the most physical space across volume and snapshot data.",
      ),
      largestTooltip: translationKey(
        "The five volumes with the highest compressed physical usage including snapshots.",
      ),
    },
    columns: [
      STATUS_COLUMN,
      {
        type: "value",
        id: "pool",
        title: translationKey("Pool"),
        description: translationKey("The storage pool backing this volume."),
        value: { column: "groupName", format: "text" },
      },
      {
        type: "value",
        id: "provisioning",
        title: translationKey("Provisioning"),
        description: translationKey(
          "Thin or thick allocation and deduplication setting for this volume.",
        ),
        value: { column: "componentType", format: "text" },
      },
      {
        type: "usage",
        title: translationKey("Used"),
        description: translationKey(
          "Share of the volume's provisioned size currently consumed.",
        ),
        warningPercent: 80,
        criticalPercent: 90,
      },
      {
        type: "value",
        id: "size",
        title: translationKey("Provisioned"),
        value: { column: "capacityBytes", format: "bytes" },
      },
      {
        type: "value",
        id: "data-reduction",
        title: translationKey("Data Reduction"),
        value: { column: "dataReductionRatio", format: "ratio" },
        hiddenByDefault: true,
      },
      { type: "performance" },
      { type: "lastSeen" },
    ],
    part: {
      labels: [{ label: L.volume, from: "externalId" }],
      charts: [
        {
          metricId: IDS.volumeReadLatency,
          legend: translationKey("Read"),
        },
        {
          metricId: IDS.volumeWriteLatency,
          legend: translationKey("Write"),
          overlayWithPreviousQuery: true,
        },
        {
          metricId: IDS.volumeReadIops,
          legend: translationKey("Read"),
        },
        {
          metricId: IDS.volumeWriteIops,
          legend: translationKey("Write"),
          overlayWithPreviousQuery: true,
        },
        {
          metricId: IDS.volumeReadThroughput,
          legend: translationKey("Read"),
        },
        {
          metricId: IDS.volumeWriteThroughput,
          legend: translationKey("Write"),
          overlayWithPreviousQuery: true,
        },
        {
          metricId: IDS.volumeUsed,
        },
      ],
      metricsDescription: translationKey(
        "Read and write latency, IOPS, throughput and compressed space used for this volume.",
      ),
      detailsDescription: translationKey(
        "Pool membership, provisioning, performance policy and latest 5-minute performance of this volume.",
      ),
      fields: [
        {
          title: translationKey("Pool"),
          value: { column: "groupName", format: "text" },
        },
        {
          title: translationKey("Provisioning"),
          value: { column: "componentType", format: "text" },
        },
        {
          title: translationKey("Performance Policy"),
          value: { detail: "perfPolicy", format: "text" },
        },
        {
          title: translationKey("Serial Number"),
          value: { detail: "serialNumber", format: "text" },
        },
        {
          title: translationKey("Provisioned Size"),
          value: { column: "capacityBytes", format: "bytes" },
        },
        {
          title: translationKey("Used Space"),
          value: { column: "usedBytes", format: "bytes" },
        },
        {
          title: translationKey("Data Reduction"),
          value: { column: "dataReductionRatio", format: "ratio" },
        },
        ...PERFORMANCE_FIELDS,
      ],
    },
  },
  [HpeNimbleKind.Pool]: {
    columns: [
      STATUS_COLUMN,
      {
        type: "value",
        id: "tier",
        title: translationKey("Media"),
        description: translationKey(
          "All-flash or hybrid pool media type and deduplication state.",
        ),
        value: { column: "componentType", format: "text" },
      },
      {
        type: "usage",
        title: translationKey("Used"),
        description: translationKey(
          "Share of the pool's usable capacity currently consumed.",
        ),
        warningPercent: 80,
        criticalPercent: 90,
      },
      {
        type: "value",
        id: "capacity",
        title: translationKey("Usable Capacity"),
        value: { column: "capacityBytes", format: "bytes" },
      },
      {
        type: "value",
        id: "volumes",
        title: translationKey("Volumes"),
        value: { detail: "volumes", format: "count" },
      },
      { type: "lastSeen" },
    ],
    part: {
      labels: [{ label: L.pool, from: "externalId" }],
      charts: [
        { metricId: IDS.poolUsedPercent },
        { metricId: IDS.poolUsed },
        { metricId: IDS.poolTotal },
      ],
      metricsDescription: translationKey(
        "Space consumption and capacity utilization of this Nimble storage pool.",
      ),
      detailsDescription: translationKey(
        "Media tier, deduplication setting, volume count and space usage of this storage pool.",
      ),
      fields: [
        {
          title: translationKey("Media"),
          value: { column: "componentType", format: "text" },
        },
        {
          title: translationKey("Usable Capacity"),
          value: { column: "capacityBytes", format: "bytes" },
        },
        {
          title: translationKey("Used Space"),
          value: { column: "usedBytes", format: "bytes" },
        },
        {
          title: translationKey("Volumes"),
          value: { detail: "volumes", format: "count" },
        },
      ],
      alerts: {
        title: translationKey("Alert on Pools"),
        description: translationKey(
          "Warn when a storage pool approaches its usable capacity limit.",
        ),
        templateIds: ["hpenimble-pool-capacity-high"],
      },
    },
  },
  [StorageArrayResourceKind.Host]: {
    description: translationKey(
      "The initiator groups defined on this HPE Alletra 6000 or Nimble Storage group, with their protocol, initiators and mapped volumes.",
    ),
    noItemsMessage: translationKey(
      "No initiator groups in the inventory yet. They appear after the probe reads this array.",
    ),
    columns: [
      STATUS_COLUMN,
      {
        type: "value",
        id: "protocol",
        title: translationKey("Protocol"),
        value: { column: "componentType", format: "text" },
      },
      {
        type: "value",
        id: "initiators",
        title: translationKey("Initiators"),
        value: { column: "connectionCount", format: "count" },
      },
      {
        type: "value",
        id: "volumes",
        title: translationKey("Mapped Volumes"),
        value: { detail: "volumes", format: "count" },
      },
      { type: "lastSeen" },
    ],
    part: {
      labels: [{ label: L.host, from: "externalId" }],
      charts: [{ metricId: IDS.hostInitiators }],
      metricsDescription: translationKey(
        "Registered FC or iSCSI initiators in this initiator group.",
      ),
      detailsDescription: translationKey(
        "Access protocol, registered initiator count and mapped volumes.",
      ),
      fields: [
        {
          title: translationKey("Protocol"),
          value: { column: "componentType", format: "text" },
        },
        {
          title: translationKey("Initiators"),
          value: { column: "connectionCount", format: "count" },
        },
        {
          title: translationKey("Mapped Volumes"),
          value: { detail: "volumes", format: "count" },
        },
      ],
    },
  },
  [HpeNimbleKind.ReplicationPartner]: {
    columns: [
      STATUS_COLUMN,
      {
        type: "value",
        id: "target",
        title: translationKey("Hostname"),
        value: { column: "groupName", format: "text" },
      },
      {
        type: "value",
        id: "partner-type",
        title: translationKey("Partner Type"),
        value: { column: "componentType", format: "text" },
      },
      {
        type: "value",
        id: "detail",
        title: translationKey("Last Error / State"),
        value: { column: "statusDetail", format: "text" },
      },
      { type: "lastSeen" },
    ],
    part: {
      labels: [{ label: L.partner, from: "externalId" }],
      charts: [{ metricId: IDS.partnerUnhealthy }],
      metricsDescription: translationKey(
        "Reachability and synchronization health of this replication partner over time.",
      ),
      detailsDescription: translationKey(
        "Partner hostname, type, pause state and latest replication error detail.",
      ),
      fields: [
        {
          title: translationKey("Hostname"),
          value: { column: "groupName", format: "text" },
        },
        {
          title: translationKey("Partner Type"),
          value: { column: "componentType", format: "text" },
        },
        {
          title: translationKey("Last Error / State"),
          value: { column: "statusDetail", format: "text" },
        },
        {
          title: translationKey("Paused"),
          value: { detail: "paused", format: "text" },
        },
      ],
      alerts: {
        title: translationKey("Alert on Replication Partners"),
        description: translationKey(
          "Page when a replication partner becomes unreachable, paused or fails synchronization.",
        ),
        templateIds: ["hpenimble-partner-unhealthy"],
      },
    },
  },
};

export default HPE_NIMBLE_KIND_PAGES;
