import {
  countSloStatusSummaryTiles,
  getSloStatusSummaryQuery,
  getSloStatusSummaryTileColor,
  isSloStatusSummaryTileApplied,
  readProjectHadSlos,
  rememberProjectHasSlos,
  SLO_STATUS_SUMMARY_GROUP_BY,
  SLO_STATUS_SUMMARY_MIN_INTERVAL_IN_MS,
  SLO_STATUS_SUMMARY_TILES,
  SloStatusSummaryTile,
  SloStatusSummaryTileKey,
} from "./SloStatusSummaryTiles";
import {
  FacetOperatorMap,
  FacetSelectionMap,
} from "../ResourceOwners/FacetTileSelection";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import { CountByGroupResult } from "Common/Types/Database/CountByGroup";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import ObjectID from "Common/Types/ObjectID";
import InfoCard from "Common/UI/Components/InfoCard/InfoCard";
import { REFRESH_SIDEBAR_COUNT_EVENT } from "Common/UI/Components/SideMenu/SideMenuCountRefresh";
import GlobalEvents from "Common/UI/Utils/GlobalEvents";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import {
  translatableTerm,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useLiveRefresh from "Common/UI/Utils/UseLiveRefresh";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { formatReaderNumber } from "Common/Types/DateLanguage";

export interface ComponentProps {
  projectId: ObjectID;
  /*
   * The table's live facet selections and operators. A tile is "pressed"
   * exactly when the bar is showing what it describes, so the strip and the
   * chips can never disagree about which rows are on screen.
   */
  facetSelections: FacetSelectionMap;
  facetOperators: FacetOperatorMap;
  /*
   * Fired with the tile the user activated. The page owns the chips, so it is
   * the page that applies (or toggles off) the selection the tile carries.
   */
  onTileClick?: ((tile: SloStatusSummaryTile) => void) | undefined;
  /*
   * Changing this recounts: the page's own refresh. As SLOs change the strip
   * reads again on its own, at most every 30 s, and at once for a change
   * made from the list - not with the table's reads (#12442).
   */
  refreshToken?: string | undefined;
}

type SloStatusSummaryCounts = Partial<Record<SloStatusSummaryTileKey, number>>;

/*
 * Every live SLO is counted by exactly one tile (the tiles share the list's
 * status precedence), so the tiles add up to the live SLOs.
 */
export function hasAnySlo(counts: SloStatusSummaryCounts): boolean {
  return Object.values(counts).some((count: number | undefined): boolean => {
    return (count || 0) > 0;
  });
}

/**
 * A row of counts above the SLO list: how many live SLOs are Healthy, At Risk,
 * Budget Exhausted, Waiting, Misconfigured, Paused and Disabled. Clicking a tile filters
 * the list to exactly the SLOs it counted, and clicking it again clears that.
 *
 * Archived SLOs are never counted, matching the list below them.
 *
 * Its seven numbers are one grouped count of the live SLOs, by whether they
 * are turned on and by status (#12442). It reads again on a cadence of its
 * own as SLOs change, and at once for a change made from the list - not
 * with every read of the table below, whose pages, sorts and searches change
 * none of its numbers.
 */
const SloStatusSummaryCards: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [counts, setCounts] = useState<SloStatusSummaryCounts | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [hasError, setHasError] = useState<boolean>(false);
  const projectIdString: string = props.projectId.toString();

  /*
   * Whether this browser last saw the project with a live SLO: only then do
   * skeletons hold the strip's place while it counts (readProjectHadSlos).
   */
  const hadSlosBefore: boolean = useMemo((): boolean => {
    return readProjectHadSlos(projectIdString);
  }, [projectIdString]);

  /*
   * Recounts can overlap - a refresh landing while the previous count is still
   * in flight. Only the newest request may write, or a slow earlier response
   * would overwrite fresher numbers with older ones.
   */
  const latestRequestIdRef: React.MutableRefObject<number> = useRef<number>(0);

  const fetchCounts: PromiseVoidFunction = async (): Promise<void> => {
    latestRequestIdRef.current = latestRequestIdRef.current + 1;
    const requestId: number = latestRequestIdRef.current;

    try {
      /*
       * Every tile's SLOs in one read, counted by whether they are turned
       * on and by status, and each tile's number worked out of the groups
       * as its own count counted it (countSloStatusSummaryTiles). A list
       * of SLOs summed here would silently truncate at the page-size cap.
       */
      const groups: CountByGroupResult =
        await ModelAPI.countByGroup<ServiceLevelObjective>({
          modelType: ServiceLevelObjective,
          query: getSloStatusSummaryQuery(props.projectId),
          groupBy: SLO_STATUS_SUMMARY_GROUP_BY,
        });

      if (requestId !== latestRequestIdRef.current) {
        return;
      }

      const nextCounts: SloStatusSummaryCounts = countSloStatusSummaryTiles(
        groups.groups,
      );

      setCounts(nextCounts);
      setHasError(false);
      rememberProjectHasSlos(projectIdString, hasAnySlo(nextCounts));
    } catch {
      if (requestId !== latestRequestIdRef.current) {
        return;
      }

      /*
       * The strip is supplementary - hide it instead of breaking the page, and
       * rather than leave numbers on screen that are known to be stale.
       */
      setHasError(true);
    }

    setIsLoading(false);
  };

  useEffect(() => {
    fetchCounts().catch(() => {
      // handled in fetchCounts.
    });
    /*
     * Keyed on the string VALUE of the project id, not the ObjectID instance:
     * a caller that rebuilds the id every render must not re-fire the counts.
     */
  }, [props.projectId.toString(), props.refreshToken]);

  /*
   * SLOs that change - the worker's evaluations above all - read the strip
   * again: at once after a quiet spell, then at most once every
   * SLO_STATUS_SUMMARY_MIN_INTERVAL_IN_MS however many change, and not
   * while the tab is hidden (useLiveRefresh). It read again with every
   * read of the table below: every 5 s while SLOs changed, and on every
   * page, sort and search (#12442). The server announces an SLO's changes,
   * not its creation or deletion: those are made from the list (below).
   */
  useLiveRefresh({
    modelTypes: [ServiceLevelObjective],
    isEnabled: true,
    getTenantId: (): ObjectID => {
      return props.projectId;
    },
    refresh: fetchCounts,
    minIntervalInMs: SLO_STATUS_SUMMARY_MIN_INTERVAL_IN_MS,
  });

  // The read of the moment, for a change the page tells of (below).
  const fetchCountsRef: React.MutableRefObject<PromiseVoidFunction> =
    useRef<PromiseVoidFunction>(fetchCounts);
  fetchCountsRef.current = fetchCounts;

  /*
   * A change made from the list - the end of a bulk run (an archive, say),
   * a row's Enable, Disable or Archive, a create, the list's Refresh - asks
   * every count beside the list to count again (SideMenuCountRefresh). The
   * strip is one, and reads at once: the person who made the change sees
   * it counted, as they did when the strip read again with the table.
   */
  useEffect(() => {
    const onRecount: () => void = (): void => {
      fetchCountsRef.current().catch(() => {
        // handled in fetchCounts.
      });
    };

    GlobalEvents.addEventListener(REFRESH_SIDEBAR_COUNT_EVENT, onRecount);

    return () => {
      GlobalEvents.removeEventListener(REFRESH_SIDEBAR_COUNT_EVENT, onRecount);
    };
  }, []);

  if (hasError) {
    return <></>;
  }

  /*
   * A project without a live SLO has nothing to count. A row of zeros - Budget
   * Exhausted, Misconfigured, Paused, each with what it means - sat above
   * the empty list's one next step (Create SLO) before there was anything
   * to be healthy or not. The strip shows once there is an SLO.
   */
  if (counts && !hasAnySlo(counts)) {
    return <></>;
  }

  /*
   * Until the first counts land, skeletons hold the strip's place only where
   * this browser last saw an SLO. On a project it never saw with one - a new
   * project - they flashed grey boxes over the empty list and vanished.
   */
  if (!counts && !hadSlosBefore) {
    return <></>;
  }

  return (
    <div
      data-testid="slo-status-summary-cards"
      role="group"
      aria-label={translator.translateTemplate("SLO status summary")}
      /*
       * Seven tiles: one row on a wide screen, rows of four and three
       * beside the side menu, and two at a time on a phone.
       */
      className="mb-5 grid grid-cols-2 gap-4 md:grid-cols-4 2xl:grid-cols-7"
    >
      {SLO_STATUS_SUMMARY_TILES.map((tile: SloStatusSummaryTile) => {
        const count: number = counts?.[tile.key] || 0;
        const isSelected: boolean = isSloStatusSummaryTileApplied(
          tile,
          props.facetSelections,
          props.facetOperators,
        );

        return (
          <InfoCard
            key={tile.key}
            title={tile.label}
            /*
             * The tiles stay inert until the counts land: clicking a skeleton
             * would filter the list to a number nobody has read yet.
             */
            onClick={
              props.onTileClick && !isLoading
                ? () => {
                    props.onTileClick?.(tile);
                  }
                : undefined
            }
            isSelected={isSelected}
            /*
             * Says what the tile contributes, not that the list equals it: the
             * Owner and Labels chips still layer on top.
             */
            ariaLabel={translator.translateTemplate(
              isSelected
                ? "{{status}}: {{count}}. Filtering the SLO list below - activate to remove this filter."
                : "{{status}}: {{count}}. Activate to filter the SLO list below to these SLOs.",
              {
                status: translatableTerm(tile.label),
                count: translator.formatNumber(count),
              },
            )}
            value={
              isLoading ? (
                <div className="mt-1 space-y-2">
                  <div className="h-7 w-10 animate-pulse rounded bg-gray-100"></div>
                  <div className="h-3 w-24 animate-pulse rounded bg-gray-100"></div>
                </div>
              ) : (
                <div className="mt-1">
                  <div
                    data-testid={`slo-status-count-${tile.key}`}
                    className={`text-2xl font-semibold tabular-nums ${
                      count > 0 ? tile.attentionClassName : "text-gray-500"
                    }`}
                  >
                    {formatReaderNumber(count)}
                  </div>
                  <div className="mt-2 flex items-start gap-1.5 text-xs leading-5 text-gray-500">
                    <span
                      aria-hidden="true"
                      className="mt-1.5 inline-block h-2 w-2 flex-shrink-0 rounded-full"
                      style={{
                        backgroundColor:
                          getSloStatusSummaryTileColor(tile).toString(),
                      }}
                    ></span>
                    <span>{translator.translateText(tile.caption)}</span>
                  </div>
                </div>
              )
            }
          />
        );
      })}
    </div>
  );
};

export default SloStatusSummaryCards;
