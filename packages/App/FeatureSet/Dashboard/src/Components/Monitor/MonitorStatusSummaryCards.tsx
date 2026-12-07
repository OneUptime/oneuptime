import {
  countMonitorStatusSummaryTiles,
  getMonitorStatusSummaryQuery,
  getMonitorStatusSummaryTileSelections,
  getUnknownMonitorStatusIds,
  isMonitorStatusSummaryTileApplied,
  MONITOR_STATUS_SUMMARY_GROUP_BY,
  MONITOR_STATUS_SUMMARY_MIN_INTERVAL_IN_MS,
  MONITOR_STATUS_SUMMARY_TILES,
  MonitorStatusBuckets,
  MonitorStatusSummaryTile,
  MonitorStatusSummaryTileKey,
  partitionMonitorStatusIds,
  readProjectHadMonitors,
  rememberProjectHasMonitors,
} from "./MonitorStatusSummaryTiles";
import {
  FacetOperatorMap,
  FacetSelectionMap,
} from "../ResourceOwners/FacetTileSelection";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import Query from "Common/Types/BaseDatabase/Query";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { CountByGroupResult } from "Common/Types/Database/CountByGroup";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import ObjectID from "Common/Types/ObjectID";
import InfoCard from "Common/UI/Components/InfoCard/InfoCard";
import { REFRESH_SIDEBAR_COUNT_EVENT } from "Common/UI/Components/SideMenu/SideMenuCountRefresh";
import GlobalEvents from "Common/UI/Utils/GlobalEvents";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ModelListCache from "Common/UI/Utils/ModelListCache";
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

export interface ComponentProps {
  projectId: ObjectID;
  baseQuery: Query<Monitor>;
  facetSelections: FacetSelectionMap;
  facetOperators: FacetOperatorMap;
  onTileClick?:
    | ((
        tile: MonitorStatusSummaryTile,
        statusBuckets: MonitorStatusBuckets,
      ) => void)
    | undefined;
  refreshToken?: string | undefined;
}

type MonitorStatusSummaryCounts = Partial<
  Record<MonitorStatusSummaryTileKey, number>
>;

export function hasAnyMonitor(counts: MonitorStatusSummaryCounts): boolean {
  return Object.values(counts).some((count: number | undefined): boolean => {
    return (count || 0) > 0;
  });
}

const EMPTY_STATUS_BUCKETS: MonitorStatusBuckets = {
  operational: [],
  degraded: [],
  offline: [],
};

/**
 * Compact clickable status summary strip above MonitorTable: Operational,
 * Degraded, Offline, and Paused. Matches SloStatusSummaryCards visually and
 * drives the table's facet bar so clicking a tile filters the table and
 * clicking again clears that filter.
 *
 * Its four numbers are one grouped count of the monitors, by status and by
 * whether monitoring is off, with the project's statuses from
 * ModelListCache (#12436). It reads again on a cadence of its own as
 * monitors change, and at once for a change made from the list - not with
 * every read of the table below, whose pages, sorts and searches change
 * none of its numbers.
 */
const MonitorStatusSummaryCards: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [counts, setCounts] = useState<MonitorStatusSummaryCounts | null>(null);
  const [statusBuckets, setStatusBuckets] =
    useState<MonitorStatusBuckets>(EMPTY_STATUS_BUCKETS);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [hasError, setHasError] = useState<boolean>(false);
  const projectIdString: string = props.projectId.toString();

  const hadMonitorsBefore: boolean = useMemo((): boolean => {
    return readProjectHadMonitors(projectIdString);
  }, [projectIdString]);

  const latestRequestIdRef: React.MutableRefObject<number> = useRef<number>(0);

  // Statuses read again for, once each: see readStatusesFor.
  const statusIdsReadAgainForRef: React.MutableRefObject<Set<string>> = useRef<
    Set<string>
  >(new Set());

  const baseQueryKey: string = JSON.stringify(props.baseQuery || {});

  /*
   * The project's statuses - which tile each one's monitors count in - from
   * ModelListCache, read once a minute at most. `isFresh` reads them again
   * past it.
   */
  const readStatuses: (
    isFresh: boolean,
  ) => Promise<Array<MonitorStatus>> = async (
    isFresh: boolean,
  ): Promise<Array<MonitorStatus>> => {
    if (isFresh) {
      ModelListCache.invalidate(MonitorStatus);
    }

    const result: ListResult<MonitorStatus> =
      await ModelListCache.getList<MonitorStatus>({
        modelType: MonitorStatus,
        query: {
          projectId: props.projectId,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        select: {
          _id: true,
          isOperationalState: true,
          isOfflineState: true,
        },
        sort: {
          priority: SortOrder.Ascending,
        },
        projectId: props.projectId,
      });

    return result.data || [];
  };

  /*
   * The statuses the groups are counted by. A status the cached ones do not
   * hold - made since they were read, with monitors in it already - reads
   * them again, once for each such status, so its monitors are counted.
   */
  const readStatusesFor: (
    groups: CountByGroupResult,
    cachedStatuses: Array<MonitorStatus>,
  ) => Promise<Array<MonitorStatus>> = async (
    groups: CountByGroupResult,
    cachedStatuses: Array<MonitorStatus>,
  ): Promise<Array<MonitorStatus>> => {
    const notReadAgainYet: Array<string> = getUnknownMonitorStatusIds({
      groups: groups.groups,
      statuses: cachedStatuses,
    })
      .map((statusId: string): string => {
        return `${projectIdString}|${statusId}`;
      })
      .filter((key: string): boolean => {
        return !statusIdsReadAgainForRef.current.has(key);
      });

    if (notReadAgainYet.length === 0) {
      return cachedStatuses;
    }

    for (const key of notReadAgainYet) {
      statusIdsReadAgainForRef.current.add(key);
    }

    return await readStatuses(true);
  };

  const fetchSummary: PromiseVoidFunction = async (): Promise<void> => {
    latestRequestIdRef.current = latestRequestIdRef.current + 1;
    const requestId: number = latestRequestIdRef.current;

    try {
      const [groups, cachedStatuses]: [
        CountByGroupResult,
        Array<MonitorStatus>,
      ] = await Promise.all([
        // Every tile's monitors, in one read (#12436).
        ModelAPI.countByGroup<Monitor>({
          modelType: Monitor,
          query: getMonitorStatusSummaryQuery({
            baseQuery: props.baseQuery,
            projectId: props.projectId,
          }),
          groupBy: MONITOR_STATUS_SUMMARY_GROUP_BY,
        }),
        readStatuses(false),
      ]);

      const statuses: Array<MonitorStatus> = await readStatusesFor(
        groups,
        cachedStatuses,
      );

      if (requestId !== latestRequestIdRef.current) {
        return;
      }

      const nextCounts: MonitorStatusSummaryCounts =
        countMonitorStatusSummaryTiles({
          groups: groups.groups,
          statuses: statuses,
        });

      setStatusBuckets(partitionMonitorStatusIds(statuses));
      setCounts(nextCounts);
      setHasError(false);
      rememberProjectHasMonitors(projectIdString, hasAnyMonitor(nextCounts));
    } catch {
      if (requestId !== latestRequestIdRef.current) {
        return;
      }

      setHasError(true);
    }

    setIsLoading(false);
  };

  useEffect(() => {
    fetchSummary().catch(() => {
      // handled in fetchSummary.
    });
  }, [projectIdString, baseQueryKey, props.refreshToken]);

  /*
   * Monitors that change read the strip again: at once after a quiet spell,
   * then at most once every MONITOR_STATUS_SUMMARY_MIN_INTERVAL_IN_MS
   * however many change, and not while the tab is hidden (useLiveRefresh).
   * It read again with every read of the table below: every 5 s while
   * monitors changed, and on every page, sort and search (#12436).
   */
  useLiveRefresh({
    modelTypes: [Monitor],
    isEnabled: true,
    getTenantId: (): ObjectID => {
      return props.projectId;
    },
    refresh: fetchSummary,
    minIntervalInMs: MONITOR_STATUS_SUMMARY_MIN_INTERVAL_IN_MS,
  });

  // The read of the moment, for a change the page tells of (below).
  const fetchSummaryRef: React.MutableRefObject<PromiseVoidFunction> =
    useRef<PromiseVoidFunction>(fetchSummary);
  fetchSummaryRef.current = fetchSummary;

  /*
   * A change made from the list - the end of a bulk run, a row's Delete or
   * row action, a create, the list's Refresh - asks every count beside the
   * list to count again (SideMenuCountRefresh). The strip is one, and reads
   * at once: the person who made the change sees it counted, as they did
   * when the strip read again with the table.
   */
  useEffect(() => {
    const onRecount: () => void = (): void => {
      fetchSummaryRef.current().catch(() => {
        // handled in fetchSummary.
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
   * Never show a row of zeros on a project with no monitors: empty projects
   * should see only the empty state and Create Monitor CTA.
   */
  if (counts && !hasAnyMonitor(counts)) {
    return <></>;
  }

  if (!counts && !hadMonitorsBefore) {
    return <></>;
  }

  return (
    <div
      data-testid="monitor-status-summary-cards"
      role="group"
      aria-label={translator.translateTemplate("Monitor status summary")}
      className="mb-5 grid grid-cols-2 gap-4 lg:grid-cols-4"
    >
      {MONITOR_STATUS_SUMMARY_TILES.map((tile: MonitorStatusSummaryTile) => {
        const count: number = counts?.[tile.key] || 0;
        const isSelected: boolean = isMonitorStatusSummaryTileApplied({
          tile: tile,
          statusBuckets: statusBuckets,
          facetSelections: props.facetSelections,
          facetOperators: props.facetOperators,
        });
        const isFilterable: boolean = Boolean(
          getMonitorStatusSummaryTileSelections({
            tile: tile,
            statusBuckets: statusBuckets,
          }),
        );

        return (
          <InfoCard
            key={tile.key}
            title={tile.label}
            onClick={
              props.onTileClick && !isLoading && isFilterable
                ? () => {
                    props.onTileClick?.(tile, statusBuckets);
                  }
                : undefined
            }
            isSelected={isSelected}
            ariaLabel={translator.translateTemplate(
              isSelected
                ? "{{status}}: {{count}}. Filtering the monitor list below - activate to remove this filter."
                : "{{status}}: {{count}}. Activate to filter the monitor list below to these monitors.",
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
                    data-testid={`monitor-status-count-${tile.key}`}
                    className={`text-2xl font-semibold tabular-nums ${
                      count > 0 ? tile.attentionClassName : "text-gray-500"
                    }`}
                  >
                    {translator.formatNumber(count)}
                  </div>
                  <div className="mt-2 flex items-start gap-1.5 text-xs leading-5 text-gray-500">
                    <span
                      aria-hidden="true"
                      className="mt-1.5 inline-block h-2 w-2 flex-shrink-0 rounded-full"
                      style={{
                        backgroundColor: tile.dotColor.toString(),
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

export default MonitorStatusSummaryCards;
