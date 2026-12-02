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

export function getMonitorStatusSummaryTileQuery(data: {
  tile: MonitorStatusSummaryTile;
  baseQuery: Query<Monitor>;
  projectId: ObjectID;
}): Query<Monitor> {
  const base: Query<Monitor> = {
    ...data.baseQuery,
    projectId: data.projectId,
    isArchived: false,
  };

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
