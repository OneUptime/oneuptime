import IconProp from "Common/Types/Icon/IconProp";
import MetricsAggregationType from "Common/Types/Metrics/MetricsAggregationType";
import { FilterType } from "Common/Types/Monitor/CriteriaFilter";
import { StorageArrayResourceScope } from "Common/Types/Monitor/MonitorStepStorageArrayMonitor";
import RollingTime from "Common/Types/RollingTime/RollingTime";
import {
  STORAGE_ARRAY_COMPONENT_STATUSES,
  StorageArrayPlatform,
} from "Common/Types/StorageArray/StorageArrayPlatform";
import StorageArrayPlatformRegistry from "Common/Types/StorageArray/StorageArrayPlatformRegistry";
import StorageArrayResourceKind from "Common/Types/StorageArray/StorageArrayResourceKind";
import StorageSystem from "Common/Types/StorageArray/StorageSystem";

/*
 * ACME: A STORAGE PLATFORM THAT EXISTS ONLY IN TESTS (#11000).
 *
 * The smallest complete StorageArrayPlatform: two kinds - the shared
 * Volume and an Aggregate of its own - three metrics, a heartbeat, one
 * alert template, a resource filter, its volumes' list and page in its own
 * words (#11122) and an agent config. The offline storage-array fixture
 * registers it at runtime so the Dashboard pages prove a new platform plugs
 * in without a shipped file changing.
 */

export const ACME_STORAGE_SYSTEM: string = "acme.array";

// The kind only Acme has: shared code knows it from its kindDefinition alone.
export const ACME_AGGREGATE_KIND: string = "Aggregate";

export const ACME_METRIC_IDS: {
  volumeUsed: string;
  aggregateUsed: string;
  aggregateUsedPercent: string;
} = {
  volumeUsed: "acme-volume-used",
  aggregateUsed: "acme-aggregate-used",
  aggregateUsedPercent: "acme-aggregate-used-percent",
};

export const ACME_TEMPLATE_IDS: { heartbeat: string; aggregateFull: string } = {
  heartbeat: "acme-array-stopped-reporting",
  aggregateFull: "acme-aggregate-nearly-full",
};

// The platform is a value of its own; StorageSystem has no member for it.
const ACME: StorageSystem = ACME_STORAGE_SYSTEM as StorageSystem;

export const ACME_PLATFORM: StorageArrayPlatform = {
  storageSystem: ACME_STORAGE_SYSTEM,
  displayName: "Acme Array",
  shortName: "Acme",
  vendorName: "Acme",
  aliases: ["acme", "acme_array"],

  metricPrefix: "acme_",
  snapshotMetricNames: [
    "acme_info",
    "acme_volume_used_bytes",
    "acme_aggregate_used_bytes",
    "acme_aggregate_size_bytes",
  ],
  scrapeEndpoints: {
    volumes: [StorageArrayResourceKind.Volume],
    aggregates: [ACME_AGGREGATE_KIND],
  },

  kinds: [StorageArrayResourceKind.Volume, ACME_AGGREGATE_KIND],
  kindDefinitions: [
    {
      kind: ACME_AGGREGATE_KIND,
      singularLabel: "Aggregate",
      pluralLabel: "Aggregates",
      countLabel: {
        one: "{{count}} aggregate",
        other: "{{count}} aggregates",
      },
      icon: IconProp.Database,
      description:
        "The aggregates of this Acme array: the pools of disks its volumes are carved from.",
      noItemsMessage: "No aggregates in the inventory yet.",
    },
  ],
  // Acme reports no physical parts.
  hardwareKinds: [],
  metricFamilies: [
    { prefix: "acme_volume_", kind: StorageArrayResourceKind.Volume },
    { prefix: "acme_aggregate_", kind: ACME_AGGREGATE_KIND },
  ],
  componentStatuses: STORAGE_ARRAY_COMPONENT_STATUSES,
  objectLabels: { [StorageArrayResourceScope.Volume]: "volume" },

  metrics: [
    {
      id: ACME_METRIC_IDS.volumeUsed,
      friendlyName: "Volume Used",
      description: "Bytes each Acme volume holds.",
      metricName: "acme_volume_used_bytes",
      category: "Volumes",
      storageSystems: [ACME],
      defaultAggregation: MetricsAggregationType.Max,
      defaultResourceScope: StorageArrayResourceScope.Volume,
      objectLabel: "volume",
      unit: "bytes",
    },
    {
      id: ACME_METRIC_IDS.aggregateUsed,
      friendlyName: "Aggregate Used",
      description: "Bytes each Acme aggregate holds.",
      metricName: "acme_aggregate_used_bytes",
      category: "Capacity",
      storageSystems: [ACME],
      defaultAggregation: MetricsAggregationType.Max,
      defaultResourceScope: StorageArrayResourceScope.Array,
      objectLabel: "aggregate",
      unit: "bytes",
    },
    {
      id: ACME_METRIC_IDS.aggregateUsedPercent,
      friendlyName: "Aggregate Used Percent",
      description: "Share of each Acme aggregate in use, in percent.",
      metricName: "acme_aggregate_used_percent",
      category: "Capacity",
      storageSystems: [ACME],
      defaultAggregation: MetricsAggregationType.Max,
      defaultResourceScope: StorageArrayResourceScope.Array,
      objectLabel: "aggregate",
      unit: "%",
    },
  ],
  heartbeat: {
    templateId: ACME_TEMPLATE_IDS.heartbeat,
    metricName: "acme_info",
  },
  alertTemplates: [
    {
      id: ACME_TEMPLATE_IDS.aggregateFull,
      name: "Aggregate Nearly Full",
      summary: "An aggregate is more than 90% full.",
      description:
        "Fires when any aggregate of the array is more than 90% full, and recovers below 85%.",
      category: "Capacity",
      severity: "Warning",
      metricAlias: "aggregate_used_percent",
      metricName: "acme_aggregate_used_percent",
      groupByAttributeKey: "aggregate",
      aggregationType: MetricsAggregationType.Max,
      rollingTime: RollingTime.Past5Minutes,
      fire: { filterType: FilterType.GreaterThan, value: 90 },
      recover: { filterType: FilterType.LessThan, value: 85 },
      incidentTitle: "[Storage Array] Aggregate Nearly Full",
      incidentDescription:
        "An aggregate of the array is more than 90% full. Free space or add disks before its volumes stop taking writes.",
      criteriaName: "Aggregate Nearly Full",
      criteriaDescription: "An aggregate is more than 90% full.",
    },
  ],
  resourceFilters: [
    {
      key: "volumeName",
      description:
        "Filter to one Acme volume — the `volume` label of the acme_volume_* series (optional).",
    },
  ],

  overview: {
    countChips: [
      { kind: StorageArrayResourceKind.Volume, showWhenZero: true },
      { kind: ACME_AGGREGATE_KIND, showWhenZero: true },
    ],
    listCounts: [StorageArrayResourceKind.Volume, ACME_AGGREGATE_KIND],
    inventoryTile: {
      kind: ACME_AGGREGATE_KIND,
      sublabelKind: StorageArrayResourceKind.Volume,
    },
    topKind: StorageArrayResourceKind.Volume,
  },
  insightsSections: [
    {
      key: "aggregates",
      title: "Aggregates",
      description: "How full each aggregate is.",
      icon: IconProp.Database,
      metricIds: [ACME_METRIC_IDS.aggregateUsedPercent],
      groupByObject: true,
    },
  ],
  hardwareTables: [],

  /*
   * Its volumes' list and page, in its own words and on its own metric
   * (#11122): what a platform writes so the shared pages say nothing of
   * Pure's.
   */
  kindPages: {
    [StorageArrayResourceKind.Volume]: {
      description: "The volumes of this Acme array and how much each holds.",
      noItemsMessage:
        "No Acme volumes yet. They appear once the agent reads the array.",
      columns: [
        { type: "status", title: "Status" },
        {
          type: "value",
          id: "used",
          title: "Used",
          value: { column: "usedBytes", format: "bytes" },
        },
        { type: "lastSeen" },
      ],
      part: {
        labels: [{ label: "volume", from: "name" }],
        charts: [{ metricId: ACME_METRIC_IDS.volumeUsed }],
        metricsDescription: "How much this volume holds, as Acme reports it.",
        detailsDescription: "What Acme reports about this volume.",
        fields: [
          { title: "Volume", value: { column: "name", format: "text" } },
          { title: "Used", value: { column: "usedBytes", format: "bytes" } },
        ],
      },
    },
  },

  agentConfigs: [
    {
      key: "acme",
      label: "Acme",
      description: "The agent reads the metrics the array serves itself.",
      collectorConfigFile: "otel-collector-config.acme.yaml",
      composeProfile: "",
      endpointVariable: "ACME_ENDPOINT",
      tokenVariable: "ACME_API_TOKEN",
      exampleEndpoint: "acme-01.example.com",
      exporterService: null,
      arrayNoun: "Acme array",
    },
  ],
};

/*
 * A copy of ACME_PLATFORM with some fields replaced, for the tests that
 * check what registration refuses.
 */
export function acmePlatformWith(
  overrides: Partial<StorageArrayPlatform>,
): StorageArrayPlatform {
  return { ...ACME_PLATFORM, ...overrides };
}

// Adds Acme to the platforms, for one test file; unregisterAcme undoes it.
export function registerAcmePlatform(): void {
  StorageArrayPlatformRegistry.register(ACME_PLATFORM);
}

export function unregisterAcmePlatform(): void {
  StorageArrayPlatformRegistry.unregister(ACME_STORAGE_SYSTEM);
}
