import { HomeCounts } from "./HomeOverviewData";
import { getHomeListRoute } from "./HomeListRoute";
import { HomeOwnerFacets } from "./HomeOwnerFilter";
import AppLink from "../AppLink/AppLink";
import { getSlosAtRiskQueryParams } from "../Slo/SloListFacetRoute";
import PageMap from "../../Utils/PageMap";
import { ProjectProductsState } from "../../Utils/ProjectProducts/ProjectProductsStore";
import useProjectProducts from "../../Utils/ProjectProducts/UseProjectProducts";
import ProductKey from "Common/Types/Product/ProductKey";
import { getUnlistedProducts } from "Common/Types/Product/ProjectProducts";
import Dictionary from "Common/Types/Dictionary";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * The numbers of Home's status strip, beside the sentence that says how
 * things are (ProjectHealthCard): what is open right now, one cell per kind,
 * each opening the list it counts - in its own product, with that product's
 * side menu, filters and actions (Alerts > Active Alerts for active alerts).
 * Home is one page and keeps no lists of its own. SLOs have no list of the
 * ones at risk, so that cell opens the SLOs list with its Status and Enabled
 * chips set to them (linkQuery).
 *
 * A number and its name, and nothing else (#16257): a number above zero has
 * the colour of what it counts, and a zero is grey. It is good news, and
 * must not compete with the number that is not.
 *
 * The counts come in from Home's one parallel batch (HomeOverviewData), which
 * also feeds the headline and the attention list, so the strip makes no
 * request of its own.
 *
 * A cell of a product switched off on the server (#6815) is left out, and
 * the others share the row: a server with Monitoring and status pages shows
 * incidents, monitors and maintenance, not alerts or SLOs.
 *
 * While Home is filtered by owner (#12701), a cell opens its list with the
 * list's Owner chip set to the same people and teams, so the list shows what
 * the cell counted - except a cell that says nothing is set up, which opens
 * the whole list to create the first one.
 */

export interface ComponentProps {
  // Null while the first load is in flight.
  counts: HomeCounts | null;
  isLoading: boolean;
  // Home's owner filter, for the lists the cells open (#12701).
  ownerFacets?: HomeOwnerFacets | null | undefined;
}

/*
 * A cell about something the project has not set up yet. "0 not operational"
 * over no monitors reads as though monitors were watching and found nothing
 * wrong, which is exactly the wrong impression to give someone who has not
 * created one. Such a cell says so instead, and opens the place to fix it.
 */
interface NotSetUpState {
  isNotSetUp: boolean;
  label: string;
  pageMap: PageMap;
}

export enum StatTileTone {
  Attention = "attention",
  Warning = "warning",
  AllClear = "all-clear",
  NotSetUp = "not-set-up",
}

export interface StatTile {
  key: string;
  label: string;
  count: number;
  tone: StatTileTone;
  // In place of the number and its name, while there is nothing to count.
  notSetUpLabel?: string | undefined;
  // Where the cell opens.
  pageMap: PageMap;
  /*
   * That list's own filters, in its address, when it holds more than the
   * cell counts: the SLOs list showing only the SLOs at risk. None: the
   * whole list.
   */
  linkQuery?: Dictionary<string> | undefined;
}

interface StatTileDefinition {
  key: string;
  label: string;
  pageMap: PageMap;
  /*
   * The list's filters while the count is above zero, so it shows exactly
   * what the cell counts. At zero, or before anything is set up, the cell
   * opens the whole list, where there is something to see.
   */
  attentionLinkQuery?: (() => Dictionary<string>) | undefined;
  count: (counts: HomeCounts) => number;
  // The colour of a count above zero.
  attentionTone: StatTileTone;
  // The product the cell counts: left out while it is off on the server.
  product: ProductKey;
  notSetUp?: ((counts: HomeCounts) => NotSetUpState) | undefined;
}

// The copy the cells show, exported so tests read the same strings.
export const NO_MONITORS_YET_LABEL: string = "No monitors yet";
export const NO_SLOS_YET_LABEL: string = "No SLOs yet";

const STAT_TILE_DEFINITIONS: Array<StatTileDefinition> = [
  {
    key: "active-incidents",
    label: "Active incidents",
    pageMap: PageMap.UNRESOLVED_INCIDENTS,
    count: (counts: HomeCounts): number => {
      return counts.activeIncidents;
    },
    attentionTone: StatTileTone.Attention,
    product: ProductKey.Incidents,
  },
  {
    key: "active-alerts",
    label: "Active alerts",
    pageMap: PageMap.UNRESOLVED_ALERTS,
    count: (counts: HomeCounts): number => {
      return counts.activeAlerts;
    },
    attentionTone: StatTileTone.Attention,
    product: ProductKey.Alerts,
  },
  {
    key: "not-operational-monitors",
    label: "Not operational monitors",
    pageMap: PageMap.MONITORS_INOPERATIONAL,
    count: (counts: HomeCounts): number => {
      return counts.notOperationalMonitors;
    },
    attentionTone: StatTileTone.Attention,
    product: ProductKey.Monitors,
    /*
     * The Monitors list, not the create form: its empty state offers the
     * Create Monitor button behind the same permission gate as its header,
     * while the form would open for someone who cannot submit it.
     */
    notSetUp: (counts: HomeCounts): NotSetUpState => {
      return {
        isNotSetUp: counts.totalMonitors === 0,
        label: NO_MONITORS_YET_LABEL,
        pageMap: PageMap.MONITORS,
      };
    },
  },
  {
    key: "ongoing-maintenance",
    label: "Ongoing maintenance",
    pageMap: PageMap.ONGOING_SCHEDULED_MAINTENANCE_EVENTS,
    count: (counts: HomeCounts): number => {
      return counts.ongoingMaintenance;
    },
    attentionTone: StatTileTone.Warning,
    product: ProductKey.ScheduledMaintenance,
  },
  {
    key: "slos-needing-attention",
    label: "SLOs at risk",
    pageMap: PageMap.SLOS,
    attentionLinkQuery: getSlosAtRiskQueryParams,
    count: (counts: HomeCounts): number => {
      return counts.slosNeedingAttention;
    },
    attentionTone: StatTileTone.Warning,
    product: ProductKey.Slos,
    notSetUp: (counts: HomeCounts): NotSetUpState => {
      return {
        isNotSetUp: counts.totalSlos === 0,
        label: NO_SLOS_YET_LABEL,
        pageMap: PageMap.SLOS,
      };
    },
  },
];

// The keys of the cells, in the order they are drawn.
export const STAT_TILE_KEYS: Array<string> = STAT_TILE_DEFINITIONS.map(
  (definition: StatTileDefinition): string => {
    return definition.key;
  },
);

/*
 * The keys of the cells a server shows: every cell but those of products
 * switched off on it (#6815).
 */
export const getStatTileKeysOnServer: (
  offProducts: ReadonlyArray<ProductKey>,
) => Array<string> = (
  offProducts: ReadonlyArray<ProductKey>,
): Array<string> => {
  return STAT_TILE_DEFINITIONS.filter(
    (definition: StatTileDefinition): boolean => {
      return !offProducts.includes(definition.product);
    },
  ).map((definition: StatTileDefinition): string => {
    return definition.key;
  });
};

/*
 * The columns, for as many cells as are shown: two on a phone, one row of
 * them from a tablet up, and from xl up each as wide as its words need, so
 * the sentence beside them gets the rest of the row.
 */
const COLUMNS_CLASS_NAME: Record<number, string> = {
  1: "md:grid-cols-1 xl:grid-cols-[repeat(1,7.5rem)]",
  2: "md:grid-cols-2 xl:grid-cols-[repeat(2,7.5rem)]",
  3: "md:grid-cols-3 xl:grid-cols-[repeat(3,7.5rem)]",
  4: "md:grid-cols-4 xl:grid-cols-[repeat(4,7.5rem)]",
  5: "md:grid-cols-5 xl:grid-cols-[repeat(5,7.5rem)]",
};

// What each cell says for these counts. Pure, for the tests.
export const getStatTiles: (counts: HomeCounts) => Array<StatTile> = (
  counts: HomeCounts,
): Array<StatTile> => {
  return STAT_TILE_DEFINITIONS.map(
    (definition: StatTileDefinition): StatTile => {
      const count: number = Math.max(0, definition.count(counts) || 0);
      const notSetUp: NotSetUpState | undefined = definition.notSetUp?.(counts);

      if (notSetUp?.isNotSetUp) {
        return {
          key: definition.key,
          label: definition.label,
          count: count,
          tone: StatTileTone.NotSetUp,
          notSetUpLabel: notSetUp.label,
          pageMap: notSetUp.pageMap,
        };
      }

      if (count > 0) {
        return {
          key: definition.key,
          label: definition.label,
          count: count,
          tone: definition.attentionTone,
          pageMap: definition.pageMap,
          linkQuery: definition.attentionLinkQuery?.(),
        };
      }

      return {
        key: definition.key,
        label: definition.label,
        count: count,
        tone: StatTileTone.AllClear,
        pageMap: definition.pageMap,
      };
    },
  );
};

const COUNT_CLASS_NAME: Record<StatTileTone, string> = {
  [StatTileTone.Attention]: "text-red-600",
  [StatTileTone.Warning]: "text-amber-700",
  [StatTileTone.AllClear]: "text-gray-500",
  [StatTileTone.NotSetUp]: "text-gray-500",
};

const LABEL_CLASS_NAME: Record<StatTileTone, string> = {
  [StatTileTone.Attention]: "text-gray-900",
  [StatTileTone.Warning]: "text-gray-900",
  [StatTileTone.AllClear]: "text-gray-500",
  [StatTileTone.NotSetUp]: "text-gray-600",
};

/*
 * The cells sit on a 1px grey grid: the container is grey and every cell is
 * white, so the hairlines between them line up at every width. From a tablet
 * up each starts at its top, so the numbers of a row stay on one line however
 * many lines a name takes: three, in German.
 */
const CELL_CLASS_NAME: string =
  "flex min-h-11 min-w-0 items-center bg-white px-4 py-2.5 md:items-start md:px-3";

/*
 * On a phone, a line: the number, then its name. From a tablet up the name
 * is under the number.
 */
const CELL_CONTENT_CLASS_NAME: string =
  "grid w-full min-w-0 grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-2 md:grid-cols-[minmax(0,1fr)_auto]";

const CELL_LABEL_CLASS_NAME: string =
  "min-w-0 break-words text-xs font-medium leading-4 md:order-last md:col-span-2 md:mt-0.5";

const OverviewStats: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const products: ProjectProductsState = useProjectProducts();
  const shownKeys: Array<string> = getStatTileKeysOnServer(
    getUnlistedProducts({
      hidden: products.answer.hidden,
      offOnServer: products.answer.offOnServer,
    }),
  );
  const definitions: Array<StatTileDefinition> = STAT_TILE_DEFINITIONS.filter(
    (definition: StatTileDefinition): boolean => {
      return shownKeys.includes(definition.key);
    },
  );

  if (definitions.length === 0) {
    return <></>;
  }

  const tiles: Array<StatTile> | null = props.counts
    ? getStatTiles(props.counts)
    : null;

  return (
    <div
      data-testid="home-overview-stats"
      className={`grid grid-cols-2 gap-px border-t border-gray-200 bg-gray-200 xl:flex-none xl:border-t-0 xl:border-s ${
        COLUMNS_CLASS_NAME[definitions.length] || ""
      }`}
    >
      {definitions.map(
        (definition: StatTileDefinition, index: number): ReactElement => {
          const tile: StatTile | null = tiles
            ? tiles.find((each: StatTile): boolean => {
                return each.key === definition.key;
              }) || null
            : null;

          /*
           * Two to a row on a phone: an odd last one then spans its row, so
           * no empty grey slot is left beside it.
           */
          const spanClassName: string =
            index === definitions.length - 1 && definitions.length % 2 === 1
              ? "col-span-2 md:col-span-1"
              : "";

          if (props.isLoading || !tile) {
            return (
              <div
                key={definition.key}
                data-testid={`home-stat-${definition.key}-loading`}
                className={`${CELL_CLASS_NAME} ${spanClassName}`}
              >
                <div className={CELL_CONTENT_CLASS_NAME}>
                  <div className="h-6 w-6 motion-safe:animate-pulse rounded bg-gray-100"></div>
                  <div className={`${CELL_LABEL_CLASS_NAME} text-gray-500`}>
                    {translator.translateText(definition.label)}
                  </div>
                </div>
              </div>
            );
          }

          return (
            <AppLink
              key={tile.key}
              to={getHomeListRoute(
                tile.pageMap,
                tile.linkQuery,
                tile.tone === StatTileTone.NotSetUp ? null : props.ownerFacets,
              )}
              className={`group ${CELL_CLASS_NAME} transition-colors duration-150 ease-out hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-indigo-500 ${spanClassName}`}
            >
              <div
                data-testid={`home-stat-${tile.key}-tile`}
                data-tone={tile.tone}
                className={`${CELL_CONTENT_CLASS_NAME} ou-animate-fade-in`}
              >
                {tile.notSetUpLabel ? (
                  <div
                    data-testid={`home-stat-${tile.key}-status`}
                    className={`col-span-2 flex min-w-0 items-center gap-1.5 text-xs font-medium leading-4 md:col-span-1 ${LABEL_CLASS_NAME[tile.tone]}`}
                  >
                    <Icon icon={IconProp.Add} className="h-4 w-4 flex-none" />
                    <span className="min-w-0 break-words">
                      {translator.translateText(tile.notSetUpLabel)}
                    </span>
                  </div>
                ) : (
                  <>
                    <div
                      data-testid={`home-stat-${tile.key}`}
                      className={`text-xl font-semibold leading-6 tabular-nums ${COUNT_CLASS_NAME[tile.tone]}`}
                    >
                      {translator.formatNumber(tile.count)}
                    </div>
                    <div
                      data-testid={`home-stat-${tile.key}-label`}
                      className={`${CELL_LABEL_CLASS_NAME} ${LABEL_CLASS_NAME[tile.tone]}`}
                    >
                      {translator.translateText(tile.label)}
                    </div>
                  </>
                )}
                <Icon
                  icon={IconProp.ChevronRight}
                  className="h-3.5 w-3.5 text-gray-400 transition-transform duration-150 ease-out motion-reduce:transition-none group-hover:translate-x-0.5 [&:dir(rtl)]:group-hover:-translate-x-0.5"
                />
              </div>
            </AppLink>
          );
        },
      )}
    </div>
  );
};

export default OverviewStats;
