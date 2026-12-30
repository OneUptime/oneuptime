import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { DashboardBaseComponentProps } from "./DashboardBaseComponent";
import AggregatedResult from "Common/Types/BaseDatabase/AggregatedResult";
import AggregatedModel from "Common/Types/BaseDatabase/AggregatedModel";
import API from "Common/UI/Utils/API/API";
import JSONFunctions from "Common/Types/JSONFunctions";
import DashboardDataSourceValueComponentType, {
  DataSourceValueReduce,
} from "Common/Types/Dashboard/DashboardComponents/DashboardDataSourceValueComponent";
import DataSourceQueryConfig from "Common/Types/DataSource/DataSourceQueryConfig";
import DataSourceQueryUtil from "../../../Utils/DataSourceQuery";
import { fillDataSourceVariables } from "../../../Utils/DataSourceVariables";
import DataSourceValueReducer from "Common/Utils/DataSource/DataSourceValueReducer";
import { DashboardValueMappings } from "Common/Types/Dashboard/DashboardValueMapping";
import DashboardVariable from "Common/Types/Dashboard/DashboardVariable";
import { RangeStartAndEndDateTimeUtil } from "Common/Types/Time/RangeStartAndEndDateTime";
import {
  findValueMapping,
  readValueMappings,
} from "Common/Utils/Dashboard/ValueMappings";
import {
  getValueWidgetSeries,
  getValueWidgetTrend,
  ValueWidgetReduce,
  ValueWidgetTrend,
} from "Common/Utils/Dashboard/ValueWidgetSeries";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import { useDashboardWidgetPlace } from "./DashboardWidgetPreview";
import {
  DashboardWidgetSetupNeed,
  getDashboardWidgetSetupLine,
} from "./DashboardWidgetSetupCopy";
import ValueWidgetView, { SparklinePoint } from "./ValueWidgetView";
import DataSourceWidgetPlaceholder from "./DataSourceWidgetPlaceholder";
import { isPublicDashboard } from "../Utils/PublicDashboardContext";
import IconProp from "Common/Types/Icon/IconProp";
import { getRunnableDataSourceQueries } from "../Utils/DataSourceWidget";
import useWhyWidgetIsEmpty, {
  EmptyWidgetQuery,
  getEmptyWidgetQuery,
} from "../Utils/UseWhyWidgetIsEmpty";
import DashboardWidgetTimeRangeZoom, {
  DashboardWidgetTimeRangeZoomHandlers,
} from "../Utils/DashboardWidgetTimeRangeZoom";
import useFollowedMonitorStatus, {
  FollowedMonitor,
} from "../Utils/UseFollowedMonitorStatus";

export interface ComponentProps extends DashboardBaseComponentProps {
  component: DashboardDataSourceValueComponentType;
}

/*
 * Single big-number stat from an EXTERNAL Data Source query. Fetches
 * through the authenticated /data-source/query endpoint and reduces the
 * returned series client-side (the widget's "Reduce" setting) — an external
 * source has no OneUptime "Aggregate by" to do it server-side.
 *
 * Presentation is shared with the metric Value widget via ValueWidgetView.
 * On a public dashboard (issue #10226) it is drawn only when it reads this
 * project's metrics: its stored query is run by the dashboard's public
 * PromQL route, named by this widget, and drawn the same way.
 */
const DashboardDataSourceValueComponentElement: FunctionComponent<
  ComponentProps
> = (props: ComponentProps): ReactElement => {
  const [results, setResults] = useState<Array<AggregatedResult>>([]);
  // Its query, while that comes back empty.
  const [emptyQueries, setEmptyQueries] = useState<Array<EmptyWidgetQuery>>([]);
  // The time range the results on screen were asked for: the trend's halves.
  const [resultsWindow, setResultsWindow] = useState<{
    startDate: Date;
    endDate: Date;
  } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);

  // The query it runs, signed in or on a public dashboard.
  const queryConfig: DataSourceQueryConfig | undefined = useMemo(() => {
    return getRunnableDataSourceQueries(props.component.arguments.query)[0];
  }, [props.component.arguments.query]);

  const isConfigured: boolean = Boolean(queryConfig);

  /*
   * refreshTick is a dep so each auto-refresh re-resolves the relative
   * range ("Past 1 hour") to a fresh concrete window; without it the
   * window is frozen at mount and every refresh re-queries stale data.
   */
  const startAndEndDate: ReturnType<
    typeof RangeStartAndEndDateTimeUtil.getStartAndEndDate
  > = useMemo(() => {
    return RangeStartAndEndDateTimeUtil.getStartAndEndDate(
      props.dashboardStartAndEndDate,
    );
  }, [props.dashboardStartAndEndDate, props.refreshTick]);

  /*
   * Latest config + variables in a ref so the fetch callback stays stable
   * (no deps) while still reading current values.
   */
  const fetchStateRef: React.MutableRefObject<{
    componentId: string;
    queryConfig: DataSourceQueryConfig | undefined;
    variables: Array<DashboardVariable> | undefined;
    startDate: Date | undefined;
    endDate: Date | undefined;
  }> = useRef({
    componentId: props.componentId.toString(),
    queryConfig: queryConfig,
    variables: props.variables,
    startDate: startAndEndDate?.startValue,
    endDate: startAndEndDate?.endValue,
  });
  fetchStateRef.current = {
    componentId: props.componentId.toString(),
    queryConfig: queryConfig,
    variables: props.variables,
    startDate: startAndEndDate?.startValue,
    endDate: startAndEndDate?.endValue,
  };

  // Monotonic id of the newest fetch — see the staleness guard below.
  const fetchSequenceRef: React.MutableRefObject<number> = useRef(0);

  const fetchResults: () => Promise<void> = useCallback(async () => {
    const state: typeof fetchStateRef.current = fetchStateRef.current;
    /*
     * Staleness guard: refresh ticks and config edits can overlap slow
     * requests — only the NEWEST fetch may write state, or an old
     * response would overwrite a newer result (and clear a newer error).
     */
    const fetchId: number = ++fetchSequenceRef.current;
    setIsLoading(true);

    if (!state.queryConfig || !state.startDate || !state.endDate) {
      setIsLoading(false);
      return;
    }

    try {
      /*
       * The query with the dashboard's variables filled the way its source
       * reads them; a public dashboard's route fills its own.
       */
      const filledQuery: string | Promise<string> = isPublicDashboard()
        ? ""
        : fillDataSourceVariables({
            queryConfig: state.queryConfig,
            variables: state.variables,
          });
      // Sent at once unless the source's type must be read first.
      const query: string =
        typeof filledQuery === "string" ? filledQuery : await filledQuery;

      // A public dashboard's stored query, by this widget.
      const result: AggregatedResult = isPublicDashboard()
        ? await DataSourceQueryUtil.fetchPublicTimeSeries({
            target: {
              componentId: state.componentId,
              queryIndex: 0,
              variables: state.variables,
            },
            startDate: state.startDate,
            endDate: state.endDate,
          })
        : await DataSourceQueryUtil.fetchTimeSeries({
            queryConfig: { ...state.queryConfig, query },
            startDate: state.startDate,
            endDate: state.endDate,
          });
      const emptyQuery: EmptyWidgetQuery | null = getEmptyWidgetQuery({
        queryConfig: state.queryConfig,
        filledQuery: query,
        isEmpty: result.data.length === 0,
        startDate: state.startDate,
        endDate: state.endDate,
      });
      if (fetchId !== fetchSequenceRef.current) {
        return;
      }
      setResults([result]);
      setEmptyQueries(emptyQuery ? [emptyQuery] : []);
      setResultsWindow({ startDate: state.startDate, endDate: state.endDate });
      setError("");
    } catch (err: unknown) {
      if (fetchId !== fetchSequenceRef.current) {
        return;
      }
      setError(API.getFriendlyErrorMessage(err as Error));
    }

    setIsLoading(false);
  }, []);

  useEffect(() => {
    fetchResults();
  }, [
    startAndEndDate,
    queryConfig,
    props.variables,
    props.refreshTick,
    fetchResults,
  ]);

  const reduceSetting: DataSourceValueReduce | undefined =
    props.component.arguments.reduce;

  const reducedValue: number | null = DataSourceValueReducer.reduce(
    DataSourceValueReducer.getNumericValues(results),
    reduceSetting,
  );

  // The widget's Reduce setting, for the trend's halves and a bucket's series.
  const reduceValues: ValueWidgetReduce = useCallback(
    (values: Array<number>): number | null => {
      return DataSourceValueReducer.reduce(values, reduceSetting);
    },
    [reduceSetting],
  );

  /*
   * Sparkline points, in time order — a hand-written SQL query with no
   * ORDER BY would otherwise draw a scribble — and one per bucket, the
   * series of a query that returns several combined by the Reduce setting.
   */
  const sparklineData: Array<SparklinePoint> = useMemo(() => {
    const points: Array<AggregatedModel> = [];

    for (const result of results) {
      points.push(...result.data);
    }

    return getValueWidgetSeries(points, reduceValues);
  }, [results, reduceValues]);

  /*
   * The arrow: the second half of the time range against the first, each
   * reduced by the Reduce setting - the same comparison the metric Value
   * widget makes.
   */
  const trend: ValueWidgetTrend | null = useMemo(() => {
    if (!resultsWindow) {
      return null;
    }

    return getValueWidgetTrend({
      points: sparklineData,
      reduce: reduceValues,
      isAdditive: reduceSetting === DataSourceValueReduce.Sum,
      windowStart: resultsWindow.startDate,
      windowEnd: resultsWindow.endDate,
    });
  }, [sparklineData, reduceValues, reduceSetting, resultsWindow]);

  /*
   * A drag across the sparkline retimes the whole board, like a drag on
   * any chart panel beside it; a double-click puts it back.
   */
  const timeRangeZoom: DashboardWidgetTimeRangeZoomHandlers =
    DashboardWidgetTimeRangeZoom.getHandlers(props);

  /*
   * Until a query is written: a click only where it opens the settings
   * (issue #7160). Read before the public dashboard's placeholder below,
   * as every hook is.
   */
  const setupMessage: string = getDashboardWidgetSetupLine(
    DashboardWidgetSetupNeed.Query,
    useDashboardWidgetPlace(props.isEditMode),
  );

  // The monitor it follows, if any (issue #16498).
  const followedMonitor: FollowedMonitor = useFollowedMonitorStatus({
    monitorId: props.component.arguments.statusMonitorId,
    componentId: props.componentId,
    refreshTick: props.refreshTick,
  });

  // Why there is no number, unless the widget has words of its own for none.
  const valueMappings: DashboardValueMappings | undefined =
    props.component.arguments.valueMappings;
  const hasWordsForNoData: boolean = useMemo(() => {
    return Boolean(
      findValueMapping({
        value: null,
        mappings: readValueMappings(valueMappings),
      }),
    );
  }, [valueMappings]);
  const noDataReason: string = useWhyWidgetIsEmpty({
    emptyQueries: emptyQueries,
    isSomethingDrawn: hasWordsForNoData || followedMonitor.status !== null,
    onEmptyQueriesChange: props.onWidgetEmptyQueriesChange,
  });

  // A public dashboard is served no query of it to run: nothing to draw.
  if (isPublicDashboard() && !isConfigured) {
    return <DataSourceWidgetPlaceholder icon={IconProp.Hashtag} />;
  }

  return (
    <ValueWidgetView
      widthInPx={props.dashboardComponentWidthInPx}
      heightInPx={props.dashboardComponentHeightInPx}
      isEditMode={props.isEditMode}
      isLoading={isLoading || followedMonitor.isFirstRead}
      hasEverLoaded={results.length > 0 && !followedMonitor.isFirstRead}
      error={error}
      value={reducedValue}
      points={sparklineData}
      trend={trend}
      noDataMessage={
        DataSourceValueReducer.getResultsErrorMessage(results) ||
        translationKey("No data for the selected time range")
      }
      noDataReason={noDataReason}
      isConfigured={isConfigured}
      setupTitle={translationKey("Data Source Value")}
      setupMessage={setupMessage}
      title={props.component.arguments.title}
      rawUnit={props.component.arguments.unit || ""}
      /*
       * External data has no OneUptime metric behind it, so there is no
       * name for ValueFormatter's name-based heuristics to read. The unit
       * the user typed is the only formatting signal.
       */
      metricName=""
      hideUnit={false}
      warningThreshold={props.component.arguments.warningThreshold}
      criticalThreshold={props.component.arguments.criticalThreshold}
      trendDirection={props.component.arguments.trendDirection}
      valueMappings={valueMappings}
      followedStatus={followedMonitor.status}
      onTimeRangeSelect={timeRangeZoom.onTimeRangeSelect}
      onTimeRangeReset={timeRangeZoom.onTimeRangeReset}
    />
  );
};

function arePropsEqual(prev: ComponentProps, next: ComponentProps): boolean {
  if (
    prev.componentId.toString() !== next.componentId.toString() ||
    prev.refreshTick !== next.refreshTick ||
    prev.isEditMode !== next.isEditMode ||
    prev.isSelected !== next.isSelected ||
    !DashboardWidgetTimeRangeZoom.isSameZoom(prev, next) ||
    prev.dashboardComponentWidthInPx !== next.dashboardComponentWidthInPx ||
    prev.dashboardComponentHeightInPx !== next.dashboardComponentHeightInPx
  ) {
    return false;
  }

  if (
    !JSONFunctions.deepEqual(
      prev.dashboardStartAndEndDate,
      next.dashboardStartAndEndDate,
    )
  ) {
    return false;
  }

  if (
    !JSONFunctions.deepEqual(prev.component.arguments, next.component.arguments)
  ) {
    return false;
  }

  return JSONFunctions.deepEqual(prev.variables, next.variables);
}

export default React.memo(
  DashboardDataSourceValueComponentElement,
  arePropsEqual,
);
