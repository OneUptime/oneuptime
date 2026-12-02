import { translationKey } from "../../../../Translator";
import StorageArrayResourceKind from "../../../StorageArrayResourceKind";
import {
  StorageArrayKindColumn,
  StorageArrayKindField,
  StorageArrayKindPage,
} from "../../../StorageArrayPlatform";
import { HPE_WSAPI_METRIC_IDS } from "./HpeWsapiMetrics";
import { HPE_WSAPI_LABELS, HpeWsapiKind } from "./HpeWsapiSeries";

/*
 * What an HPE 3PAR / Primera / Alletra 9000 array's inventory pages say, list
 * and chart (StorageArrayPlatform.kindPages): its virtual volumes, hosts,
 * Common Provisioning Groups (CPGs) and Remote Copy groups.
 */

const IDS: typeof HPE_WSAPI_METRIC_IDS = HPE_WSAPI_METRIC_IDS;
const L: typeof HPE_WSAPI_LABELS = HPE_WSAPI_LABELS;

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

const HPE_WSAPI_KIND_PAGES: Partial<Record<string, StorageArrayKindPage>> = {
  [StorageArrayResourceKind.Volume]: {
    description: translationKey(
      "The virtual volumes of this HPE array: the CPG each draws space from, its provisioning type, space used and latest System Reporter performance.",
    ),
    noItemsMessage: translationKey(
      "No virtual volumes in the inventory yet. They appear a few minutes after the probe first reads this array over WSAPI.",
    ),
    tileDescription: translationKey(
      "Virtual volumes reported over WSAPI, with Common Provisioning Groups below.",
    ),
    topLists: {
      largestDescription: translationKey(
        "Virtual volumes consuming the most physical space.",
      ),
      largestTooltip: translationKey(
        "The five virtual volumes with the highest used space across user, snapshot and admin allocations.",
      ),
    },
    columns: [
      STATUS_COLUMN,
      {
        type: "value",
        id: "cpg",
        title: translationKey("CPG"),
        description: translationKey(
          "The Common Provisioning Group backing this virtual volume.",
        ),
        value: { column: "groupName", format: "text" },
      },
      {
        type: "value",
        id: "provisioning",
        title: translationKey("Provisioning"),
        description: translationKey(
          "How space is allocated: Thin (TPVV), Dedup (TDVV), Full (FPVV) or Snapshot.",
        ),
        value: { column: "componentType", format: "text" },
      },
      {
        type: "usage",
        title: translationKey("Used"),
        description: translationKey(
          "Share of the virtual volume's provisioned size currently allocated.",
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
        "Read and write latency, IOPS, throughput and space used for this virtual volume.",
      ),
      detailsDescription: translationKey(
        "Provisioning, CPG membership, WWN and latest performance of this virtual volume.",
      ),
      fields: [
        {
          title: translationKey("CPG"),
          value: { column: "groupName", format: "text" },
        },
        {
          title: translationKey("Provisioning"),
          value: { column: "componentType", format: "text" },
        },
        {
          title: translationKey("WWN"),
          value: { detail: "wwn", format: "text" },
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
  [HpeWsapiKind.Cpg]: {
    columns: [
      STATUS_COLUMN,
      {
        type: "value",
        id: "domain",
        title: translationKey("Domain"),
        value: { column: "groupName", format: "text" },
      },
      {
        type: "value",
        id: "raid",
        title: translationKey("Layout"),
        description: translationKey(
          "RAID level and drive media type configured for this CPG.",
        ),
        value: { column: "componentType", format: "text" },
      },
      {
        type: "usage",
        title: translationKey("Used"),
        description: translationKey(
          "Used space against the CPG's growth limit (or total allocated space when no growth limit is set).",
        ),
        warningPercent: 80,
        criticalPercent: 90,
      },
      {
        type: "value",
        id: "allocated",
        title: translationKey("Total / Limit"),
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
      labels: [{ label: L.cpg, from: "externalId" }],
      charts: [
        { metricId: IDS.cpgUsedPercent },
        { metricId: IDS.cpgUsed },
        { metricId: IDS.cpgTotal },
      ],
      metricsDescription: translationKey(
        "Space consumption and growth-limit utilization of this Common Provisioning Group.",
      ),
      detailsDescription: translationKey(
        "Health, layout, domain and space allocation of this Common Provisioning Group.",
      ),
      fields: [
        {
          title: translationKey("Domain"),
          value: { column: "groupName", format: "text" },
        },
        {
          title: translationKey("Layout"),
          value: { column: "componentType", format: "text" },
        },
        {
          title: translationKey("State Detail"),
          value: { column: "statusDetail", format: "text" },
        },
        {
          title: translationKey("Total / Growth Limit"),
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
        title: translationKey("Alert on CPGs"),
        description: translationKey(
          "Page when a CPG becomes degraded or approaches its growth limit.",
        ),
        templateIds: ["hpewsapi-cpg-not-normal", "hpewsapi-cpg-capacity-high"],
      },
    },
  },
  [StorageArrayResourceKind.Host]: {
    description: translationKey(
      "The hosts defined on this HPE array, with their active FC/iSCSI paths, exported VLUNs and OS persona.",
    ),
    noItemsMessage: translationKey(
      "No hosts in the inventory yet. Hosts appear after the probe reads the array over WSAPI.",
    ),
    columns: [
      STATUS_COLUMN,
      {
        type: "value",
        id: "paths",
        title: translationKey("Active Paths"),
        value: { column: "connectionCount", format: "count" },
      },
      {
        type: "value",
        id: "vluns",
        title: translationKey("VLUNs"),
        value: { detail: "vluns", format: "count" },
      },
      {
        type: "value",
        id: "persona",
        title: translationKey("Persona"),
        value: { column: "componentType", format: "text" },
      },
      {
        type: "value",
        id: "domain",
        title: translationKey("Domain"),
        value: { column: "groupName", format: "text" },
        hiddenByDefault: true,
      },
      { type: "lastSeen" },
    ],
    part: {
      labels: [{ label: L.host, from: "externalId" }],
      charts: [{ metricId: IDS.hostActivePaths }],
      metricsDescription: translationKey(
        "Active Fibre Channel and iSCSI paths connected for this host.",
      ),
      detailsDescription: translationKey(
        "Host persona, active paths, domain and exported VLUN count.",
      ),
      fields: [
        {
          title: translationKey("Active Paths"),
          value: { column: "connectionCount", format: "count" },
        },
        {
          title: translationKey("Exported VLUNs"),
          value: { detail: "vluns", format: "count" },
        },
        {
          title: translationKey("Persona"),
          value: { column: "componentType", format: "text" },
        },
        {
          title: translationKey("Operating System"),
          value: { detail: "os", format: "text" },
        },
        {
          title: translationKey("Domain"),
          value: { column: "groupName", format: "text" },
        },
      ],
    },
  },
  [HpeWsapiKind.RemoteCopyGroup]: {
    columns: [
      STATUS_COLUMN,
      {
        type: "value",
        id: "sync-status",
        title: translationKey("Sync Status"),
        value: { detail: "syncStatus", format: "text" },
      },
      {
        type: "value",
        id: "mode",
        title: translationKey("Mode"),
        value: { column: "statusDetail", format: "text" },
      },
      {
        type: "value",
        id: "role",
        title: translationKey("Role"),
        value: { column: "componentType", format: "text" },
      },
      {
        type: "value",
        id: "target",
        title: translationKey("Target Array"),
        value: { column: "groupName", format: "text" },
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
      labels: [{ label: L.rcg, from: "externalId" }],
      charts: [{ metricId: IDS.rcgNotHealthy }],
      metricsDescription: translationKey(
        "Health state of this Remote Copy replication group over time.",
      ),
      detailsDescription: translationKey(
        "Replication mode, role, target system and synchronization state.",
      ),
      fields: [
        {
          title: translationKey("Sync Status"),
          value: { detail: "syncStatus", format: "text" },
        },
        {
          title: translationKey("Mode"),
          value: { column: "statusDetail", format: "text" },
        },
        {
          title: translationKey("Role"),
          value: { column: "componentType", format: "text" },
        },
        {
          title: translationKey("Target Array"),
          value: { column: "groupName", format: "text" },
        },
        {
          title: translationKey("Replicated Volumes"),
          value: { detail: "volumes", format: "count" },
        },
      ],
      alerts: {
        title: translationKey("Alert on Remote Copy"),
        description: translationKey(
          "Page when a Remote Copy group stops replicating or falls out of sync.",
        ),
        templateIds: ["hpewsapi-rcg-not-healthy"],
      },
    },
  },
};

export default HPE_WSAPI_KIND_PAGES;
