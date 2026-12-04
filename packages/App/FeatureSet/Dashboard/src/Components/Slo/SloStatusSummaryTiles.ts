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
import {
  FilterChipDropdownOption,
  FilterOperator,
} from "../ResourceOwners/FilterChipDropdownTypes";
import { ResourceFacet } from "../ResourceOwners/ResourceFacet";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import Query from "Common/Types/BaseDatabase/Query";
import { Gray500 } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import {
  CountByGroupRow,
  CountByGroupValue,
} from "Common/Types/Database/CountByGroup";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import SloStatus from "Common/Types/ServiceLevelObjective/SloStatus";
import {
  getSloDeploymentGateColor,
  getSloStatusColor,
} from "Common/Utils/Slo/SloStatusColor";
import RememberedChoice from "Common/UI/Utils/RememberedChoice";

/*
 * The SLO list's status vocabulary: how a row reads (Archived, Disabled, or
 * its measured status), which chips the list's facet bar offers for that, and
 * the summary tiles above the table.
 *
 * Every tile answers a question the user immediately wants the rows for - "two
 * SLOs have exhausted their budget, which two?" - so a tile's count, the rows
 * its click produces, and the pill each of those rows wears are all derived
 * from the definitions here and cannot drift apart. The counts are fetched in
 * SloStatusSummaryCards, the rows by the ModelTable on the SLOs page.
 *
 * React-free, and free of RouteMap / Navigation (which read `window` at module
 * load), so App tests can pin it without a renderer.
 */

/*
 * Shared by the table's `id`, its `userPreferencesKey` and the URL namespace
 * its filter, facet and view state are persisted under.
 */
export const SLOS_TABLE_ID: string = "slos-table";

export const SLO_STATUS_FACET_KEY: string = "sloStatus";
export const SLO_DEPLOYMENTS_FACET_KEY: string = "sloDeployments";
export const SLO_ENABLED_FACET_KEY: string = "sloEnabled";

/*
 * The column each chip owns. The column-filter popup must not also offer a
 * filter on either: BaseModelTable builds its request as
 * `{...props.query, ...columnFilterQuery}`, so a popup filter on a chip's
 * column replaces the chip's constraint outright - silently, while the chip
 * carries on claiming it applies.
 */
export const SLO_FACET_QUERY_FIELDS: {
  status: string;
  deployments: string;
  enabled: string;
} = {
  status: "sloStatus",
  deployments: "deploymentsAllowed",
  enabled: "isEnabled",
};

// String forms of the boolean, as buildBooleanFacetQuery reads them.
export enum SloEnabledFacetValue {
  Enabled = "true",
  Disabled = "false",
}

/*
 * The deploy gate's answer, as the Deployments chip offers it (#6377): Frozen
 * while the SLO's error budget policy tier freezes deployments
 * (deploymentsAllowed false), Allowed otherwise.
 */
export enum SloDeploymentsFacetValue {
  Frozen = "false",
  Allowed = "true",
}

/*
 * The base query of the live SLO list. Archived SLOs are retired - hidden from
 * the list and not evaluated - and live on their own Archived page instead.
 * Built fresh on every call so no caller can mutate a shared object.
 */
export type GetSloListBaseQueryFunction = () => Query<ServiceLevelObjective>;

export const getSloListBaseQuery: GetSloListBaseQueryFunction =
  (): Query<ServiceLevelObjective> => {
    return {
      isArchived: false,
    };
  };

type ToStatusOptionFunction = (status: SloStatus) => FilterChipDropdownOption;

const toStatusOption: ToStatusOptionFunction = (
  status: SloStatus,
): FilterChipDropdownOption => {
  return {
    value: status,
    label: status,
    color: getSloStatusColor(status).toString(),
  };
};

/*
 * The chips the SLO list offers beside Owner. A module-level constant on
 * purpose: useResourceOwners derives its facet lookups from this array, so a
 * fresh array on every render would churn them.
 */
export const SLO_LIST_FACETS: Array<ResourceFacet> = [
  {
    key: SLO_STATUS_FACET_KEY,
    label: "Status",
    icon: IconProp.Gauge,
    isMultiSelect: true,
    queryField: SLO_FACET_QUERY_FIELDS.status,
    /*
     * "is empty" stays on offer: an SLO with no status has never been
     * evaluated, and "what has not been measured yet?" is a real question.
     */
    options: Object.values(SloStatus).map(toStatusOption),
  },
  /*
   * Which SLOs are freezing deployments right now (#6377): what a release
   * team that gates many services on their SLOs asks, without opening each.
   * Next to Status, worded as the tiers table's Deployments column words a
   * tier, and coloured as the deploy gate is everywhere.
   */
  {
    key: SLO_DEPLOYMENTS_FACET_KEY,
    label: "Deployments",
    icon: IconProp.RocketLaunch,
    isMultiSelect: false,
    queryField: SLO_FACET_QUERY_FIELDS.deployments,
    options: [
      {
        value: SloDeploymentsFacetValue.Frozen,
        label: "Frozen",
        color: getSloDeploymentGateColor(false).toString(),
      },
      {
        value: SloDeploymentsFacetValue.Allowed,
        label: "Allowed",
        color: getSloDeploymentGateColor(true).toString(),
      },
    ],
    // The column is NOT NULL, so there is nothing for "is empty" to find.
    supportedOperators: ["is", "is_not"],
    toQueryValue: (
      values: Array<string>,
      operator: FilterOperator,
    ): unknown => {
      return buildBooleanFacetQuery(values, operator);
    },
  },
  {
    key: SLO_ENABLED_FACET_KEY,
    label: "Enabled",
    icon: IconProp.Power,
    isMultiSelect: false,
    queryField: SLO_FACET_QUERY_FIELDS.enabled,
    options: [
      { value: SloEnabledFacetValue.Enabled, label: "Enabled" },
      { value: SloEnabledFacetValue.Disabled, label: "Disabled" },
    ],
    // The column is NOT NULL, so there is nothing for "is empty" to find.
    supportedOperators: ["is", "is_not"],
    toQueryValue: (
      values: Array<string>,
      operator: FilterOperator,
    ): unknown => {
      return buildBooleanFacetQuery(values, operator);
    },
  },
];

/*
 * How one SLO row reads in a list. Both flags take an SLO out of evaluation
 * and leave its last status column behind, so rendering that status would
 * claim a live measurement that is not happening. Archived outranks Disabled
 * because it is the more permanent state - an archived SLO may well be
 * disabled too, and "Archived" is the thing to know about it.
 */
export enum SloListStatusKind {
  Archived = "Archived",
  Disabled = "Disabled",
  Measured = "Measured",
}

export type GetSloListStatusKindFunction = (slo: {
  isArchived?: boolean | undefined;
  isEnabled?: boolean | undefined;
}) => SloListStatusKind;

export const getSloListStatusKind: GetSloListStatusKindFunction = (slo: {
  isArchived?: boolean | undefined;
  isEnabled?: boolean | undefined;
}): SloListStatusKind => {
  if (slo.isArchived === true) {
    return SloListStatusKind.Archived;
  }

  if (slo.isEnabled === false) {
    return SloListStatusKind.Disabled;
  }

  return SloListStatusKind.Measured;
};

export enum SloStatusSummaryTileKey {
  Healthy = "healthy",
  AtRisk = "at-risk",
  BudgetExhausted = "budget-exhausted",
  Waiting = "waiting",
  Misconfigured = "misconfigured",
  Paused = "paused",
  Disabled = "disabled",
}

export interface SloStatusSummaryTile {
  // Also the React key and the `data-testid` suffix.
  key: SloStatusSummaryTileKey;
  label: string;
  caption: string;
  /*
   * The slice of the live (non-archived) list this tile stands for. A status
   * tile counts that status among ENABLED SLOs only: a disabled SLO keeps its
   * last status, but the list shows it as Disabled, so it belongs to the
   * Disabled tile alone. `sloStatus: null` means any status. Together the
   * tiles partition every evaluated live SLO exactly once.
   */
  isEnabled: boolean;
  sloStatus: SloStatus | null;
  // Tailwind text class for the count while it is above zero.
  attentionClassName: string;
}

export const SLO_STATUS_SUMMARY_TILES: Array<SloStatusSummaryTile> = [
  {
    key: SloStatusSummaryTileKey.Healthy,
    label: "Healthy",
    caption: "Meeting target with error budget to spare.",
    isEnabled: true,
    sloStatus: SloStatus.Healthy,
    attentionClassName: "text-emerald-600",
  },
  {
    key: SloStatusSummaryTileKey.AtRisk,
    label: "At Risk",
    caption: "Error budget is below the at-risk threshold.",
    isEnabled: true,
    sloStatus: SloStatus.AtRisk,
    attentionClassName: "text-amber-600",
  },
  {
    key: SloStatusSummaryTileKey.BudgetExhausted,
    label: "Budget Exhausted",
    caption: "Error budget is fully spent. The target is breached.",
    isEnabled: true,
    sloStatus: SloStatus.BudgetExhausted,
    attentionClassName: "text-red-600",
  },
  /*
   * Set up right, and measured from its monitors' first check (#9354): a
   * status of its own, so it is counted apart from the SLOs that are set up
   * wrong, and its tile's click shows exactly those rows, in their pill.
   */
  {
    key: SloStatusSummaryTileKey.Waiting,
    label: "Waiting",
    caption: "Measured from its monitors' first check.",
    isEnabled: true,
    sloStatus: SloStatus.Waiting,
    attentionClassName: "text-gray-900",
  },
  {
    key: SloStatusSummaryTileKey.Misconfigured,
    label: "Misconfigured",
    caption: "Cannot be measured. Check its monitors and target.",
    isEnabled: true,
    sloStatus: SloStatus.Misconfigured,
    attentionClassName: "text-amber-600",
  },
  {
    key: SloStatusSummaryTileKey.Paused,
    label: "Paused",
    caption: "Every monitor it measures is disabled.",
    isEnabled: true,
    sloStatus: SloStatus.Paused,
    attentionClassName: "text-gray-900",
  },
  {
    key: SloStatusSummaryTileKey.Disabled,
    label: "Disabled",
    caption: "Turned off in Settings, so not evaluated.",
    isEnabled: false,
    sloStatus: null,
    attentionClassName: "text-gray-900",
  },
];

/*
 * Whether this browser last saw the project with a live SLO.
 *
 * While its counts load, the strip holds its place with skeleton tiles,
 * so the list under it does not jump when the numbers land. On a project
 * with no SLO - every new project - those skeletons flashed over the empty
 * list's one next step for the moment the counts took, and then vanished.
 * So the strip draws its skeletons only where it last showed tiles, and
 * otherwise nothing until the counts say there is something to count.
 * Remembered per project in the browser (RememberedChoice, which never
 * throws); a browser that keeps nothing simply never draws the skeletons.
 */
export const SLO_SUMMARY_HAD_SLOS_KEY_PREFIX: string =
  "oneuptime-slo-summary-had-slos:";

export const getSloSummaryHadSlosKey: (projectId: string) => string = (
  projectId: string,
): string => {
  return `${SLO_SUMMARY_HAD_SLOS_KEY_PREFIX}${projectId}`;
};

export const readProjectHadSlos: (projectId: string) => boolean = (
  projectId: string,
): boolean => {
  return RememberedChoice.read(getSloSummaryHadSlosKey(projectId)) === "1";
};

export const rememberProjectHasSlos: (
  projectId: string,
  hasSlos: boolean,
) => void = (projectId: string, hasSlos: boolean): void => {
  const key: string = getSloSummaryHadSlosKey(projectId);

  if (hasSlos) {
    RememberedChoice.remember(key, "1");
  } else {
    RememberedChoice.forget(key);
  }
};

/*
 * What the tile counts. Starts from the live list's own base query, so the
 * strip can never count an archived SLO the table below would not show.
 */
export type GetSloStatusSummaryTileQueryFunction = (
  tile: SloStatusSummaryTile,
) => Query<ServiceLevelObjective>;

export const getSloStatusSummaryTileQuery: GetSloStatusSummaryTileQueryFunction =
  (tile: SloStatusSummaryTile): Query<ServiceLevelObjective> => {
    const query: Query<ServiceLevelObjective> = {
      ...getSloListBaseQuery(),
      isEnabled: tile.isEnabled,
    };

    if (tile.sloStatus) {
      query.sloStatus = tile.sloStatus;
    }

    return query;
  };

/*
 * THE STRIP'S SEVEN NUMBERS IN ONE READ (#12442).
 *
 * Each tile asked a count of its own: seven counts of the project's live
 * SLOs with the same filters, asked again with every read of the list
 * below - every 5 s while SLOs changed. The strip asks one grouped count
 * instead, of the live SLOs by whether they are turned on and by status,
 * and works each tile's number out of the groups
 * (countSloStatusSummaryTiles), as its own count
 * (getSloStatusSummaryTileQuery) counted it.
 */
export const SLO_STATUS_SUMMARY_GROUP_BY: Array<"isEnabled" | "sloStatus"> = [
  "isEnabled",
  "sloStatus",
];

/*
 * How often the strip reads again while SLOs change: at most once in this
 * long, however many change (useLiveRefresh). The first change after a
 * quiet spell shows at once.
 */
export const SLO_STATUS_SUMMARY_MIN_INTERVAL_IN_MS: number = 30 * 1000;

// The SLOs the strip counts: the project's live ones. Each tile is a part of them.
export type GetSloStatusSummaryQueryFunction = (
  projectId: ObjectID,
) => Query<ServiceLevelObjective>;

export const getSloStatusSummaryQuery: GetSloStatusSummaryQueryFunction = (
  projectId: ObjectID,
): Query<ServiceLevelObjective> => {
  return {
    ...getSloListBaseQuery(),
    projectId: projectId,
  };
};

export type SloStatusSummaryCounts = Record<SloStatusSummaryTileKey, number>;

/*
 * Whether the SLOs of a group are the tile's, as the tile's own count reads
 * them: turned on or off as the tile says, and in its status - any status,
 * for Disabled.
 */
const isGroupOfTile: (
  tile: SloStatusSummaryTile,
  values: Record<string, CountByGroupValue>,
) => boolean = (
  tile: SloStatusSummaryTile,
  values: Record<string, CountByGroupValue>,
): boolean => {
  if (values["isEnabled"] !== tile.isEnabled) {
    return false;
  }

  return tile.sloStatus === null || values["sloStatus"] === tile.sloStatus;
};

/*
 * Each tile's number, out of the live SLOs counted by whether they are
 * turned on and by status (SLO_STATUS_SUMMARY_GROUP_BY). An SLO turned on
 * with no status yet, or one no tile names, is in none of them, as no
 * tile's count counted it.
 */
export type CountSloStatusSummaryTilesFunction = (
  groups: ReadonlyArray<CountByGroupRow>,
) => SloStatusSummaryCounts;

export const countSloStatusSummaryTiles: CountSloStatusSummaryTilesFunction = (
  groups: ReadonlyArray<CountByGroupRow>,
): SloStatusSummaryCounts => {
  const counts: SloStatusSummaryCounts = {} as SloStatusSummaryCounts;

  for (const tile of SLO_STATUS_SUMMARY_TILES) {
    counts[tile.key] = 0;

    for (const group of groups) {
      if (isGroupOfTile(tile, group.values)) {
        counts[tile.key] += group.count;
      }
    }
  }

  return counts;
};

/*
 * The chips that produce exactly the rows the tile counts. Both chips are
 * always named - the Disabled tile clears Status rather than leaving it be -
 * because a Status chip left over from an earlier click would otherwise narrow
 * "Disabled" down to a subset the tile never counted.
 */
export type GetSloStatusSummaryTileSelectionsFunction = (
  tile: SloStatusSummaryTile,
) => Array<FacetTileSelection>;

export const getSloStatusSummaryTileSelections: GetSloStatusSummaryTileSelectionsFunction =
  (tile: SloStatusSummaryTile): Array<FacetTileSelection> => {
    return [
      {
        facetKey: SLO_ENABLED_FACET_KEY,
        values: [
          tile.isEnabled
            ? SloEnabledFacetValue.Enabled
            : SloEnabledFacetValue.Disabled,
        ],
        operator: "is",
      },
      {
        facetKey: SLO_STATUS_FACET_KEY,
        values: tile.sloStatus ? [tile.sloStatus] : [],
        operator: "is",
      },
    ];
  };

/*
 * The statuses that mean a reliability target is in trouble: the error budget
 * is below the at-risk threshold, or spent. Misconfigured and Paused are a
 * setup problem, not a burning budget, and stay out. Home's SLOs at risk
 * counts the turned-on SLOs in these, and opens this list showing exactly
 * those (getSlosAtRiskSelections).
 */
export const SLO_STATUSES_AT_RISK: Array<SloStatus> = [
  SloStatus.AtRisk,
  SloStatus.BudgetExhausted,
];

/*
 * The chips that show the SLOs at risk, as the tiles' own chips do: Status on
 * both statuses, and Enabled on turned-on SLOs only - a turned-off SLO keeps
 * its last status, but the list shows it as Disabled and nothing counts it as
 * burning. Built fresh on every call so no caller can change another's.
 */
export type GetSlosAtRiskSelectionsFunction = () => Array<FacetTileSelection>;

export const getSlosAtRiskSelections: GetSlosAtRiskSelectionsFunction =
  (): Array<FacetTileSelection> => {
    return [
      {
        facetKey: SLO_ENABLED_FACET_KEY,
        values: [SloEnabledFacetValue.Enabled],
        operator: "is",
      },
      {
        facetKey: SLO_STATUS_FACET_KEY,
        values: [...SLO_STATUSES_AT_RISK],
        operator: "is",
      },
    ];
  };

/*
 * Is the bar already showing exactly what this tile describes? Drives both the
 * tile's pressed state and its toggle-off, so a tile that looks lit is always
 * the one a second click turns off.
 */
export type IsSloStatusSummaryTileAppliedFunction = (
  tile: SloStatusSummaryTile,
  facetSelections: FacetSelectionMap,
  facetOperators: FacetOperatorMap,
) => boolean;

export const isSloStatusSummaryTileApplied: IsSloStatusSummaryTileAppliedFunction =
  (
    tile: SloStatusSummaryTile,
    facetSelections: FacetSelectionMap,
    facetOperators: FacetOperatorMap,
  ): boolean => {
    return getSloStatusSummaryTileSelections(tile).every(
      (selection: FacetTileSelection): boolean => {
        return isFacetTileSelectionApplied(
          selection,
          facetSelections,
          facetOperators,
        );
      },
    );
  };

export interface ApplySloStatusSummaryTileOptions {
  tile: SloStatusSummaryTile;
  facetSelections: FacetSelectionMap;
  facetOperators: FacetOperatorMap;
  setFacetSelection: (
    facetKey: string,
    values: Array<string>,
    operator?: FilterOperator,
  ) => void;
}

export type ApplySloStatusSummaryTileFunction = (
  options: ApplySloStatusSummaryTileOptions,
) => void;

/*
 * Move the bar to what a tile describes - or, when it is already there, back
 * out of it by clearing the chips the tile set. Owner and Labels chips are
 * left alone: chips layer, so drilling into a status must not throw away the
 * owner the user had already picked.
 *
 * Safe to call setFacetSelection twice in a row: the hook applies each change
 * as a functional state update.
 */
export const applySloStatusSummaryTile: ApplySloStatusSummaryTileFunction = (
  options: ApplySloStatusSummaryTileOptions,
): void => {
  const selections: Array<FacetTileSelection> =
    getSloStatusSummaryTileSelections(options.tile);

  const isApplied: boolean = isSloStatusSummaryTileApplied(
    options.tile,
    options.facetSelections,
    options.facetOperators,
  );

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
};

/*
 * The dot beside a tile's caption: the same colour the rows' status pills
 * wear, so the strip and the table read as one thing.
 */
export type GetSloStatusSummaryTileColorFunction = (
  tile: SloStatusSummaryTile,
) => Color;

export const getSloStatusSummaryTileColor: GetSloStatusSummaryTileColorFunction =
  (tile: SloStatusSummaryTile): Color => {
    return tile.sloStatus ? getSloStatusColor(tile.sloStatus) : Gray500;
  };
