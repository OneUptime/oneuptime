import {
  FacetOperatorMap,
  FacetSelectionMap,
  FacetTileSelection,
  isFacetTileSelectionApplied,
} from "../ResourceOwners/FacetTileSelection";
import { buildBooleanFacetQuery } from "../ResourceOwners/FacetColumnQuery";
import {
  normalizeFacetValues,
  resolveFacetOperator,
} from "../ResourceOwners/FacetSelectionState";
import { FilterOperator } from "../ResourceOwners/FilterChipDropdownTypes";
import { ResourceFacet } from "../ResourceOwners/ResourceFacet";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import Query from "Common/Types/BaseDatabase/Query";
import {
  CountByGroupRow,
  CountByGroupValue,
} from "Common/Types/Database/CountByGroup";
import {
  Amber500,
  Emerald500,
  Gray500,
  Red500,
} from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import RememberedChoice from "Common/UI/Utils/RememberedChoice";
import { translationKey } from "Common/Types/Translator";

/*
 * Fleet-wide monitor status summary strip above MonitorTable: Operational,
 * Degraded, Offline, and Paused. Mirrors SloStatusSummaryTiles so clicking a
 * tile moves the table's own facet chips and clicking it again clears them.
 *
 * Paused (monitoring turned off) is a deliberate operator choice, never a
 * fault, so it uses calm grey (Gray500 / text-gray-900) per
 * Docs/ux/README.md#side-menus (DeliberateStatesNotDangerGuard).
 *
 * React-free so pure unit tests and App tests can verify its queries and
 * facet-toggle logic without mounting React.
 */

export const MONITOR_STATUS_FACET_KEY: string = "currentMonitorStatus";
export const MONITOR_MONITORING_FACET_KEY: string = "monitorMonitoring";
export const MONITOR_MONITORING_QUERY_FIELD: string = "disableActiveMonitoring";

export enum MonitorMonitoringFacetValue {
  Active = "false",
  Paused = "true",
}

export enum MonitorStatusSummaryTileKey {
  Operational = "operational",
  Degraded = "degraded",
  Offline = "offline",
  Paused = "paused",
}

export interface MonitorStatusSummaryTile {
  key: MonitorStatusSummaryTileKey;
  label: string;
  caption: string;
  dotColor: Color;
  // Tailwind text class for the count while it is above zero.
  attentionClassName: string;
}

export const MONITOR_STATUS_SUMMARY_TILES: ReadonlyArray<MonitorStatusSummaryTile> =
  [
    {
      key: MonitorStatusSummaryTileKey.Operational,
      label: translationKey("Operational"),
      caption: translationKey("Checked and reporting operational."),
      dotColor: Emerald500,
      attentionClassName: "text-emerald-600",
    },
    {
      key: MonitorStatusSummaryTileKey.Degraded,
      label: translationKey("Degraded"),
      caption: translationKey("Not operational and not offline."),
      dotColor: Amber500,
      attentionClassName: "text-amber-600",
    },
    {
      key: MonitorStatusSummaryTileKey.Offline,
      label: translationKey("Offline"),
      caption: translationKey("Currently reporting offline."),
      dotColor: Red500,
      attentionClassName: "text-red-600",
    },
    {
      key: MonitorStatusSummaryTileKey.Paused,
      label: translationKey("Paused"),
      caption: translationKey("Monitoring is turned off."),
      dotColor: Gray500,
      attentionClassName: "text-gray-900",
    },
  ];

export const MONITOR_MONITORING_FACET: ResourceFacet = {
  key: MONITOR_MONITORING_FACET_KEY,
  label: "Monitoring",
  icon: IconProp.Power,
  isMultiSelect: false,
  queryField: MONITOR_MONITORING_QUERY_FIELD,
  options: [
    { value: MonitorMonitoringFacetValue.Active, label: "Active" },
    { value: MonitorMonitoringFacetValue.Paused, label: "Paused" },
  ],
  supportedOperators: ["is", "is_not"],
  toQueryValue: (values: Array<string>, operator: FilterOperator): unknown => {
    return buildBooleanFacetQuery(values, operator);
  },
};

export interface MonitorStatusBuckets {
  operational: Array<string>;
  degraded: Array<string>;
  offline: Array<string>;
}

/*
 * Partitions the project's monitor statuses into the three active health
 * buckets. Offline takes precedence over Operational if a custom status sets
 * both flags, matching MonitorOverviewPresentationUtil.getStatusTone.
 */
export function partitionMonitorStatusIds(
  statuses: ReadonlyArray<
    Pick<MonitorStatus, "_id" | "id" | "isOperationalState" | "isOfflineState">
  >,
): MonitorStatusBuckets {
  const buckets: MonitorStatusBuckets = {
    operational: [],
    degraded: [],
    offline: [],
  };

  for (const status of statuses) {
    const id: string = (status._id || status.id?.toString() || "").toString();

    if (!id) {
      continue;
    }

    if (status.isOfflineState) {
      buckets.offline.push(id);
    } else if (status.isOperationalState) {
      buckets.operational.push(id);
    } else {
      buckets.degraded.push(id);
    }
  }

  return buckets;
}

/*
 * Whether a MonitorTable mount should show the fleet status summary strip.
 * Suppressed on archived views and on pages already pre-filtered to a specific
 * status or monitoring flag (Disabled, Not Operational, Probe Disconnected,
 * No Probe Enabled), where the strip would either count outside the page's
 * scope or let a click overwrite the page's pinned filter.
 */
export function shouldShowMonitorStatusSummary(data: {
  query?: Query<Monitor> | undefined;
  isArchivedView?: boolean | undefined;
  showStatusSummary?: boolean | undefined;
}): boolean {
  if (data.showStatusSummary === false || data.isArchivedView) {
    return false;
  }

  if (!data.query || typeof data.query !== "object") {
    return true;
  }

  const record: Record<string, unknown> = data.query as Record<string, unknown>;

  for (const pinnedField of [
    "disableActiveMonitoring",
    "currentMonitorStatus",
    "currentMonitorStatusId",
    "isAllProbesDisconnectedFromThisMonitor",
    "isNoProbeEnabledOnThisMonitor",
  ]) {
    if (
      Object.prototype.hasOwnProperty.call(record, pinnedField) &&
      record[pinnedField] !== undefined &&
      record[pinnedField] !== null
    ) {
      return false;
    }
  }

  return true;
}

/*
 * The monitors the strip counts: the table's own scope, in the project,
 * archived ones left out. Each tile is a part of them (below).
 */
export function getMonitorStatusSummaryQuery(data: {
  baseQuery: Query<Monitor>;
  projectId: ObjectID;
}): Query<Monitor> {
  return {
    ...data.baseQuery,
    projectId: data.projectId,
    isArchived: false,
  };
}

/*
 * What one tile counts, as a count of its own would ask it. The strip asks
 * them all in one grouped count (countMonitorStatusSummaryTiles, #12436);
 * this says what each tile's number means.
 */
export function getMonitorStatusSummaryTileQuery(data: {
  tile: MonitorStatusSummaryTile;
  baseQuery: Query<Monitor>;
  projectId: ObjectID;
}): Query<Monitor> {
  const base: Query<Monitor> = getMonitorStatusSummaryQuery({
    baseQuery: data.baseQuery,
    projectId: data.projectId,
  });

  switch (data.tile.key) {
    case MonitorStatusSummaryTileKey.Operational:
      return {
        ...base,
        disableActiveMonitoring: false,
        currentMonitorStatus: {
          isOperationalState: true,
          isOfflineState: false,
          projectId: data.projectId,
        },
      };
    case MonitorStatusSummaryTileKey.Degraded:
      return {
        ...base,
        disableActiveMonitoring: false,
        currentMonitorStatus: {
          isOperationalState: false,
          isOfflineState: false,
          projectId: data.projectId,
        },
      };
    case MonitorStatusSummaryTileKey.Offline:
      return {
        ...base,
        disableActiveMonitoring: false,
        currentMonitorStatus: {
          isOfflineState: true,
          projectId: data.projectId,
        },
      };
    case MonitorStatusSummaryTileKey.Paused:
    default:
      return {
        ...base,
        disableActiveMonitoring: true,
      };
  }
}

/*
 * THE STRIP'S FOUR NUMBERS IN ONE READ (#12436).
 *
 * Each tile asked a count of its own: four counts of the monitors with the
 * same filters, and the project's statuses beside them, read again on every
 * read of the table below - every 5 s while monitors changed. The strip
 * asks one grouped count instead, of the monitors by their status and by
 * whether monitoring is off, and works each tile's number out of the groups
 * and the project's statuses (countMonitorStatusSummaryTiles).
 */
export const MONITOR_STATUS_SUMMARY_GROUP_BY: Array<
  "currentMonitorStatusId" | "disableActiveMonitoring"
> = ["currentMonitorStatusId", "disableActiveMonitoring"];

/*
 * How often the strip reads again while monitors change: at most once in
 * this long, however many change (useLiveRefresh). The first change after
 * a quiet spell shows at once.
 */
export const MONITOR_STATUS_SUMMARY_MIN_INTERVAL_IN_MS: number = 30 * 1000;

export type MonitorStatusSummaryCounts = Record<
  MonitorStatusSummaryTileKey,
  number
>;

type SummaryStatus = Pick<
  MonitorStatus,
  "_id" | "id" | "isOperationalState" | "isOfflineState"
>;

const getStatusIdString: (status: SummaryStatus) => string = (
  status: SummaryStatus,
): string => {
  return (status._id || status.id?.toString() || "").toString().toLowerCase();
};

/*
 * The tile a status's monitors are counted in while monitoring is on, as
 * the tile's own count reads the status's flags
 * (getMonitorStatusSummaryTileQuery): Offline whatever else it says,
 * Operational when operational and not offline, Degraded when neither.
 */
const getTileOfStatus: (
  status: SummaryStatus,
) => MonitorStatusSummaryTileKey | null = (
  status: SummaryStatus,
): MonitorStatusSummaryTileKey | null => {
  if (status.isOfflineState === true) {
    return MonitorStatusSummaryTileKey.Offline;
  }

  if (status.isOfflineState !== false) {
    return null;
  }

  if (status.isOperationalState === true) {
    return MonitorStatusSummaryTileKey.Operational;
  }

  if (status.isOperationalState === false) {
    return MonitorStatusSummaryTileKey.Degraded;
  }

  return null;
};

/*
 * Each tile's number, out of the monitors counted by status and by whether
 * monitoring is off (MONITOR_STATUS_SUMMARY_GROUP_BY), as the tile's own
 * count would count them: Paused is monitoring off, whatever the status;
 * the other three are monitoring on, in a status of the project's with the
 * tile's flags. A monitor in a status not among `statuses` is in none of
 * them, as a count that reads its status in the project counts it in none.
 */
export function countMonitorStatusSummaryTiles(data: {
  groups: ReadonlyArray<CountByGroupRow>;
  statuses: ReadonlyArray<SummaryStatus>;
}): MonitorStatusSummaryCounts {
  const counts: MonitorStatusSummaryCounts = {
    [MonitorStatusSummaryTileKey.Operational]: 0,
    [MonitorStatusSummaryTileKey.Degraded]: 0,
    [MonitorStatusSummaryTileKey.Offline]: 0,
    [MonitorStatusSummaryTileKey.Paused]: 0,
  };

  const tileOfStatusId: Map<string, MonitorStatusSummaryTileKey> = new Map();

  for (const status of data.statuses) {
    const id: string = getStatusIdString(status);
    const tile: MonitorStatusSummaryTileKey | null = getTileOfStatus(status);

    if (id && tile) {
      tileOfStatusId.set(id, tile);
    }
  }

  for (const group of data.groups) {
    const isPaused: CountByGroupValue | undefined =
      group.values["disableActiveMonitoring"];

    if (isPaused === true) {
      counts[MonitorStatusSummaryTileKey.Paused] += group.count;
      continue;
    }

    if (isPaused !== false) {
      continue;
    }

    const statusId: CountByGroupValue | undefined =
      group.values["currentMonitorStatusId"];
    const tile: MonitorStatusSummaryTileKey | undefined =
      typeof statusId === "string"
        ? tileOfStatusId.get(statusId.toLowerCase())
        : undefined;

    if (tile) {
      counts[tile] += group.count;
    }
  }

  return counts;
}

/*
 * The statuses the groups name that `statuses` does not hold: one made
 * since they were read, that a monitor is in already. The strip reads the
 * statuses again then, so the monitor is counted.
 */
export function getUnknownMonitorStatusIds(data: {
  groups: ReadonlyArray<CountByGroupRow>;
  statuses: ReadonlyArray<SummaryStatus>;
}): Array<string> {
  const known: Set<string> = new Set(data.statuses.map(getStatusIdString));
  const unknown: Set<string> = new Set();

  for (const group of data.groups) {
    const statusId: CountByGroupValue | undefined =
      group.values["currentMonitorStatusId"];

    if (typeof statusId === "string" && !known.has(statusId.toLowerCase())) {
      unknown.add(statusId.toLowerCase());
    }
  }

  return Array.from(unknown);
}

export function getMonitorStatusSummaryTileSelections(data: {
  tile: MonitorStatusSummaryTile;
  statusBuckets: MonitorStatusBuckets;
}): Array<FacetTileSelection> | null {
  if (data.tile.key === MonitorStatusSummaryTileKey.Paused) {
    return [
      {
        facetKey: MONITOR_MONITORING_FACET_KEY,
        values: [MonitorMonitoringFacetValue.Paused],
        operator: "is",
      },
      {
        facetKey: MONITOR_STATUS_FACET_KEY,
        values: [],
        operator: "is",
      },
    ];
  }

  const statusIds: Array<string> =
    data.tile.key === MonitorStatusSummaryTileKey.Operational
      ? data.statusBuckets.operational
      : data.tile.key === MonitorStatusSummaryTileKey.Degraded
        ? data.statusBuckets.degraded
        : data.statusBuckets.offline;

  // If the project has no statuses defined in this bucket, do not apply an empty filter.
  if (statusIds.length === 0) {
    return null;
  }

  return [
    {
      facetKey: MONITOR_MONITORING_FACET_KEY,
      values: [MonitorMonitoringFacetValue.Active],
      operator: "is",
    },
    {
      facetKey: MONITOR_STATUS_FACET_KEY,
      values: statusIds,
      operator: "is",
    },
  ];
}

export function isMonitorStatusSummaryTileApplied(data: {
  tile: MonitorStatusSummaryTile;
  statusBuckets: MonitorStatusBuckets;
  facetSelections: FacetSelectionMap;
  facetOperators: FacetOperatorMap;
}): boolean {
  const selections: Array<FacetTileSelection> | null =
    getMonitorStatusSummaryTileSelections({
      tile: data.tile,
      statusBuckets: data.statusBuckets,
    });

  if (!selections) {
    return false;
  }

  return selections.every((selection: FacetTileSelection): boolean => {
    return isFacetTileSelectionApplied(
      selection,
      data.facetSelections,
      data.facetOperators,
    );
  });
}

export interface ApplyMonitorStatusSummaryTileOptions {
  tile: MonitorStatusSummaryTile;
  statusBuckets: MonitorStatusBuckets;
  facetSelections: FacetSelectionMap;
  facetOperators: FacetOperatorMap;
  setFacetSelection: (
    facetKey: string,
    values: Array<string>,
    operator?: FilterOperator,
  ) => void;
}

export function applyMonitorStatusSummaryTile(
  options: ApplyMonitorStatusSummaryTileOptions,
): void {
  const selections: Array<FacetTileSelection> | null =
    getMonitorStatusSummaryTileSelections({
      tile: options.tile,
      statusBuckets: options.statusBuckets,
    });

  if (!selections) {
    return;
  }

  const isApplied: boolean = isMonitorStatusSummaryTileApplied({
    tile: options.tile,
    statusBuckets: options.statusBuckets,
    facetSelections: options.facetSelections,
    facetOperators: options.facetOperators,
  });

  for (const selection of selections) {
    if (!selection.facetKey) {
      continue;
    }

    if (isApplied) {
      options.setFacetSelection(selection.facetKey, [], "is");
      continue;
    }

    options.setFacetSelection(
      selection.facetKey,
      normalizeFacetValues(selection.values),
      resolveFacetOperator(selection.operator),
    );
  }
}

export const MONITOR_SUMMARY_HAD_MONITORS_KEY_PREFIX: string =
  "oneuptime-monitor-summary-had-monitors:";

export function getMonitorSummaryHadMonitorsKey(projectId: string): string {
  return `${MONITOR_SUMMARY_HAD_MONITORS_KEY_PREFIX}${projectId}`;
}

export function readProjectHadMonitors(projectId: string): boolean {
  return (
    RememberedChoice.read(getMonitorSummaryHadMonitorsKey(projectId)) === "1"
  );
}

export function rememberProjectHasMonitors(
  projectId: string,
  hasMonitors: boolean,
): void {
  const key: string = getMonitorSummaryHadMonitorsKey(projectId);

  if (hasMonitors) {
    RememberedChoice.remember(key, "1");
  } else {
    RememberedChoice.forget(key);
  }
}
