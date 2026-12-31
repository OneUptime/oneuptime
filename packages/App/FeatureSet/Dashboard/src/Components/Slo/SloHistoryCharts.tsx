import {
  SLO_CHART_ZOOM_HINT_BODY_CLASS_NAME,
  withSloChartZoomHint,
} from "./SloChartZoomHint";
import ChartSkeleton from "Common/UI/Components/Skeleton/ChartSkeleton";
import { getSloPolicyTierReferenceLines } from "./SloPolicyTier";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import AggregatedResult from "Common/Types/BaseDatabase/AggregatedResult";
import AggregationInterval from "Common/Types/BaseDatabase/AggregationInterval";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
import { SloWidgetMetric } from "Common/Types/Dashboard/DashboardComponents/DashboardSloComponent";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import TimeRange from "Common/Types/Time/TimeRange";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import ServiceLevelObjectiveBurnRateRule from "Common/Models/DatabaseModels/ServiceLevelObjectiveBurnRateRule";
import ServiceLevelObjectiveErrorBudgetPolicyTier from "Common/Models/DatabaseModels/ServiceLevelObjectiveErrorBudgetPolicyTier";
import SloHistory from "Common/Models/AnalyticsModels/SloHistory";
import { ServiceHoursOfRecord } from "Common/Utils/ServiceHours";
import { DEFAULT_AT_RISK_THRESHOLD_PERCENTAGE } from "Common/Utils/Slo/SloHealth";
import { SLO_CURRENT_BURN_RATE_WINDOW_MINUTES } from "Common/Utils/Slo/SloEvaluation";
import {
  formatSloBurnRate,
  formatSloPercent,
  getSloChartAggregationInterval,
  getSloHistoryMetricName,
  SLI_DECIMALS,
} from "Common/Utils/Slo/SloWidgetFormat";
import { formatDurationCompactInLanguage } from "Common/Utils/Slo/SloDuration";
import AnalyticsModelAPI from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import API from "Common/UI/Utils/API/API";
import ProjectUtil from "Common/UI/Utils/Project";
import Card from "Common/UI/Components/Card/Card";
import EmptyState from "Common/UI/Components/EmptyState/EmptyState";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import RangeStartAndEndDateView from "Common/UI/Components/Date/RangeStartAndEndDateView";
import ServiceHoursNote from "Common/UI/Components/ServiceHours/ServiceHoursNote";
import LineChartElement from "Common/UI/Components/Charts/Line/LineChart";
import { withTranslatedSeriesNames } from "Common/UI/Components/Charts/Utils/SeriesNames";
import {
  translatableTerm,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import SeriesPoint from "Common/UI/Components/Charts/Types/SeriesPoints";
import DataPoint from "Common/UI/Components/Charts/Types/DataPoint";
import ChartCurve from "Common/UI/Components/Charts/Types/ChartCurve";
import ChartReferenceLineProps, {
  ReferenceLineLabelPlacement,
} from "Common/UI/Components/Charts/Types/ReferenceLineProps";
import XAxisType from "Common/UI/Components/Charts/Types/XAxis/XAxisType";
import YAxisType from "Common/UI/Components/Charts/Types/YAxis/YAxisType";
import {
  XAxis as ChartXAxis,
  XAxisAggregateType,
} from "Common/UI/Components/Charts/Types/XAxis/XAxis";
import YAxis, {
  YAxisPrecision,
} from "Common/UI/Components/Charts/Types/YAxis/YAxis";
import { TimeRangeZoomProvider } from "Common/UI/Components/Charts/TimeRangeZoom/TimeRangeZoomContext";
import useTimeRangeZoom, {
  TimeRangeZoom,
} from "Common/UI/Components/Charts/TimeRangeZoom/UseTimeRangeZoom";
import ResetTimeRangeZoomButton from "Common/UI/Components/Charts/TimeRangeZoom/ResetTimeRangeZoomButton";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";

export interface ComponentProps {
  sloId: ObjectID;
}

/*
 * The SloHistory series names, from the one mapping the dashboard SLO widget
 * also reads. They are persisted strings the worker writes, so they are looked
 * up here, never retyped.
 */
const SLI_METRIC_NAME: string = getSloHistoryMetricName(SloWidgetMetric.Sli);
const BUDGET_METRIC_NAME: string = getSloHistoryMetricName(
  SloWidgetMetric.ErrorBudgetRemaining,
);
const BURN_RATE_METRIC_NAME: string = getSloHistoryMetricName(
  SloWidgetMetric.BurnRate,
);

/** Keep the charts in step with the worker's evaluation cadence. */
const AUTO_REFRESH_MS: number = 60 * 1000;

const TARGET_LINE_COLOR: string = "#f59e0b";
const AT_RISK_LINE_COLOR: string = "#f59e0b";
const EXHAUSTED_LINE_COLOR: string = "#ef4444";
const BURN_RULE_LINE_COLOR: string = "#ef4444";

/*
 * The SLO's long-range history: SLI, remaining error budget and burn rate from
 * SloHistory (400 days), with the target, the at-risk / exhausted boundaries,
 * every enabled tier of the SLO's error budget policy and every enabled
 * burn-rate rule's threshold drawn as reference lines. It is
 * the Error Budget History tab of the Metrics page and the whole of the legacy
 * Charts route. The oneuptime.slo.* metrics on the other tab keep only the
 * monitor-metric retention and cannot draw value reference lines, which is why
 * this view still reads SloHistory directly.
 *
 * Series are read through SloHistory's `/aggregate` endpoint rather
 * than `getList`.
 *
 * The evaluation worker writes one row per metric per SLO every 5
 * minutes (288 rows/day/series), so a 90-day window holds ~26k rows per
 * series. `AnalyticsModelAPI.getList` does not paginate: a single page
 * capped at LIMIT_PER_PROJECT (10k) returned only the OLDEST ~35 days
 * while the x-axis stayed pinned to [now - 90d, now], so the line
 * stopped a third of the way across and read as "history stopped being
 * written". Aggregating server-side bounds the response by the WINDOW
 * instead of by the row count.
 *
 * Bucket size comes from the shared getSloChartAggregationInterval, which
 * the dashboard SLO widget already uses and which is unit-tested for
 * arbitrary spans — the range picker below can produce any span, so the
 * view can no longer pin a bucket size per hardcoded range. The
 * aggregation's GROUP BY on the bucketed timestamp also collapses
 * duplicate rows for one bucket, so the rare un-merged double write that
 * a ReplacingMergeTree can expose to readers before a merge cannot render
 * as two points at the same x.
 */
const SloHistoryCharts: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  // Each chart's line in the reader's words: SLI %, Budget Remaining %, Burn Rate.
  const translator: Translator = useTranslator();
  /*
   * Effects key on the id STRING: a parent that builds a new ObjectID on every
   * render must not restart the fetch each time.
   */
  const sloIdString: string = props.sloId.toString();

  const [timeRange, setTimeRange] = useState<RangeStartAndEndDateTime>({
    range: TimeRange.PAST_ONE_MONTH,
  });

  /*
   * Drag-to-zoom (issue #4105) over this view's range: a drag across any of
   * the three charts narrows all three to the window dragged out, and a
   * double-click on any of them - or "Reset zoom" beside the picker - puts
   * the range from before the zoom back. Held here, not in a
   * TimeRangeZoomScope, because the empty states below need it too.
   */
  const zoom: TimeRangeZoom = useTimeRangeZoom({
    timeRange: timeRange,
    onTimeRangeChange: setTimeRange,
  });

  const [refreshTick, setRefreshTick] = useState<number>(0);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  const [targetPercentage, setTargetPercentage] = useState<number | null>(null);
  const [atRiskThresholdPercentage, setAtRiskThresholdPercentage] = useState<
    number | null
  >(null);
  // The hours the three lines are measured over; null around the clock.
  const [serviceHours, setServiceHours] = useState<ServiceHoursOfRecord | null>(
    null,
  );
  const [burnRateRules, setBurnRateRules] = useState<
    Array<ServiceLevelObjectiveBurnRateRule>
  >([]);
  const [policyTiers, setPolicyTiers] = useState<
    Array<ServiceLevelObjectiveErrorBudgetPolicyTier>
  >([]);
  const [sliPoints, setSliPoints] = useState<Array<DataPoint>>([]);
  const [budgetPoints, setBudgetPoints] = useState<Array<DataPoint>>([]);
  const [burnRatePoints, setBurnRatePoints] = useState<Array<DataPoint>>([]);

  type FetchSeriesFunction = (
    metricName: string,
    startDate: Date,
    endDate: Date,
    aggregationInterval: AggregationInterval,
  ) => Promise<Array<DataPoint>>;

  const fetchSeries: FetchSeriesFunction = async (
    metricName: string,
    startDate: Date,
    endDate: Date,
    aggregationInterval: AggregationInterval,
  ): Promise<Array<DataPoint>> => {
    const result: AggregatedResult =
      await AnalyticsModelAPI.aggregate<SloHistory>({
        modelType: SloHistory,
        aggregateBy: {
          query: {
            projectId: ProjectUtil.getCurrentProjectId()!,
            sloId: new ObjectID(sloIdString),
            metricName: metricName,
            bucketStart: new InBetween(startDate, endDate),
          },
          /*
           * SLI %, remaining budget % and burn rate are all
           * instantaneous gauges, so averaging the buckets that fall
           * inside one chart point is the right roll-up.
           */
          aggregationType: AggregationType.Avg,
          aggregateColumnName: "value",
          aggregationTimestampColumnName: "bucketStart",
          aggregationInterval: aggregationInterval,
          startTimestamp: startDate,
          endTimestamp: endDate,
          /*
           * Oldest → newest so the line renders left to right; the
           * server defaults this sort to DESCENDING when omitted.
           */
          sort: {
            bucketStart: SortOrder.Ascending,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
        },
      });

    const points: Array<DataPoint> = [];

    /*
     * One row per non-empty bucket, already ordered oldest → newest.
     * `value` can arrive as a string because `SloHistory.value` is a
     * ClickHouse Decimal, so coerce before charting.
     */
    for (const row of result.data) {
      const value: number = Number(row.value);

      if (!row.timestamp || !isFinite(value)) {
        continue;
      }

      points.push({
        x: OneUptimeDate.fromString(row.timestamp),
        y: value,
      });
    }

    return points;
  };

  /*
   * The window MUST be memoised. A relative range ("Past 1 Month") resolves
   * against `now`, so recomputing it inline on every render would hand the
   * load effect two new timestamps each time it set state — an unbounded
   * render/fetch loop. It is recomputed only when the user picks a
   * different range, or when the refresh tick fires and the window should
   * genuinely slide forward.
   */
  const { startDate, endDate } = useMemo((): {
    startDate: Date;
    endDate: Date;
  } => {
    const range: InBetween<Date> =
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);

    return {
      startDate: range.startValue as Date,
      endDate: range.endValue as Date,
    };
  }, [timeRange, refreshTick]);

  const startTime: number = startDate.getTime();
  const endTime: number = endDate.getTime();

  /*
   * The worker writes a new bucket every few minutes, so a chart left open
   * during an incident should grow rather than freeze. Bumping the tick
   * slides the window, which re-runs the load effect below: every minute
   * while the tab is shown (#12441), none while it is hidden, one on coming
   * back, and none while the last load is still running - a tick then would
   * drop its six reads and ask them all again.
   */
  const isLoadingRef: React.MutableRefObject<boolean> =
    useRef<boolean>(isLoading);
  isLoadingRef.current = isLoading;

  useVisibilityAwareInterval((): void => {
    if (isLoadingRef.current) {
      return;
    }
    setRefreshTick((tick: number) => {
      return tick + 1;
    });
  }, AUTO_REFRESH_MS);

  /*
   * Keyed on the SAME inputs the window memo is keyed on, never on the
   * resolved timestamps. A custom range resolves to the exact dates the
   * user picked, so re-applying it — or hitting Refresh on an error —
   * produces identical timestamps and would silently skip the reload,
   * stranding whatever loading or error state is on screen. Keying on the
   * memo's own inputs costs at most one redundant refetch and can never
   * strand the view.
   */
  useEffect(() => {
    let cancelled: boolean = false;

    const load: PromiseVoidFunction = async (): Promise<void> => {
      setError("");

      try {
        const spanInMinutes: number = (endTime - startTime) / (60 * 1000);
        const aggregationInterval: AggregationInterval =
          getSloChartAggregationInterval(spanInMinutes);

        const [slo, rules, tiers, sli, budget, burnRate]: [
          ServiceLevelObjective | null,
          ListResult<ServiceLevelObjectiveBurnRateRule>,
          Array<ServiceLevelObjectiveErrorBudgetPolicyTier>,
          Array<DataPoint>,
          Array<DataPoint>,
          Array<DataPoint>,
        ] = await Promise.all([
          ModelAPI.getItem<ServiceLevelObjective>({
            modelType: ServiceLevelObjective,
            id: new ObjectID(sloIdString),
            select: {
              targetPercentage: true,
              atRiskThresholdPercentage: true,
              serviceHours: true,
              serviceHoursTimezone: true,
              serviceHoursHolidayCalendarId: true,
            },
          }),
          /*
           * Enabled rules only: a disabled rule's threshold is not a line
           * anyone is being measured against.
           */
          ModelAPI.getList<ServiceLevelObjectiveBurnRateRule>({
            modelType: ServiceLevelObjectiveBurnRateRule,
            query: {
              serviceLevelObjectiveId: new ObjectID(sloIdString),
              projectId: ProjectUtil.getCurrentProjectId()!,
              isEnabled: true,
            },
            select: {
              name: true,
              burnRateThreshold: true,
            },
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            sort: {
              burnRateThreshold: SortOrder.Ascending,
            },
          }),
          /*
           * Enabled tiers only, as for the rules. The lines are drawn over
           * the budget chart, so a tier list that cannot be read leaves them
           * out rather than the charts.
           */
          ModelAPI.getList<ServiceLevelObjectiveErrorBudgetPolicyTier>({
            modelType: ServiceLevelObjectiveErrorBudgetPolicyTier,
            query: {
              serviceLevelObjectiveId: new ObjectID(sloIdString),
              projectId: ProjectUtil.getCurrentProjectId()!,
              isEnabled: true,
            },
            select: {
              name: true,
              thresholdPercentage: true,
              isEnabled: true,
            },
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            sort: {
              thresholdPercentage: SortOrder.Descending,
            },
          }).then(
            (
              result: ListResult<ServiceLevelObjectiveErrorBudgetPolicyTier>,
            ): Array<ServiceLevelObjectiveErrorBudgetPolicyTier> => {
              return result.data;
            },
            (): Array<ServiceLevelObjectiveErrorBudgetPolicyTier> => {
              return [];
            },
          ),
          fetchSeries(SLI_METRIC_NAME, startDate, endDate, aggregationInterval),
          fetchSeries(
            BUDGET_METRIC_NAME,
            startDate,
            endDate,
            aggregationInterval,
          ),
          fetchSeries(
            BURN_RATE_METRIC_NAME,
            startDate,
            endDate,
            aggregationInterval,
          ),
        ]);

        if (cancelled) {
          return;
        }

        const target: number | undefined | null = slo?.targetPercentage;
        setTargetPercentage(
          target === undefined || target === null ? null : target,
        );

        const atRisk: number | undefined | null =
          slo?.atRiskThresholdPercentage;
        setAtRiskThresholdPercentage(
          atRisk === undefined || atRisk === null ? null : atRisk,
        );

        setServiceHours(slo);
        setBurnRateRules(rules.data);
        setPolicyTiers(tiers);
        setSliPoints(sli);
        setBudgetPoints(budget);
        setBurnRatePoints(burnRate);
      } catch (err) {
        if (!cancelled) {
          setError(API.getFriendlyMessage(err));
        }
      }

      if (!cancelled) {
        setIsLoading(false);
      }
    };

    setIsLoading(true);

    load().catch((err: Error) => {
      if (!cancelled) {
        setError(API.getFriendlyMessage(err));
        setIsLoading(false);
      }
    });

    return () => {
      cancelled = true;
    };
  }, [timeRange, refreshTick, sloIdString]);

  type GetChartFunction = (options: {
    points: Array<DataPoint>;
    seriesName: string;
    yAxisLegend: string;
    yAxisMin: number | "auto";
    yAxisMax: number | "auto";
    formatter: (value: number) => string;
    referenceLines?: Array<ChartReferenceLineProps> | undefined;
    syncId: string;
  }) => ReactElement;

  const getChart: GetChartFunction = (options: {
    points: Array<DataPoint>;
    seriesName: string;
    yAxisLegend: string;
    yAxisMin: number | "auto";
    yAxisMax: number | "auto";
    formatter: (value: number) => string;
    referenceLines?: Array<ChartReferenceLineProps> | undefined;
    syncId: string;
  }): ReactElement => {
    /*
     * The loader replaces the chart only when there is nothing else to
     * show. A background refresh — or a range change while data from the
     * previous range is still on screen — keeps the existing lines up
     * instead of flashing a spinner every minute. It takes no gesture,
     * not even while zoomed.
     */
    if (isLoading && options.points.length === 0) {
      return withSloChartZoomHint(false, <ChartSkeleton />);
    }

    if (options.points.length === 0) {
      /*
       * A zoom into a stretch with no history lands here, with no chart
       * left to double-click, so the empty state takes the double-click
       * and says how to get back. Only then does it take a gesture, and
       * only then is its text not selectable: a double-click on it must
       * not also select a word.
       */
      return withSloChartZoomHint(
        zoom.isZoomed,
        <div
          className={zoom.isZoomed ? "select-none" : undefined}
          onDoubleClick={zoom.isZoomed ? zoom.resetZoom : undefined}
        >
          <EmptyState
            id={`slo-chart-empty-${options.seriesName}`}
            icon={IconProp.ChartBar}
            title="No history in this range"
            description={
              zoom.isZoomed
                ? "Nothing was recorded in the window you zoomed into. Double-click here, or use Reset zoom, to go back."
                : "SLOs are evaluated every few minutes. Widen the time range, or wait for the next evaluation if this SLO was created recently."
            }
          />
        </div>,
      );
    }

    const xAxis: ChartXAxis = {
      legend: "Time",
      options: {
        type: XAxisType.Time,
        min: startDate,
        max: endDate,
        aggregateType: XAxisAggregateType.Average,
      },
    };

    const yAxis: YAxis = {
      legend: options.yAxisLegend,
      options: {
        type: YAxisType.Number,
        min: options.yAxisMin,
        max: options.yAxisMax,
        precision: YAxisPrecision.TwoDecimals,
        formatter: options.formatter,
      },
    };

    const series: Array<SeriesPoint> = [
      {
        seriesName: options.seriesName,
        data: options.points,
      },
    ];

    return withSloChartZoomHint(
      true,
      <LineChartElement
        data={withTranslatedSeriesNames(series, translator)}
        xAxis={xAxis}
        yAxis={yAxis}
        curve={ChartCurve.MONOTONE}
        heightInPx={300}
        showLegend={false}
        sync={true}
        syncid={options.syncId}
        referenceLines={options.referenceLines}
        /*
         * Named in a legend under the chart, as on the Overview's burn-down:
         * a label at the end of its line sat on the series running near it,
         * and "Budget exhausted", at 0%, on the time axis.
         */
        referenceLineLabelPlacement={ReferenceLineLabelPlacement.Legend}
      />,
    );
  };

  const syncId: string = `slo-charts-${sloIdString}`;

  const sliReferenceLines: Array<ChartReferenceLineProps> | undefined =
    targetPercentage !== null
      ? [
          {
            value: targetPercentage,
            label: translator.translateTemplate("Target {{target}}", {
              target:
                formatSloPercent(targetPercentage, SLI_DECIMALS, translator) ||
                "",
            }),
            color: TARGET_LINE_COLOR,
            strokeDasharray: "4 4",
          },
        ]
      : undefined;

  /*
   * The two boundaries the SLO's own status is computed against, so a dip
   * on the chart can be read as "that is when it went At Risk" instead of
   * requiring the reader to remember the threshold - and a line, named for
   * its tier, at every enabled tier of the SLO's error budget policy.
   */
  const atRiskLinePercentage: number =
    atRiskThresholdPercentage ?? DEFAULT_AT_RISK_THRESHOLD_PERCENTAGE;

  const budgetReferenceLines: Array<ChartReferenceLineProps> =
    getSloPolicyTierReferenceLines({
      lines: [
        {
          value: 0,
          label: translator.translateTemplate("Budget exhausted"),
          color: EXHAUSTED_LINE_COLOR,
        },
        {
          value: atRiskLinePercentage,
          /*
           * "At risk (25%)", as the Overview's burn-down names this line,
           * and with its figure, as the tiers' lines beside it have theirs.
           */
          label: translator.translateTemplate("At risk ({{percent}})", {
            percent:
              formatSloPercent(atRiskLinePercentage, undefined, translator) ||
              "",
          }),
          color: AT_RISK_LINE_COLOR,
          strokeDasharray: "4 4",
        },
      ],
      tiers: policyTiers,
      translator: translator,
    });

  const burnRateReferenceLines: Array<ChartReferenceLineProps> = burnRateRules
    .filter((rule: ServiceLevelObjectiveBurnRateRule) => {
      return (
        rule.burnRateThreshold !== undefined &&
        rule.burnRateThreshold !== null &&
        isFinite(rule.burnRateThreshold)
      );
    })
    .map((rule: ServiceLevelObjectiveBurnRateRule) => {
      return {
        value: rule.burnRateThreshold!,
        label: translator.translateTemplate("{{rule}} {{threshold}}", {
          rule: rule.name || translatableTerm("Rule"),
          /*
           * "14,4×" in German, as the rule's own card writes it: the sign
           * with its figure, so on an Arabic page it stays after the figure
           * instead of opening the line ("×Fast burn 14.4").
           */
          threshold:
            formatSloBurnRate(rule.burnRateThreshold!, translator) || "",
        }),
        color: BURN_RULE_LINE_COLOR,
        strokeDasharray: "4 4",
      };
    });

  const burnRateWindowText: string = formatDurationCompactInLanguage(
    SLO_CURRENT_BURN_RATE_WINDOW_MINUTES * 60,
    translator.language,
  );

  /*
   * Every chart below takes the zoom from here, and so does the "Reset
   * zoom" beside the picker. Each card names the gesture while the pointer
   * is over it, whenever its body takes one (SloChartZoomHint, from
   * getChart; the card is its hover `group`).
   */
  return (
    <TimeRangeZoomProvider zoom={zoom}>
      {/*
       * The error sits ABOVE the cards rather than replacing them: the
       * range picker lives on the first card, and hiding it on a transient
       * fetch failure would strand the user — with a fixed custom range
       * nothing else would ever retrigger the load.
       */}
      {error && (
        <ErrorMessage
          message={error}
          onRefreshClick={() => {
            setRefreshTick((tick: number) => {
              return tick + 1;
            });
          }}
        />
      )}

      {/* Why the lines stand still at night: nothing counts then. */}
      <ServiceHoursNote record={serviceHours} className="mb-4" />

      <Card
        className="group/zoomhint"
        bodyClassName={SLO_CHART_ZOOM_HINT_BODY_CLASS_NAME}
        title="SLI"
        description="Service Level Indicator over time, with the SLO target as a reference line."
        rightElement={
          <div className="flex items-center gap-2">
            <RangeStartAndEndDateView
              dashboardStartAndEndDate={timeRange}
              onChange={(newRange: RangeStartAndEndDateTime) => {
                setTimeRange(newRange);
              }}
            />
            <ResetTimeRangeZoomButton />
          </div>
        }
      >
        {getChart({
          points: sliPoints,
          seriesName: "SLI %",
          yAxisLegend: "%",
          yAxisMin: "auto",
          yAxisMax: 100,
          // The axis and the tooltip in the reader's figures: "99,874 %".
          formatter: (value: number): string => {
            return formatSloPercent(value, SLI_DECIMALS, translator) || "";
          },
          referenceLines: sliReferenceLines,
          syncId: syncId,
        })}
      </Card>

      <Card
        className="group/zoomhint"
        bodyClassName={SLO_CHART_ZOOM_HINT_BODY_CLASS_NAME}
        title="Error Budget Remaining"
        description="Percentage of the error budget that remains, with the at-risk and exhausted boundaries marked. Negative values mean the budget is overspent."
      >
        {getChart({
          points: budgetPoints,
          seriesName: "Budget Remaining %",
          yAxisLegend: "%",
          yAxisMin: "auto",
          yAxisMax: 100,
          formatter: (value: number): string => {
            return formatSloPercent(value, 2, translator) || "";
          },
          referenceLines: budgetReferenceLines,
          syncId: syncId,
        })}
      </Card>

      <Card
        className="group/zoomhint"
        bodyClassName={SLO_CHART_ZOOM_HINT_BODY_CLASS_NAME}
        title="Burn Rate"
        description={translator.translateTemplate(
          "Error-budget burn measured over the trailing {{window}}. A burn rate of 1 spends the budget exactly over the compliance window. Dashed lines are the thresholds of this SLO's enabled burn rate rules.",
          { window: burnRateWindowText },
        )}
      >
        {getChart({
          points: burnRatePoints,
          seriesName: "Burn Rate",
          yAxisLegend: "×",
          yAxisMin: 0,
          yAxisMax: "auto",
          formatter: (value: number): string => {
            return formatSloBurnRate(value, translator) || "";
          },
          referenceLines: burnRateReferenceLines,
          syncId: syncId,
        })}
      </Card>
    </TimeRangeZoomProvider>
  );
};

export default SloHistoryCharts;
