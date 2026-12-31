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
import MetricViewData from "Common/Types/Metrics/MetricViewData";
import MetricUtil from "../../Metrics/Utils/Metrics";
import API from "Common/UI/Utils/API/API";
import DashboardValueComponentType from "Common/Types/Dashboard/DashboardComponents/DashboardValueComponent";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
import MetricQueryConfigData from "Common/Types/Metrics/MetricQueryConfigData";
import JSONFunctions from "Common/Types/JSONFunctions";
import findMetricType from "Common/Utils/Metrics/FindMetricType";
import { RangeStartAndEndDateTimeUtil } from "Common/Types/Time/RangeStartAndEndDateTime";
import DashboardVariableInterpolation from "Common/Utils/Dashboard/VariableInterpolation";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import ValueWidgetView from "./ValueWidgetView";
import {
  getMetricValueWidgetReading,
  getResultsErrorMessage,
  MetricValueWidgetReading,
} from "./ValueWidgetData";
import DashboardWidgetTimeRangeZoom, {
  DashboardWidgetTimeRangeZoomHandlers,
} from "../Utils/DashboardWidgetTimeRangeZoom";
import useFollowedMonitorStatus, {
  FollowedMonitor,
} from "../Utils/UseFollowedMonitorStatus";
import { useDashboardWidgetPlace } from "./DashboardWidgetPreview";
import {
  DashboardWidgetSetupNeed,
  getDashboardWidgetSetupLine,
} from "./DashboardWidgetSetupCopy";
import { isMetricWidgetQuerySet } from "./MetricWidgetQuery";
import { RetiredCloudMetricCorner } from "../../Metrics/RetiredCloudMetricNotice";
import { getRetiredCloudMetricNoticesOfWidget } from "Common/Utils/Metrics/RetiredCloudMetricChartMoves";
import { RetiredCloudMetricNotice as RetiredCloudMetricNoticeData } from "Common/Utils/Metrics/RetiredCloudMetricMoves";

export interface ComponentProps extends DashboardBaseComponentProps {
  component: DashboardValueComponentType;
}

/*
 * Single big-number stat from a OneUptime METRIC query. The external
 * Data Source equivalent is DashboardDataSourceValueComponent — a separate
 * widget type with its own query editor; the two share ValueWidgetView so
 * they look identical on a board.
 */
const DashboardValueComponentElement: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const [metricResults, setMetricResults] = useState<Array<AggregatedResult>>(
    [],
  );
  const [aggregationType, setAggregationType] = useState<AggregationType>(
    AggregationType.Avg,
  );
  /*
   * The time range the results on screen were asked for. The trend splits
   * THAT range in half - not the board's current one, which a zoom or a
   * refresh moves on before the answer for it lands.
   */
  const [resultsWindow, setResultsWindow] = useState<{
    startDate: Date;
    endDate: Date;
  } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);

  const rawMetricQueryConfig: MetricQueryConfigData | undefined =
    props.component.arguments.metricQueryConfig;

  const metricQueryConfig: MetricQueryConfigData | undefined = useMemo(() => {
    if (!rawMetricQueryConfig) {
      return undefined;
    }
    return DashboardVariableInterpolation.applyToQueryConfig(
      rawMetricQueryConfig,
      props.variables,
    );
  }, [rawMetricQueryConfig, props.variables]);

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

  const metricViewData: MetricViewData = useMemo(() => {
    return {
      queryConfigs: metricQueryConfig ? [metricQueryConfig] : [],
      startAndEndDate: startAndEndDate,
      formulaConfigs: [],
    };
  }, [metricQueryConfig, startAndEndDate]);

  const metricViewDataRef: React.MutableRefObject<MetricViewData> =
    useRef<MetricViewData>(metricViewData);
  metricViewDataRef.current = metricViewData;

  // Monotonic id of the newest fetch — see the staleness guards below.
  const fetchSequenceRef: React.MutableRefObject<number> = useRef(0);

  const fetchAggregatedResults: () => Promise<void> = useCallback(async () => {
    const data: MetricViewData = metricViewDataRef.current;
    /*
     * Staleness guard: refresh ticks and config edits can overlap slow
     * requests — only the NEWEST fetch may write state, or an old
     * response would overwrite a newer result (and clear a newer error).
     */
    const fetchId: number = ++fetchSequenceRef.current;
    setIsLoading(true);

    if (!data.startAndEndDate?.startValue || !data.startAndEndDate?.endValue) {
      setIsLoading(false);
      return;
    }

    if (
      !data.queryConfigs ||
      data.queryConfigs.length === 0 ||
      !data.queryConfigs[0] ||
      !data.queryConfigs[0].metricQueryData ||
      !data.queryConfigs[0].metricQueryData.filterData ||
      Object.keys(data.queryConfigs[0].metricQueryData.filterData).length === 0
    ) {
      setIsLoading(false);
      return;
    }

    /*
     * A missing aggregation is an average, as the Gauge reads it: the
     * "Aggregate by" picker shows Avg until another is picked, and
     * MetricUtil.fetchResults asks for Avg when none is stored. A widget
     * whose metric was picked and nothing else used to read nothing at all
     * and say "No data" over a metric that had some.
     */
    setAggregationType(
      (data.queryConfigs[0].metricQueryData.filterData
        ?.aggegationType as AggregationType) || AggregationType.Avg,
    );

    try {
      const results: Array<AggregatedResult> = await MetricUtil.fetchResults({
        metricViewData: data,
      });

      if (fetchId !== fetchSequenceRef.current) {
        return;
      }
      setMetricResults(results);
      setResultsWindow({
        startDate: data.startAndEndDate.startValue,
        endDate: data.startAndEndDate.endValue,
      });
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
    fetchAggregatedResults();
  }, [
    startAndEndDate,
    metricQueryConfig,
    props.variables,
    props.refreshTick,
    fetchAggregatedResults,
  ]);

  /*
   * The number, its line and its arrow. The metrics API answers newest
   * first (its aggregates are sorted by time, descending, so a read that
   * hits its row limit loses the oldest buckets rather than the newest), and
   * the points used to be drawn in that order: the line ran backwards, and
   * the trend compared the newer half with the older one.
   */
  const isPerSecond: boolean = metricQueryConfig?.transformAsRate === true;
  const reading: MetricValueWidgetReading = useMemo(() => {
    return getMetricValueWidgetReading({
      results: metricResults,
      aggregationType: aggregationType,
      isPerSecond: isPerSecond,
      window: resultsWindow,
    });
  }, [metricResults, aggregationType, isPerSecond, resultsWindow]);

  const metricName: string =
    props.component.arguments.metricQueryConfig?.metricQueryData.filterData.metricName?.toString() ||
    "";

  // The unit picked for the query, which its values were converted to.
  const rawUnit: string =
    metricQueryConfig?.metricAliasData?.legendUnit ||
    findMetricType(props.metricTypes, metricName)?.unit ||
    "";

  const isConfigured: boolean = isMetricWidgetQuerySet(
    props.component.arguments.metricQueryConfig,
  );

  /*
   * What the widget says until a metric is picked, for where it is drawn:
   * a click opens its settings only on the board being edited (issue
   * #7160).
   */
  const setupMessage: string = getDashboardWidgetSetupLine(
    DashboardWidgetSetupNeed.Metric,
    useDashboardWidgetPlace(props.isEditMode),
  );

  /*
   * A drag across the sparkline retimes the whole board, like a drag on
   * any chart panel beside it; a double-click puts it back.
   */
  const timeRangeZoom: DashboardWidgetTimeRangeZoomHandlers =
    DashboardWidgetTimeRangeZoom.getHandlers(props);

  // The monitor it follows, if any (issue #16498).
  const followedMonitor: FollowedMonitor = useFollowedMonitorStatus({
    monitorId: props.component.arguments.statusMonitorId,
    componentId: props.componentId,
    refreshTick: props.refreshTick,
  });

  /*
   * A query of a metric its cloud deprecates, which the connection reads
   * only for what still reads it, says so in the tile's corner (#10027), as
   * a chart says it in a line: the hourly move could not move this one.
   */
  const retiredMetricNotices: Array<RetiredCloudMetricNoticeData> =
    useMemo(() => {
      return getRetiredCloudMetricNoticesOfWidget(props.component);
    }, [props.component]);

  return (
    <RetiredCloudMetricCorner notices={retiredMetricNotices}>
      <ValueWidgetView
        hasCornerMark={retiredMetricNotices.length > 0}
        widthInPx={props.dashboardComponentWidthInPx}
        heightInPx={props.dashboardComponentHeightInPx}
        isEditMode={props.isEditMode}
        isLoading={isLoading || followedMonitor.isFirstRead}
        hasEverLoaded={metricResults.length > 0 && !followedMonitor.isFirstRead}
        error={error}
        value={reading.value}
        points={reading.points}
        trend={reading.trend}
        noDataMessage={
          getResultsErrorMessage(metricResults) ||
          translationKey("No data for the selected time range")
        }
        isConfigured={isConfigured}
        setupTitle={translationKey("Value Widget")}
        setupMessage={setupMessage}
        title={props.component.arguments.title}
        rawUnit={rawUnit}
        metricName={metricName}
        hideUnit={props.component.arguments.hideUnit === true}
        warningThreshold={props.component.arguments.warningThreshold}
        criticalThreshold={props.component.arguments.criticalThreshold}
        trendDirection={props.component.arguments.trendDirection}
        valueMappings={props.component.arguments.valueMappings}
        followedStatus={followedMonitor.status}
        onTimeRangeSelect={timeRangeZoom.onTimeRangeSelect}
        onTimeRangeReset={timeRangeZoom.onTimeRangeReset}
      />
    </RetiredCloudMetricCorner>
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

  if (!JSONFunctions.deepEqual(prev.variables, next.variables)) {
    return false;
  }

  const prevTypes: Array<{ name?: string }> = prev.metricTypes as Array<{
    name?: string;
  }>;
  const nextTypes: Array<{ name?: string }> = next.metricTypes as Array<{
    name?: string;
  }>;
  if (prevTypes.length !== nextTypes.length) {
    return false;
  }
  for (let i: number = 0; i < prevTypes.length; i++) {
    if (prevTypes[i]?.name !== nextTypes[i]?.name) {
      return false;
    }
  }

  return true;
}

export default React.memo(DashboardValueComponentElement, arePropsEqual);
