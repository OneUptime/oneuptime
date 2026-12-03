import {
  getMonitorStatusSummaryTileQuery,
  getMonitorStatusSummaryTileSelections,
  isMonitorStatusSummaryTileApplied,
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
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import ObjectID from "Common/Types/ObjectID";
import InfoCard from "Common/UI/Components/InfoCard/InfoCard";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import {
  translatableTerm,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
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

  const baseQueryKey: string = JSON.stringify(props.baseQuery || {});

  const fetchSummary: PromiseVoidFunction = async (): Promise<void> => {
    latestRequestIdRef.current = latestRequestIdRef.current + 1;
    const requestId: number = latestRequestIdRef.current;

    try {
      const [statusResult, ...countValues]: [
        ListResult<MonitorStatus>,
        ...Array<number>,
      ] = await Promise.all([
        ModelAPI.getList<MonitorStatus>({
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
        }),
        ...MONITOR_STATUS_SUMMARY_TILES.map(
          (tile: MonitorStatusSummaryTile): Promise<number> => {
            return ModelAPI.count<Monitor>({
              modelType: Monitor,
              query: getMonitorStatusSummaryTileQuery({
                tile: tile,
                baseQuery: props.baseQuery,
                projectId: props.projectId,
              }),
            });
          },
        ),
      ]);

      if (requestId !== latestRequestIdRef.current) {
        return;
      }

      const nextCounts: MonitorStatusSummaryCounts = {};

      MONITOR_STATUS_SUMMARY_TILES.forEach(
        (tile: MonitorStatusSummaryTile, index: number): void => {
          nextCounts[tile.key] = countValues[index] || 0;
        },
      );

      setStatusBuckets(partitionMonitorStatusIds(statusResult.data || []));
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
