import AggregateModel from "../../../../Types/BaseDatabase/AggregatedModel";
import AggregatedResult from "../../../../Types/BaseDatabase/AggregatedResult";
import AggregationInterval from "../../../../Types/BaseDatabase/AggregationInterval";
import AggregationIntervalUtil from "../../../../Types/BaseDatabase/AggregationIntervalUtil";
import MetricAliasData from "../../../../Types/Metrics/MetricAliasData";
import MetricFormulaConfigData from "../../../../Types/Metrics/MetricFormulaConfigData";
import MetricQueryConfigData from "../../../../Types/Metrics/MetricQueryConfigData";
import MetricsAggregationType from "../../../../Types/Metrics/MetricsAggregationType";
import MetricsViewConfig from "../../../../Types/Metrics/MetricsViewConfig";
import MetricMonitorResponse from "../../../../Types/Monitor/MetricMonitor/MetricMonitorResponse";
import MetricCriteriaContext, {
  MetricAnomalyBaseline,
  MetricComponent,
  MetricComponentValue,
  MetricForecastDetails,
  MetricWindowAggregate,
  MetricWindowAggregation,
  MetricWindowShortfall,
} from "../../../../Types/Monitor/MetricMonitor/MetricCriteriaContext";
import MetricSeriesResult from "../../../../Types/Monitor/MetricMonitor/MetricSeriesResult";
import MonitorStep from "../../../../Types/Monitor/MonitorStep";
import ObjectID from "../../../../Types/ObjectID";
import SeriesLabelDisplay from "../../../../Types/Monitor/SeriesContext/SeriesLabelDisplay";
import Dictionary from "../../../../Types/Dictionary";
import { JSONObject } from "../../../../Types/JSON";
import DataToProcess from "../DataToProcess";
import CompareCriteria from "./CompareCriteria";
import MetricSeriesArrival from "../../../../Types/Monitor/MetricMonitor/MetricSeriesArrival";
import MetricWindowCoverage, {
  MetricEvaluationWindow,
  MetricWindowCoverageResult,
} from "./MetricWindowCoverage";
import { WindowCoverageShortfall } from "./WindowCoverage";
import {
  AnomalyDetectionSensitivity,
  CheckOn,
  CriteriaFilter,
  CriteriaFilterUtil,
  EvaluateOverTimeType,
  FilterType,
  NoDataPolicy,
} from "../../../../Types/Monitor/CriteriaFilter";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import MetricUnitUtil from "../../../../Utils/MetricUnitUtil";
import MetricValueFormatter from "../../../../Utils/Monitor/MetricValueFormatter";
import MetricFormulaEvaluator from "../../../../Utils/Metrics/MetricFormulaEvaluator";
import MetricForecast, {
  MetricForecastPoint,
  MetricForecastResult,
} from "../../../../Utils/Metrics/MetricForecast";
import MetricBaselineService, {
  BaselineBand,
  BaselineSummary,
  MetricBaselineQuery,
  MetricBaselineRequest,
  MetricBaselineScope,
  MetricBaselineService as MetricBaselineServiceClass,
  MetricSeriesBaselines,
} from "../../../Services/MetricBaselineService";
import MetricHourBaseline, {
  METRIC_BASELINE_MAX_SERIES,
} from "../MetricHourBaseline";
import { readOwnValue, writeOwnValue } from "../../../../Utils/LookupTable";
import { EventLoopBudget } from "../../EventLoop";

const HOUR_IN_MS: number = 60 * 60 * 1000;

/**
 * Result of evaluating a single criteria filter against a single metric
 * series. `rootCause` is null when the filter did not match; otherwise
 * it's the human-readable comparison message. `context` always reflects
 * the metric identity for this series (used to render the metric
 * details + breaching samples section of the incident root cause).
 */
export interface MetricSeriesEvaluationResult {
  fingerprint: string | undefined;
  labels: JSONObject;
  rootCause: string | null;
  context: MetricCriteriaContext;
}

/*
 * Whether the criteria being evaluated is already in effect for a series
 * (undefined: the whole monitor) - an alert or incident it opened for that
 * series is still open, or the monitor already has its status
 * (CriteriaInEffect). Such a series is judged on its data points alone, as
 * it always was; only a series the criteria has not acted on yet must wait
 * for its data to cover the window.
 */
export type IsCriteriaInEffect = (
  seriesFingerprint: string | undefined,
) => Promise<boolean>;

/*
 * The baselines one evaluation has read, by getBaselineKey. An hour holds every
 * series of a grouped monitor, so it is read once.
 */
type BaselineReads = Map<string, Promise<MetricSeriesBaselines>>;

/*
 * What every series of one evaluation was judged to be by each criteria
 * filter (evaluateAllSeries), kept for the evaluation (#10108). A criteria
 * that matches is judged twice over the same series - once for its verdict,
 * once for the series it matched (MonitorCriteriaEvaluator
 * .collectPerSeriesMatches) - and at 16,000 series each pass was a block of
 * the event loop of its own. Keyed by the filter itself: a check judges
 * each filter of its criteria once.
 */
export type MetricSeriesEvaluations = Map<
  CriteriaFilter,
  Promise<Array<MetricSeriesEvaluationResult>>
>;

// One hour of a window: which hour of the week, and its earliest data point.
interface HourJudged {
  hourOfWeek: number;
  judgedAt: Date;
}

// The query or formula a criteria's metric alias names.
interface ResolvedMetricAlias {
  matchedQuery: MetricQueryConfigData | null;
  matchedFormula: MetricFormulaConfigData | null;
  /*
   * Where its results sit among a series' results - the queries', then the
   * formulas' - or -1 when the alias names neither (the first query's
   * results are read then).
   */
  aliasIndex: number;
}

export default class MetricMonitorCriteria {
  @CaptureSpan()
  public static async isMonitorInstanceCriteriaFilterMet(input: {
    dataToProcess: DataToProcess;
    criteriaFilter: CriteriaFilter;
    monitorStep: MonitorStep;
    isInEffect?: IsCriteriaInEffect | undefined;
    // The evaluation's judgements so far, shared with its per-series pass.
    evaluations?: MetricSeriesEvaluations | undefined;
  }): Promise<string | null> {
    const evaluations: Array<MetricSeriesEvaluationResult> =
      await MetricMonitorCriteria.evaluateAllSeries(input);

    /*
     * Backwards-compat: the scalar entrypoint collapses per-series
     * evaluation down to the first matching series so existing callers
     * (single-incident path) keep working. The per-series code path uses
     * `evaluateAllSeries` directly.
     */
    const match: MetricSeriesEvaluationResult | undefined = evaluations.find(
      (e: MetricSeriesEvaluationResult) => {
        return e.rootCause !== null;
      },
    );

    /*
     * Always populate the legacy single-context field so the root-cause
     * renderer can still read metric identity from the criteria filter
     * even when nothing matched. Pick the first evaluation's context -
     * or, when series are waiting for a full window, the one closest to
     * it, and for a forecast the series forecast closest to its
     * threshold, so the evaluation log can say why nothing fired yet.
     */
    if (evaluations.length > 0) {
      input.criteriaFilter.metricCriteriaContext = (
        match ||
        MetricMonitorCriteria.getClosestWaitingEvaluation(evaluations) ||
        MetricMonitorCriteria.getClosestForecastEvaluation(evaluations) ||
        evaluations[0]!
      ).context;
    }

    return match ? match.rootCause : null;
  }

  /*
   * The series whose forecast came closest to its threshold: the highest
   * forecast for Forecast Above, the lowest for Forecast Below. A series
   * that could not be forecast only when none could. Undefined when the
   * criteria is not a forecast.
   */
  private static getClosestForecastEvaluation(
    evaluations: Array<MetricSeriesEvaluationResult>,
  ): MetricSeriesEvaluationResult | undefined {
    let closest: MetricSeriesEvaluationResult | undefined = undefined;

    for (const evaluation of evaluations) {
      const forecast: MetricForecastDetails | undefined =
        evaluation.context.forecast;

      if (!forecast) {
        continue;
      }

      const closestForecast: MetricForecastDetails | undefined =
        closest?.context.forecast;

      if (!closestForecast) {
        closest = evaluation;
        continue;
      }

      if (forecast.projectedValue === undefined) {
        continue;
      }

      if (
        closestForecast.projectedValue === undefined ||
        (forecast.direction === "above"
          ? forecast.projectedValue > closestForecast.projectedValue
          : forecast.projectedValue < closestForecast.projectedValue)
      ) {
        closest = evaluation;
      }
    }

    return closest;
  }

  /*
   * The waiting series nearest to a full window, with its message saying
   * how many series wait. Undefined when none waits.
   */
  private static getClosestWaitingEvaluation(
    evaluations: Array<MetricSeriesEvaluationResult>,
  ): MetricSeriesEvaluationResult | undefined {
    const waiting: Array<MetricSeriesEvaluationResult> = evaluations.filter(
      (evaluation: MetricSeriesEvaluationResult) => {
        return Boolean(evaluation.context.windowWait);
      },
    );

    if (waiting.length === 0) {
      return undefined;
    }

    let closest: MetricSeriesEvaluationResult = waiting[0]!;

    for (const evaluation of waiting) {
      if (
        evaluation.context.windowWait!.coveredMs >
        closest.context.windowWait!.coveredMs
      ) {
        closest = evaluation;
      }
    }

    if (waiting.length > 1) {
      closest.context.windowWait = {
        ...closest.context.windowWait!,
        waitingSeriesCount: waiting.length,
        message: `${waiting.length} series are waiting for a full window of data. Closest: ${closest.context.windowWait!.message}`,
      };
    }

    return closest;
  }

  /**
   * Evaluate a single criteria filter against every series produced by
   * the monitor. For monitors without group-by, this returns a single
   * evaluation covering all aggregated results (legacy behavior). For
   * monitors with group-by attributes set, it returns one evaluation
   * per unique series fingerprint — each with its own
   * `MetricCriteriaContext` carrying that series' breaching samples
   * and labels. The caller fans this out into one incident per
   * breaching series.
   */
  public static evaluateAllSeries(input: {
    dataToProcess: DataToProcess;
    criteriaFilter: CriteriaFilter;
    monitorStep: MonitorStep;
    /*
     * Absent: nothing is in effect, so every series that has not covered
     * the window waits.
     */
    isInEffect?: IsCriteriaInEffect | undefined;
    /*
     * The evaluation's judgements so far: a filter already judged for this
     * check is not judged again (MetricSeriesEvaluations).
     */
    evaluations?: MetricSeriesEvaluations | undefined;
  }): Promise<Array<MetricSeriesEvaluationResult>> {
    if (!input.evaluations) {
      return MetricMonitorCriteria.evaluateEverySeries(input);
    }

    const judged: Promise<Array<MetricSeriesEvaluationResult>> | undefined =
      input.evaluations.get(input.criteriaFilter);

    if (judged) {
      return judged;
    }

    const judging: Promise<Array<MetricSeriesEvaluationResult>> =
      MetricMonitorCriteria.evaluateEverySeries(input);

    input.evaluations.set(input.criteriaFilter, judging);

    return judging;
  }

  private static async evaluateEverySeries(input: {
    dataToProcess: DataToProcess;
    criteriaFilter: CriteriaFilter;
    monitorStep: MonitorStep;
    isInEffect?: IsCriteriaInEffect | undefined;
  }): Promise<Array<MetricSeriesEvaluationResult>> {
    if (
      input.criteriaFilter.metricMonitorOptions &&
      !input.criteriaFilter.metricMonitorOptions.metricAggregationType
    ) {
      input.criteriaFilter.metricMonitorOptions.metricAggregationType =
        EvaluateOverTimeType.AnyValue;
    }

    if (input.criteriaFilter.checkOn !== CheckOn.MetricValue) {
      return [];
    }

    const metricResponse: MetricMonitorResponse =
      input.dataToProcess as MetricMonitorResponse;

    const seriesBreakdown: Array<MetricSeriesResult> | undefined =
      metricResponse.seriesBreakdown;

    const metricViewConfig: MetricsViewConfig | undefined =
      MonitorStep.getMetricsViewConfig(input.monitorStep);

    const queryConfigs: Array<MetricQueryConfigData> =
      metricViewConfig?.queryConfigs || [];
    const formulaConfigs: Array<MetricFormulaConfigData> =
      metricViewConfig?.formulaConfigs || [];

    const nativeUnitsByMetricName: { [key: string]: string } | undefined =
      metricResponse.nativeUnitsByMetricName;

    // What "All Values" judges each series' data against.
    const window: MetricEvaluationWindow | null =
      MetricWindowCoverage.getWindow(metricResponse);

    const hasSeries: boolean = Boolean(
      seriesBreakdown && seriesBreakdown.length > 0,
    );

    const resultsOfEverySeries: Array<Array<AggregatedResult>> = hasSeries
      ? seriesBreakdown!.map((series: MetricSeriesResult) => {
          return series.aggregatedResults;
        })
      : [metricResponse.metricResult || []];

    /*
     * The data points this criteria compares - its query's or formula's -
     * in every series. "All Values" judges a window's full coverage,
     * "Average" rejects stale series that stopped reporting, and forecasts
     * stop once data stops coming: all three judge whether a series' data
     * is fresh.
     */
    const comparedSamplesOfEverySeries: Array<Array<AggregateModel>> | null =
      window && MetricMonitorCriteria.judgesFreshness(input.criteriaFilter)
        ? MetricMonitorCriteria.getSamplesOfEverySeries({
            metricAlias:
              input.criteriaFilter.metricMonitorOptions?.metricAlias || "",
            queryConfigs,
            formulaConfigs,
            resultsOfEverySeries,
          })
        : null;

    /*
     * How often the monitor's series report, across all of them, and the
     * query the criteria says reports as often when its own come and go:
     * what a series with too few data points to show its own cadence is
     * judged by (MetricWindowCoverage).
     */
    const cadenceMetricAlias: string | undefined =
      input.criteriaFilter.metricMonitorOptions?.cadenceMetricAlias;

    const monitorIntervalMs: number | null | undefined =
      comparedSamplesOfEverySeries
        ? MetricWindowCoverage.getMonitorIntervalMs([
            ...comparedSamplesOfEverySeries,
            ...(cadenceMetricAlias
              ? MetricMonitorCriteria.getSamplesOfEverySeries({
                  metricAlias: cadenceMetricAlias,
                  queryConfigs,
                  formulaConfigs,
                  resultsOfEverySeries,
                })
              : []),
          ])
        : undefined;

    /*
     * As far as the monitor's data reaches, for a monitor whose data may
     * all arrive late (judgesFreshnessByNewestData): a series is then stale
     * only when its data stopped well before the others' did.
     */
    const monitorNewestDataPointMs: number | null | undefined =
      comparedSamplesOfEverySeries &&
      MetricMonitorCriteria.judgesFreshnessByNewestData(input.monitorStep)
        ? MetricWindowCoverage.getNewestDataPointMs(
            comparedSamplesOfEverySeries,
          )
        : undefined;

    /*
     * When each series' data arrived, for the query or formula this criteria
     * compares, when the worker read it (MetricSeriesArrival): only for
     * "All Values" and forecasts, which judge whether data is fresh. Null for
     * a series whose arrivals were not read.
     */
    const comparedAliasIndex: number = comparedSamplesOfEverySeries
      ? MetricMonitorCriteria.resolveAlias({
          metricAlias:
            input.criteriaFilter.metricMonitorOptions?.metricAlias || "",
          queryConfigs,
          formulaConfigs,
        }).aliasIndex
      : -1;

    const getComparedArrival: (
      arrivals: Array<MetricSeriesArrival | null> | undefined,
    ) => MetricSeriesArrival | null = (
      arrivals: Array<MetricSeriesArrival | null> | undefined,
    ): MetricSeriesArrival | null => {
      if (!comparedSamplesOfEverySeries || !arrivals) {
        return null;
      }

      return arrivals[comparedAliasIndex >= 0 ? comparedAliasIndex : 0] || null;
    };

    const baselineReads: BaselineReads = new Map();

    const telemetryServiceIds: Array<ObjectID> | undefined =
      input.monitorStep.data?.metricMonitor?.telemetryServiceIds;

    /*
     * Only a Metrics monitor's query says all it reads. An infrastructure
     * monitor's is narrowed to its cluster, host or container by the worker,
     * which says so on the response.
     */
    const isNarrowedByMonitor: boolean = !input.monitorStep.data?.metricMonitor;

    const groupByAttributeKeys: Array<string> =
      MonitorStep.getGroupByAttributeKeys(input.monitorStep);

    /*
     * Series-less path: one synthetic "all-series" evaluation over the
     * flat metricResult. Preserves the pre-group-by behavior exactly.
     */
    if (!hasSeries) {
      const result: MetricSeriesEvaluationResult =
        await MetricMonitorCriteria.evaluateOneSeries({
          criteriaFilter: input.criteriaFilter,
          aggregatedResults: metricResponse.metricResult || [],
          queryConfigs,
          formulaConfigs,
          seriesFingerprint: undefined,
          seriesLabels: {},
          projectId: metricResponse.projectId,
          nativeUnitsByMetricName,
          window,
          monitorIntervalMs,
          monitorNewestDataPointMs,
          arrival: getComparedArrival(metricResponse.metricResultArrivals),
          isInEffect: input.isInEffect,
          baselineReads,
          telemetryServiceIds,
          isNarrowedByMonitor,
          queryAttributes: metricResponse.queryAttributes,
          groupByAttributeKeys,
        });
      return [result];
    }

    /*
     * One series after another, handing the event loop back as they go: a
     * grouped monitor's 16,000 series were judged in one block of it per
     * filter, so nothing else the process does ran meanwhile (#10108). The
     * series are judged as they were, in their order.
     */
    const evaluations: Array<MetricSeriesEvaluationResult> = [];
    const budget: EventLoopBudget = new EventLoopBudget();

    for (const series of seriesBreakdown!) {
      if (budget.isSpent()) {
        await budget.handBack();
      }

      evaluations.push(
        await MetricMonitorCriteria.evaluateOneSeries({
          criteriaFilter: input.criteriaFilter,
          aggregatedResults: series.aggregatedResults,
          queryConfigs,
          formulaConfigs,
          seriesFingerprint: series.fingerprint,
          seriesLabels: series.labels,
          projectId: metricResponse.projectId,
          nativeUnitsByMetricName,
          window,
          monitorIntervalMs,
          monitorNewestDataPointMs,
          arrival: getComparedArrival(series.arrivals),
          isInEffect: input.isInEffect,
          baselineReads,
          telemetryServiceIds,
          isNarrowedByMonitor,
          queryAttributes: metricResponse.queryAttributes,
          groupByAttributeKeys,
          seriesCount: seriesBreakdown!.length,
        }),
      );
    }

    return evaluations;
  }

  /*
   * The query or formula a criteria's metric alias names. Explicit index
   * checks - not `findIndex() || -1`, which falls back to -1 when the first
   * one matches.
   */
  private static resolveAlias(input: {
    metricAlias: string;
    queryConfigs: Array<MetricQueryConfigData>;
    formulaConfigs: Array<MetricFormulaConfigData>;
  }): ResolvedMetricAlias {
    if (!input.metricAlias) {
      return { matchedQuery: null, matchedFormula: null, aliasIndex: -1 };
    }

    const queryIndex: number = input.queryConfigs.findIndex(
      (query: MetricQueryConfigData) => {
        return query.metricAliasData?.metricVariable === input.metricAlias;
      },
    );

    if (queryIndex >= 0) {
      return {
        matchedQuery: input.queryConfigs[queryIndex] || null,
        matchedFormula: null,
        aliasIndex: queryIndex,
      };
    }

    const formulaIndex: number = input.formulaConfigs.findIndex(
      (formula: MetricFormulaConfigData) => {
        return formula.metricAliasData?.metricVariable === input.metricAlias;
      },
    );

    if (formulaIndex >= 0) {
      return {
        matchedQuery: null,
        matchedFormula: input.formulaConfigs[formulaIndex] || null,
        aliasIndex: input.queryConfigs.length + formulaIndex,
      };
    }

    return { matchedQuery: null, matchedFormula: null, aliasIndex: -1 };
  }

  /*
   * The data points a criteria compares, in every series: its alias's
   * results in each - or the first query's, when it names none.
   */
  private static getSamplesOfEverySeries(input: {
    metricAlias: string;
    queryConfigs: Array<MetricQueryConfigData>;
    formulaConfigs: Array<MetricFormulaConfigData>;
    resultsOfEverySeries: Array<Array<AggregatedResult>>;
  }): Array<Array<AggregateModel>> {
    const aliasIndex: number = MetricMonitorCriteria.resolveAlias({
      metricAlias: input.metricAlias,
      queryConfigs: input.queryConfigs,
      formulaConfigs: input.formulaConfigs,
    }).aliasIndex;

    return input.resultsOfEverySeries.map(
      (results: Array<AggregatedResult>) => {
        return results[aliasIndex >= 0 ? aliasIndex : 0]?.data || [];
      },
    );
  }

  /*
   * The evaluation type the window is judged with - the same precedence
   * CompareCriteria compares with.
   */
  /*
   * Has No Data (Is Empty) and Has Data (Is Not Empty) on a metric: they
   * ask whether the window holds any data, not how large it is.
   */
  public static isDataPresenceFilter(
    filterType: FilterType | undefined,
  ): boolean {
    return (
      filterType === FilterType.IsEmpty || filterType === FilterType.IsNotEmpty
    );
  }

  private static isAllValues(criteriaFilter: CriteriaFilter): boolean {
    return (
      (criteriaFilter.evaluateOverTimeOptions?.evaluateOverTimeType ||
        criteriaFilter.metricMonitorOptions?.metricAggregationType) ===
      EvaluateOverTimeType.AllValues
    );
  }

  private static isAverage(criteriaFilter: CriteriaFilter): boolean {
    return (
      (criteriaFilter.evaluateOverTimeOptions?.evaluateOverTimeType ||
        criteriaFilter.metricMonitorOptions?.metricAggregationType) ===
      EvaluateOverTimeType.Average
    );
  }

  /*
   * Whether a criteria judges whether a series' data is fresh: "All Values"
   * (it must cover the window), "Average" (a series that stopped reporting
   * must not fire minutes later as its older healthy buckets age off the
   * window's trailing edge), and the forecasts (they stop once data stops
   * coming). Only these read when a series' data arrived, so the worker reads
   * arrivals only for a step that has one of them.
   */
  public static judgesFreshness(criteriaFilter: CriteriaFilter): boolean {
    if (MetricMonitorCriteria.isDataPresenceFilter(criteriaFilter.filterType)) {
      return false;
    }

    return (
      MetricMonitorCriteria.isAllValues(criteriaFilter) ||
      MetricMonitorCriteria.isAverage(criteriaFilter) ||
      CriteriaFilterUtil.isForecastFilterType(criteriaFilter.filterType)
    );
  }

  /*
   * Whether a series' newest data point must be close to the monitor's
   * newest data point, rather than to now, to count as fresh - for a series
   * whose arrivals were not read. One whose arrivals were is judged by when
   * its data last arrived instead (MetricWindowCoverage), whichever monitor
   * reads it: that tells a source that is late by design, or a collector
   * whose clock runs behind, from one that stopped.
   *
   * A Metrics monitor reads any metric, and some sources deliver theirs
   * minutes late by design: CloudWatch's polling receiver stamps each point
   * with its period's start and reads periods 10 minutes old, so its newest
   * point is 11 to 17 minutes old; Cloud Monitoring's arrives up to 9
   * minutes late (MessageQueueAlertTemplates, WINDOWS AND LATE SOURCES).
   * Measured against now, every series of such a monitor would look as if
   * it had stopped, and "All Values" would never match again. Measured
   * against the monitor's own newest data, a series that stopped while the
   * others kept reporting still waits.
   *
   * The infrastructure monitors (Kubernetes, Docker, Host and the rest)
   * read OneUptime's own collectors, which send what they read as they read
   * it. There a series whose data stopped coming has stopped - even every
   * series at once, when the agent went away - so they are measured
   * against now.
   */
  private static judgesFreshnessByNewestData(
    monitorStep: MonitorStep,
  ): boolean {
    return Boolean(monitorStep.data?.metricMonitor);
  }

  private static async isCriteriaInEffectFor(data: {
    isInEffect: IsCriteriaInEffect | undefined;
    seriesFingerprint: string | undefined;
  }): Promise<boolean> {
    if (!data.isInEffect) {
      return false;
    }

    return await data.isInEffect(data.seriesFingerprint);
  }

  /*
   * Why a series must wait, or null when it need not: its data covers the
   * window, or none of its data points carries a time to judge by (it is
   * then judged on its values, as before).
   */
  private static toWindowShortfall(
    shortfall: WindowCoverageShortfall | null,
  ): MetricWindowShortfall | null {
    switch (shortfall) {
      case WindowCoverageShortfall.StartsLate:
        return "StartsLate";
      case WindowCoverageShortfall.Hole:
        return "Hole";
      case WindowCoverageShortfall.Stale:
        return "Stale";
      default:
        return null;
    }
  }

  /*
   * "Namespace: payments | Deployment: api - " before a grouped series'
   * message, so the evaluation log says which series it is about. Empty for
   * an ungrouped monitor.
   */
  private static getSeriesPrefix(seriesLabels: JSONObject): string {
    const summary: string = SeriesLabelDisplay.buildInlineSummary(seriesLabels);

    return summary ? `${summary} - ` : "";
  }

  /**
   * Core evaluation loop: compare the samples for one metric series
   * against the criteria threshold. Builds the metric identity context,
   * identifies breaching samples, and assembles the human-readable
   * root-cause message. Factored out so `evaluateAllSeries` can invoke
   * it once per series without duplicating logic.
   */
  private static async evaluateOneSeries(input: {
    criteriaFilter: CriteriaFilter;
    aggregatedResults: Array<AggregatedResult>;
    queryConfigs: Array<MetricQueryConfigData>;
    formulaConfigs: Array<MetricFormulaConfigData>;
    seriesFingerprint: string | undefined;
    seriesLabels: JSONObject;
    projectId: { toString(): string } | undefined;
    nativeUnitsByMetricName?: { [key: string]: string } | undefined;
    // Null when the response does not say what window it read.
    window?: MetricEvaluationWindow | null | undefined;
    /*
     * How often the monitor's series report, for a series with too few data
     * points to show its own cadence (MetricWindowCoverage
     * .getMonitorIntervalMs); null when none shows one.
     */
    monitorIntervalMs?: number | null | undefined;
    /*
     * The newest data point of any of the monitor's series, when a series'
     * freshness is measured against it (judgesFreshnessByNewestData).
     */
    monitorNewestDataPointMs?: number | null | undefined;
    /*
     * When this series' data arrived, for the query or formula the criteria
     * compares, when the worker read it: its freshness is judged by that.
     */
    arrival?: MetricSeriesArrival | null | undefined;
    isInEffect?: IsCriteriaInEffect | undefined;
    baselineReads: BaselineReads;
    // The services a Metrics monitor reads, when it names any.
    telemetryServiceIds?: Array<ObjectID> | undefined;
    // The monitor narrows the query by attributes the query does not show.
    isNarrowedByMonitor?: boolean | undefined;
    // What the worker read each query with, in query order.
    queryAttributes?: Array<Dictionary<unknown> | undefined> | undefined;
    groupByAttributeKeys?: Array<string> | undefined;
    // How many series the monitor is split into, when it is.
    seriesCount?: number | undefined;
  }): Promise<MetricSeriesEvaluationResult> {
    const rawThreshold: number | null =
      CompareCriteria.convertMetricThresholdToNumber(
        input.criteriaFilter.value,
      );

    const metricAlias: string =
      input.criteriaFilter.metricMonitorOptions?.metricAlias || "";

    const metricAggregatedResult: Array<AggregatedResult> =
      input.aggregatedResults;

    // Resolve which query/formula the alias refers to.
    const resolvedAlias: ResolvedMetricAlias =
      MetricMonitorCriteria.resolveAlias({
        metricAlias,
        queryConfigs: input.queryConfigs,
        formulaConfigs: input.formulaConfigs,
      });

    let matchedQuery: MetricQueryConfigData | null = resolvedAlias.matchedQuery;
    const matchedFormula: MetricFormulaConfigData | null =
      resolvedAlias.matchedFormula;
    const aliasIndex: number = resolvedAlias.aliasIndex;

    /*
     * If no alias was configured or it didn't match anything, fall back to
     * the first aggregated result / query for a best-effort comparison.
     */
    const aggregatedResult: AggregatedResult | undefined =
      aliasIndex >= 0
        ? metricAggregatedResult[aliasIndex]
        : metricAggregatedResult[0];

    if (!matchedQuery && !matchedFormula && input.queryConfigs[0]) {
      matchedQuery = input.queryConfigs[0];
    }

    /*
     * Build the metric context regardless of whether the threshold breaches,
     * so the filter message can still reference the metric if needed.
     */
    const metricContext: MetricCriteriaContext =
      MetricMonitorCriteria.buildContext({
        matchedQuery,
        matchedFormula,
        metricAlias,
        criteriaFilter: input.criteriaFilter,
        queryConfigs: input.queryConfigs,
        formulaConfigs: input.formulaConfigs,
        nativeUnitsByMetricName: input.nativeUnitsByMetricName,
      });

    if (input.seriesFingerprint) {
      metricContext.seriesFingerprint = input.seriesFingerprint;
    }
    if (input.seriesLabels && Object.keys(input.seriesLabels).length > 0) {
      metricContext.seriesLabels = input.seriesLabels;
    }

    /*
     * Anomaly-detection branch. Skips the static threshold path entirely
     * and instead compares each sample to the rolling baseline for its
     * hour-of-week. Returns Learning state (no breach) when the baseline
     * is missing or unreliable — never raises an alert from a thin
     * baseline.
     */
    if (
      CriteriaFilterUtil.isAnomalyFilterType(input.criteriaFilter.filterType)
    ) {
      return await MetricMonitorCriteria.evaluateAnomaly({
        criteriaFilter: input.criteriaFilter,
        metricContext,
        aggregatedResult,
        seriesFingerprint: input.seriesFingerprint,
        seriesLabels: input.seriesLabels,
        projectId: input.projectId,
        nativeUnitsByMetricName: input.nativeUnitsByMetricName,
        baselineReads: input.baselineReads,
        window: input.window,
        telemetryServiceIds: input.telemetryServiceIds,
        isNarrowedByMonitor: input.isNarrowedByMonitor,
        scope: MetricMonitorCriteria.getBaselineScope({
          matchedQuery,
          queryIndex: Math.max(0, aliasIndex),
          queryAttributes: input.queryAttributes,
          groupByAttributeKeys: input.groupByAttributeKeys,
          seriesCount: input.seriesCount,
        }),
      });
    }

    /*
     * Has No Data / Has Data: whether the query sent anything in the
     * window at all - no threshold, no unit. An infrastructure monitor's
     * out-of-the-box criteria are these two (offline while its agent sends
     * nothing, online while it sends), so a value of 0 - no restarts, an
     * idle CPU - is data, and never reads as "offline".
     */
    if (
      MetricMonitorCriteria.isDataPresenceFilter(
        input.criteriaFilter.filterType,
      )
    ) {
      const sampleCount: number = (aggregatedResult?.data || []).length;
      const isMet: boolean =
        input.criteriaFilter.filterType === FilterType.IsEmpty
          ? sampleCount === 0
          : sampleCount > 0;

      metricContext.totalSamplesInWindow = sampleCount;

      let rootCause: string | null = null;

      if (isMet) {
        rootCause =
          sampleCount === 0
            ? `${MetricMonitorCriteria.getSeriesPrefix(input.seriesLabels)}No data received for ${metricContext.metricName} in the evaluation window.`
            : `${MetricMonitorCriteria.getSeriesPrefix(input.seriesLabels)}${metricContext.metricName} sent ${sampleCount} ${sampleCount === 1 ? "value" : "values"} in the evaluation window.`;
      }

      return {
        fingerprint: input.seriesFingerprint,
        labels: input.seriesLabels,
        rootCause: rootCause,
        context: metricContext,
      };
    }

    if (rawThreshold === null) {
      return {
        fingerprint: input.seriesFingerprint,
        labels: input.seriesLabels,
        rootCause: null,
        context: metricContext,
      };
    }

    /*
     * Sample values arrive already converted into the query's configured
     * display unit (legendUnit) — the upstream fetch step uses
     * MetricResultUnitConverter to normalize OpenTelemetry's native unit
     * into whatever the user picked. So `sampleUnit` here is that
     * legendUnit, and `thresholdUnit` is what the user typed into the
     * criteria threshold. When they differ we convert sample values from
     * legendUnit → thresholdUnit before comparing, so the alert message
     * reads in the unit the user actually chose for the threshold.
     */
    const sampleUnit: string | undefined = metricContext.unit || undefined;
    const thresholdUnit: string | undefined =
      input.criteriaFilter.metricMonitorOptions?.thresholdUnit || sampleUnit;

    const displayUnit: string | undefined = thresholdUnit;

    /*
     * Threshold is entered in thresholdUnit; keep the numeric value as-is
     * for comparison in that same unit.
     */
    const threshold: number = rawThreshold;

    const convertToDisplayUnit: (value: number) => number = (
      value: number,
    ): number => {
      if (!sampleUnit || !displayUnit || sampleUnit === displayUnit) {
        return value;
      }
      return MetricUnitUtil.convertToMetricUnit({
        value,
        fromUnit: sampleUnit,
        metricUnit: displayUnit,
      });
    };

    metricContext.unit = displayUnit || null;

    /*
     * A bucket with no value is no data point of the window (#11647): a Min
     * or Max of points that carry nothing to take it from. Compared, it was
     * read as 0. Left out, a window of only such buckets is no data, and the
     * no-data policy below decides what that means.
     */
    const samples: Array<AggregateModel> = (
      (aggregatedResult && aggregatedResult.data) ||
      []
    ).filter((sample: AggregateModel): boolean => {
      return CompareCriteria.isReading(sample.value);
    });

    /*
     * Respect the configured no-data policy. Without this guard, the
     * evaluator silently treats missing data as a value of 0 and can
     * trigger incidents for monitors that simply haven't received data.
     */
    if (samples.length === 0) {
      const policy: NoDataPolicy =
        input.criteriaFilter.metricMonitorOptions?.onNoDataPolicy ||
        NoDataPolicy.Ignore;

      if (policy === NoDataPolicy.Ignore) {
        return {
          fingerprint: input.seriesFingerprint,
          labels: input.seriesLabels,
          rootCause: null,
          context: metricContext,
        };
      }

      if (policy === NoDataPolicy.Trigger) {
        return {
          fingerprint: input.seriesFingerprint,
          labels: input.seriesLabels,
          rootCause: `No data received for ${metricContext.metricName} in the evaluation window — triggering per no-data policy.`,
          context: metricContext,
        };
      }

      // TreatAsZero: fall through to the comparator with value 0.
    }

    /*
     * Forecast: where the series' trend is headed, compared with the
     * threshold - not any value it has had. An empty window has no trend,
     * whatever the no-data policy says zero is.
     */
    if (
      CriteriaFilterUtil.isForecastFilterType(input.criteriaFilter.filterType)
    ) {
      return MetricMonitorCriteria.evaluateForecast({
        criteriaFilter: input.criteriaFilter,
        metricContext,
        samples,
        threshold,
        convertToDisplayUnit,
        displayUnit,
        metricDisplayName:
          matchedQuery?.metricAliasData?.title?.trim() ||
          matchedFormula?.metricAliasData?.title?.trim() ||
          metricContext.metricName,
        seriesFingerprint: input.seriesFingerprint,
        seriesLabels: input.seriesLabels,
        window: input.window,
        monitorNewestDataPointMs: input.monitorNewestDataPointMs,
        arrival: input.arrival,
      });
    }

    const numbersInDisplayUnit: Array<number> = samples.map(
      (d: AggregateModel) => {
        return convertToDisplayUnit(d.value);
      },
    );

    const finiteNumbers: Array<number> = numbersInDisplayUnit.filter(
      (n: number) => {
        return Number.isFinite(n);
      },
    );

    if (finiteNumbers.length > 0) {
      metricContext.sampleValueRange = {
        min: Math.min(...finiteNumbers),
        max: Math.max(...finiteNumbers),
      };
    }

    /*
     * A criteria that judges the window as ONE value - its Average, Sum,
     * Maximum or Minimum - compares that value with the threshold, never a
     * sample. Keep it, taken exactly as the comparison below takes it, so
     * what a reader is shown for this series is what was judged: the
     * restarts summed over 15 minutes, not the worst minute of them.
     */
    const windowAggregate: MetricWindowAggregate | undefined =
      MetricMonitorCriteria.getWindowAggregate({
        values: numbersInDisplayUnit,
        criteriaFilter: input.criteriaFilter,
      });

    if (windowAggregate) {
      metricContext.windowAggregate = windowAggregate;
    }

    const comparisonMessage: string | null =
      CompareCriteria.compareCriteriaNumbers({
        value: numbersInDisplayUnit.length > 0 ? numbersInDisplayUnit : 0,
        threshold: threshold,
        criteriaFilter: input.criteriaFilter,
        metricDisplayName:
          matchedQuery?.metricAliasData?.title?.trim() ||
          matchedFormula?.metricAliasData?.title?.trim() ||
          metricContext.metricName,
        unit: displayUnit,
        /*
         * Only a plain metric criteria has a real metric NAME —
         * metricContext.metricName is the formula expression when the
         * criteria targets a formula, and a formula ending in `_ratio`
         * would trip the fraction heuristic into a 100× render.
         */
        metricName: metricContext.isFormula
          ? undefined
          : metricContext.metricName,
      });

    if (!comparisonMessage) {
      return {
        fingerprint: input.seriesFingerprint,
        labels: input.seriesLabels,
        rootCause: null,
        context: metricContext,
      };
    }

    /*
     * "All Values over the past 15 minutes" says the condition held for
     * the whole 15 minutes, and Array.every() is true of a single data
     * point: a deployment that had existed for a minute matched "replica
     * shortfall for 15 minutes" off its first reading (issue #4793). So
     * every data point meeting the condition is not enough - they must
     * cover the window too. Until they do, the series waits: a brand-new
     * series, one that was gone and came back, one with a hole of more than
     * one missing data point, and one whose data went stale (on a Metrics
     * monitor: stopped while the monitor's other data kept coming - see
     * judgesFreshnessByNewestData). (A time range too short to hold two data
     * points of any series shows none of that: a lone data point inside it
     * is then taken for the window, as MetricWindowCoverage explains.)
     *
     * Only the first match waits. A series the criteria is already in
     * effect for (its alert or incident is open, or the monitor already has
     * its status) is judged on its data points as before, so a short gap in
     * a firing series' data neither resolves its alert nor opens it again a
     * window later; a reading that misses the condition still resolves it,
     * and a series whose data leaves the window entirely still goes away.
     *
     * If No Data keeps its documented meaning - a window with no data
     * points at all - so a window with some does not reach it.
     */
    /*
     * "All Values" must cover the whole window (StartsLate, Hole, Stale).
     * "Average" does NOT require full coverage — a brand-new series or one
     * with an earlier gap is averaged over what arrived — but it DOES reject
     * a series whose data went stale (stopped reporting). Otherwise, when a
     * pod or ephemeral resource stops reporting right after a brief bad
     * sample, its earlier healthy buckets age off the left edge of the
     * rolling window minutes later and the remaining stale sample(s) drag
     * the average across the threshold long after the resource was deleted.
     */
    const isAllValuesFilter: boolean = MetricMonitorCriteria.isAllValues(
      input.criteriaFilter,
    );
    const isAverageFilter: boolean = MetricMonitorCriteria.isAverage(
      input.criteriaFilter,
    );

    if (
      input.window &&
      samples.length > 0 &&
      (isAllValuesFilter || isAverageFilter)
    ) {
      const coverage: MetricWindowCoverageResult = MetricWindowCoverage.judge({
        window: input.window,
        samples: samples,
        monitorIntervalMs: input.monitorIntervalMs,
        monitorNewestDataPointMs: input.monitorNewestDataPointMs,
        arrival: input.arrival,
      });

      /*
       * Judged as far as its data reaches: when that is well short of now,
       * the root cause says how late its data arrives.
       */
      if (
        MetricWindowCoverage.isNotableLag({
          lagMs: coverage.lagMs,
          dataPointMs: coverage.dataPointMs,
        })
      ) {
        metricContext.dataLagMs = coverage.lagMs!;
      }

      const rawShortfall: WindowCoverageShortfall | null = isAllValuesFilter
        ? coverage.shortfall
        : coverage.shortfall === WindowCoverageShortfall.Stale
          ? WindowCoverageShortfall.Stale
          : null;

      const shortfall: MetricWindowShortfall | null =
        MetricMonitorCriteria.toWindowShortfall(rawShortfall);

      if (
        shortfall &&
        !(await MetricMonitorCriteria.isCriteriaInEffectFor({
          isInEffect: input.isInEffect,
          seriesFingerprint: input.seriesFingerprint,
        }))
      ) {
        metricContext.totalSamplesInWindow = samples.length;
        metricContext.windowWait = {
          message: `${MetricMonitorCriteria.getSeriesPrefix(input.seriesLabels)}${comparisonMessage.trim()} ${MetricWindowCoverage.describeWait(coverage)}`,
          waitingSeriesCount: 1,
          shortfall: shortfall,
          windowMs: coverage.windowEndMs - coverage.windowStartMs,
          coveredMs:
            coverage.runStartMs !== null && coverage.runEndMs !== null
              ? Math.max(0, coverage.runEndMs - coverage.runStartMs)
              : 0,
        };

        return {
          fingerprint: input.seriesFingerprint,
          labels: input.seriesLabels,
          rootCause: null,
          context: metricContext,
        };
      }
    }

    /*
     * Identify every sample that breached so the root cause can render a
     * timestamp/value table instead of a giant one-line list, and keep a
     * total count so we can say "N of M samples breached". Values are
     * stored in the display unit so they match the comparison message.
     */
    const breachingSamples: Array<{
      value: number;
      timestamp: Date;
      attributes: JSONObject;
      componentValues?: Array<MetricComponentValue>;
    }> = [];

    /*
     * For formulas, precompute an index from ISO-timestamp → value for
     * every component series so we can show what `a` and `b` were at
     * the moment the formula breached, without re-walking the arrays
     * inside the per-sample loop.
     */
    const componentValueLookup: Map<string, Map<string, number>> | null =
      matchedFormula
        ? MetricMonitorCriteria.buildComponentValueLookup({
            components: metricContext.components || [],
            queryConfigs: input.queryConfigs,
            formulaConfigs: input.formulaConfigs,
            metricAggregatedResult,
          })
        : null;

    for (const sample of samples) {
      const convertedValue: number = convertToDisplayUnit(sample.value);
      /*
       * A Sum criteria compares the window's total, so no sample breaches
       * its threshold on its own - a crash loop's five restarts in five
       * minutes have no sample above 1. Its samples are the ones that
       * added to the total: every one that is not 0.
       */
      const breaches: boolean =
        windowAggregate?.aggregation === "sum"
          ? Number.isFinite(convertedValue) && convertedValue !== 0
          : MetricMonitorCriteria.sampleBreaches(
              convertedValue,
              threshold,
              input.criteriaFilter.filterType,
            );
      if (breaches) {
        const entry: {
          value: number;
          timestamp: Date;
          attributes: JSONObject;
          componentValues?: Array<MetricComponentValue>;
        } = {
          value: convertedValue,
          timestamp: sample.timestamp,
          attributes: MetricMonitorCriteria.extractLabelAttributes(
            sample,
            input.seriesLabels,
          ),
        };

        if (componentValueLookup && metricContext.components) {
          entry.componentValues = MetricMonitorCriteria.resolveComponentValues({
            timestamp: sample.timestamp,
            components: metricContext.components,
            lookup: componentValueLookup,
          });
        }

        breachingSamples.push(entry);
      }
    }

    metricContext.totalSamplesInWindow = samples.length;

    if (breachingSamples.length > 0) {
      metricContext.breachingSample = breachingSamples[0];
      metricContext.breachingSamples = breachingSamples;
    }

    return {
      fingerprint: input.seriesFingerprint,
      labels: input.seriesLabels,
      rootCause: comparisonMessage,
      context: metricContext,
    };
  }

  /*
   * A forecast criteria on one series: fit the trend of its data points in
   * the window, follow it to the end of the horizon, and compare where it
   * ends up with the threshold (MetricForecast). It matches days before the
   * metric gets there, so the root cause says where the metric is headed
   * and when it gets there; a forecast that does not match says why in the
   * evaluation log.
   */
  private static evaluateForecast(input: {
    criteriaFilter: CriteriaFilter;
    metricContext: MetricCriteriaContext;
    samples: Array<AggregateModel>;
    // In the display unit.
    threshold: number;
    convertToDisplayUnit: (value: number) => number;
    displayUnit: string | undefined;
    metricDisplayName: string;
    seriesFingerprint: string | undefined;
    seriesLabels: JSONObject;
    window?: MetricEvaluationWindow | null | undefined;
    monitorNewestDataPointMs?: number | null | undefined;
    arrival?: MetricSeriesArrival | null | undefined;
  }): MetricSeriesEvaluationResult {
    const metricContext: MetricCriteriaContext = input.metricContext;
    const isAbove: boolean =
      input.criteriaFilter.filterType === FilterType.ForecastAbove;
    const horizonInHours: number = CriteriaFilterUtil.getForecastHorizonInHours(
      input.criteriaFilter,
    );

    const points: Array<MetricForecastPoint> = input.samples.map(
      (sample: AggregateModel): MetricForecastPoint => {
        return {
          timeMs: new Date(sample.timestamp).getTime(),
          value: input.convertToDisplayUnit(sample.value),
        };
      },
    );

    const pointTimes: Array<number> = points
      .map((point: MetricForecastPoint) => {
        return point.timeMs;
      })
      .filter((time: number) => {
        return Number.isFinite(time);
      });

    /*
     * A response that does not say what window it read (a payload from
     * before windows were recorded) is forecast over the span its data
     * covers, from its newest data point.
     */
    const windowStartMs: number =
      input.window?.startMs ??
      (pointTimes.length > 0 ? Math.min(...pointTimes) : 0);
    const windowEndMs: number =
      input.window?.endMs ??
      (pointTimes.length > 0 ? Math.max(...pointTimes) : 0);

    const dataPointMs: number | undefined = input.window
      ? MetricWindowCoverage.getDataPointMs(input.window)
      : undefined;

    const forecast: MetricForecastResult = MetricForecast.forecast({
      points,
      windowStartMs,
      windowEndMs,
      horizonMs: horizonInHours * HOUR_IN_MS,
      threshold: input.threshold,
      filterType: input.criteriaFilter.filterType!,
      dataPointMs: dataPointMs,
      /*
       * With the series' arrivals, its freshness is judged by when its data
       * last arrived; how old its newest data point is is measured by the
       * window's end.
       */
      freshnessReferenceMs:
        !input.arrival && typeof input.monitorNewestDataPointMs === "number"
          ? input.monitorNewestDataPointMs
          : undefined,
      arrival: input.arrival
        ? {
            sinceNewestArrivalMs: input.arrival.sinceNewestArrivalMs,
            arrivalIntervalMs: input.arrival.arrivalIntervalMs,
          }
        : undefined,
    });

    if (
      input.arrival &&
      MetricWindowCoverage.isNotableLag({
        lagMs: input.arrival.lagMs,
        dataPointMs: dataPointMs || 0,
      })
    ) {
      metricContext.dataLagMs = input.arrival.lagMs;
    }

    const finiteValues: Array<number> = points
      .map((point: MetricForecastPoint) => {
        return point.value;
      })
      .filter((value: number) => {
        return Number.isFinite(value);
      });

    if (finiteValues.length > 0) {
      metricContext.sampleValueRange = {
        min: Math.min(...finiteValues),
        max: Math.max(...finiteValues),
      };
    }

    metricContext.totalSamplesInWindow = input.samples.length;

    const details: MetricForecastDetails = {
      state: forecast.state,
      direction: isAbove ? "above" : "below",
      threshold: input.threshold,
      horizonInHours: horizonInHours,
      windowMs: Math.max(0, windowEndMs - windowStartMs),
      sampleCount: forecast.sampleCount,
      historyMs: forecast.historyMs,
      requiredHistoryMs: forecast.requiredHistoryMs,
      sinceNewestMs: forecast.sinceNewestMs,
      currentValue: forecast.currentValue,
      projectedValue: forecast.projectedValue,
      slopePerDay: forecast.slopePerDay,
      reachesThresholdInMs: forecast.reachesThresholdInMs,
    };

    metricContext.forecast = details;

    const message: string = `${MetricMonitorCriteria.getSeriesPrefix(input.seriesLabels)}${MetricMonitorCriteria.describeForecast(
      {
        details,
        metricDisplayName: input.metricDisplayName,
        formatValue: (value: number): string => {
          return MetricValueFormatter.format({
            value: value,
            unit: input.displayUnit,
            metricName: metricContext.isFormula
              ? undefined
              : metricContext.metricName,
          });
        },
      },
    )}`;

    if (!forecast.isMet) {
      details.message = message;
    }

    return {
      fingerprint: input.seriesFingerprint,
      labels: input.seriesLabels,
      rootCause: forecast.isMet ? message : null,
      context: metricContext,
    };
  }

  /*
   * A forecast in words. Matched: "Disk Used (%) is forecast to be 96.4% in
   * 7 days, above the 90% threshold. Over the last 7 days it has been rising
   * 1.5% a day: at that rate it reaches 90% in about 2 days." Not matched,
   * the same forecast and what the condition needs; not forecast, why.
   */
  public static describeForecast(input: {
    details: MetricForecastDetails;
    metricDisplayName: string;
    formatValue: (value: number) => string;
  }): string {
    const { details, metricDisplayName, formatValue } = input;
    const window: string = MetricWindowCoverage.describeDuration(
      details.windowMs,
    );
    const threshold: string = formatValue(details.threshold);

    if (details.state === "Learning") {
      if (details.sampleCount === 0) {
        return `${metricDisplayName} has no data in the last ${window} to forecast from.`;
      }

      return `${metricDisplayName} is not forecast yet: its data covers ${MetricWindowCoverage.describeDuration(
        details.historyMs,
      )} of the last ${window}, and a forecast needs at least half of it.`;
    }

    if (details.state === "Stale") {
      return `${metricDisplayName} is not forecast: its newest value is ${MetricWindowCoverage.describeDuration(
        details.sinceNewestMs,
      )} old.`;
    }

    const horizon: string = MetricMonitorCriteria.describeHorizon(
      details.horizonInHours,
    );
    const projected: string = formatValue(details.projectedValue ?? 0);
    const forecast: string = `${metricDisplayName} is forecast to be ${projected} in ${horizon}`;
    const isMet: boolean =
      details.direction === "above"
        ? (details.projectedValue ?? 0) > details.threshold
        : (details.projectedValue ?? 0) < details.threshold;

    if (!isMet) {
      return `${forecast}, from its trend over the last ${window}. The condition requires the forecast to be ${details.direction} the ${threshold} threshold.`;
    }

    /*
     * A horizon under a day reads its trend by the hour: a queue that grows
     * 40 messages an hour, not 960 a day.
     */
    const byHour: boolean = details.horizonInHours < 24;
    const rate: number = (details.slopePerDay ?? 0) / (byHour ? 24 : 1);
    const per: string = byHour ? "an hour" : "a day";
    const trend: string =
      rate > 0
        ? `rising ${formatValue(rate)} ${per}`
        : rate < 0
          ? `falling ${formatValue(-rate)} ${per}`
          : "flat";

    let message: string = `${forecast}, ${details.direction} the ${threshold} threshold.`;

    if (
      typeof details.reachesThresholdInMs === "number" &&
      details.reachesThresholdInMs > 0
    ) {
      message += ` Over the last ${window} it has been ${trend}: at that rate it reaches ${threshold} in about ${MetricWindowCoverage.describeDuration(
        details.reachesThresholdInMs,
      )}.`;
    } else {
      message += ` Its trend over the last ${window} puts it at ${formatValue(
        details.currentValue ?? 0,
      )} now, ${trend}.`;
    }

    return message;
  }

  // 1 hour, 12 hours, 1 day, 7 days.
  private static describeHorizon(hours: number): string {
    if (hours >= 24 && hours % 24 === 0) {
      const days: number = hours / 24;
      return `${days} ${days === 1 ? "day" : "days"}`;
    }

    return `${hours} ${hours === 1 ? "hour" : "hours"}`;
  }

  private static buildComponentValueLookup(input: {
    components: Array<MetricComponent>;
    queryConfigs: Array<MetricQueryConfigData>;
    formulaConfigs: Array<MetricFormulaConfigData>;
    metricAggregatedResult: Array<AggregatedResult>;
  }): Map<string, Map<string, number>> {
    // Map of alias -> (isoTimestamp -> value)
    const lookup: Map<string, Map<string, number>> = new Map();

    for (const component of input.components) {
      const queryIdx: number = input.queryConfigs.findIndex(
        (q: MetricQueryConfigData) => {
          return (
            (q.metricAliasData?.metricVariable || "").toLowerCase() ===
            component.alias
          );
        },
      );

      let resultIndex: number = -1;
      if (queryIdx >= 0) {
        resultIndex = queryIdx;
      } else {
        const formulaIdx: number = input.formulaConfigs.findIndex(
          (fc: MetricFormulaConfigData) => {
            return (
              (fc.metricAliasData?.metricVariable || "").toLowerCase() ===
              component.alias
            );
          },
        );
        if (formulaIdx >= 0) {
          resultIndex = input.queryConfigs.length + formulaIdx;
        }
      }

      if (resultIndex < 0) {
        continue;
      }

      const series: AggregatedResult | undefined =
        input.metricAggregatedResult[resultIndex];
      if (!series) {
        continue;
      }

      const timestampMap: Map<string, number> = new Map();
      for (const row of series.data) {
        const iso: string = MetricMonitorCriteria.toIsoTimestamp(row.timestamp);
        timestampMap.set(iso, row.value);
      }
      lookup.set(component.alias, timestampMap);
    }

    return lookup;
  }

  /*
   * What each variable of a formula was at one of the formula's data points.
   * A query with no point there was read as 0 by the formula: the formula
   * has a value at a time only where every variable has a point, or is a
   * query counting what happened, which counted nothing there
   * (MetricZeroFill) - so the root cause says it was 0, the value the
   * formula was worked out with. A formula's value at a time is always
   * there when a formula of it has one.
   */
  private static resolveComponentValues(input: {
    timestamp: Date | string;
    components: Array<MetricComponent>;
    lookup: Map<string, Map<string, number>>;
  }): Array<MetricComponentValue> {
    const iso: string = MetricMonitorCriteria.toIsoTimestamp(input.timestamp);
    return input.components.map((component: MetricComponent) => {
      const series: Map<string, number> | undefined = input.lookup.get(
        component.alias,
      );
      const value: number | undefined = series ? series.get(iso) : undefined;
      return {
        alias: component.alias,
        value:
          typeof value === "number"
            ? value
            : series && !component.isFormula && !series.has(iso)
              ? 0
              : null,
      };
    });
  }

  private static toIsoTimestamp(value: Date | string): string {
    const date: Date = value instanceof Date ? value : new Date(value);
    return isNaN(date.getTime()) ? String(value) : date.toISOString();
  }

  /*
   * The words a sentence names each window aggregate by. Any Value and All
   * Values judge every sample, so they have none.
   */
  private static readonly WINDOW_AGGREGATIONS: Partial<
    Record<EvaluateOverTimeType, MetricWindowAggregation>
  > = {
    [EvaluateOverTimeType.Average]: "average",
    [EvaluateOverTimeType.Sum]: "sum",
    [EvaluateOverTimeType.MaximumValue]: "maximum",
    [EvaluateOverTimeType.MunimumValue]: "minimum",
  };

  /*
   * The one value a criteria compares with its threshold when it judges
   * the window at once, or undefined when it judges each sample (Any
   * Value, All Values). The same evaluation type, with the same
   * precedence, and the same reduction as
   * CompareCriteria.compareCriteriaNumbers, over the same display-unit
   * values; an empty window is compared as 0 (the Treat as Zero no-data
   * policy). Undefined too when that value is not a number, which no
   * comparison passes.
   */
  public static getWindowAggregate(input: {
    values: Array<number>;
    criteriaFilter: CriteriaFilter;
  }): MetricWindowAggregate | undefined {
    const evaluationType: EvaluateOverTimeType | undefined =
      input.criteriaFilter.evaluateOverTimeOptions?.evaluateOverTimeType ||
      input.criteriaFilter.metricMonitorOptions?.metricAggregationType;
    const aggregation: MetricWindowAggregation | undefined = evaluationType
      ? MetricMonitorCriteria.WINDOW_AGGREGATIONS[evaluationType]
      : undefined;

    if (!aggregation) {
      return undefined;
    }

    const reduced: Array<number> = CompareCriteria.reduceWindow({
      values: input.values.length > 0 ? input.values : [0],
      evaluationType: evaluationType,
    });
    const value: number | undefined = reduced[0];

    if (typeof value !== "number" || !Number.isFinite(value)) {
      return undefined;
    }

    return {
      aggregation: aggregation,
      value: value,
      sampleCount: input.values.length,
    };
  }

  private static sampleBreaches(
    value: number,
    threshold: number,
    filterType: FilterType | undefined,
  ): boolean {
    switch (filterType) {
      case FilterType.GreaterThan:
        return value > threshold;
      case FilterType.GreaterThanOrEqualTo:
        return value >= threshold;
      case FilterType.LessThan:
        return value < threshold;
      case FilterType.LessThanOrEqualTo:
        return value <= threshold;
      case FilterType.EqualTo:
        return value === threshold;
      case FilterType.NotEqualTo:
        return value !== threshold;
      default:
        return false;
    }
  }

  private static extractLabelAttributes(
    sample: AggregateModel,
    seriesLabels?: JSONObject | undefined,
  ): JSONObject {
    /*
     * AggregatedModel has a string index signature that holds group-by
     * attributes alongside `timestamp` and `value`. Strip the known keys
     * to get the label dictionary.
     */
    const labels: JSONObject = {};
    for (const key of Object.keys(sample)) {
      if (key === "timestamp" || key === "value" || key === "attributes") {
        continue;
      }
      const v: unknown = (sample as unknown as JSONObject)[key];
      if (v === undefined || v === null) {
        continue;
      }
      writeOwnValue(labels, key, v as JSONObject[string]);
    }

    /*
     * Grouped rows carry their labels NESTED under `attributes` — both
     * MetricService.aggregateBy with groupByAttributeKeys and the
     * infrastructure monitors' raw-scan path return them that way. The
     * map used to be copied through as a single `attributes` label, which
     * the Breaching Samples list rendered as "`attributes`:
     * `[object Object]`".
     *
     * The raw scan nests EVERY datapoint attribute of the bucket's first
     * row, not just the grouped ones, so when the series labels are known
     * only those keys are lifted out: they are what identifies the series.
     * A formula's rows carry no attributes at all, so each key falls back
     * to the series' own label — every sample of a series belongs to it.
     */
    const nested: unknown = (sample as unknown as JSONObject)["attributes"];
    const nestedAttributes: JSONObject =
      nested && typeof nested === "object" && !Array.isArray(nested)
        ? (nested as JSONObject)
        : {};

    if (nested !== undefined && nested !== null && typeof nested !== "object") {
      // A flat label that happens to be called `attributes`.
      labels["attributes"] = nested as JSONObject[string];
    }

    const labelKeys: Array<string> = Object.keys(seriesLabels || {});
    const keys: Array<string> =
      labelKeys.length > 0 ? labelKeys : Object.keys(nestedAttributes);

    /*
     * Own keys only, read and written: a series may be grouped by an
     * attribute named constructor or toString. `key in labels` is true for
     * every name an object inherits, so such a label was never lifted out,
     * and a plain read of a sample without it found the inherited method.
     */
    for (const key of keys) {
      if (Object.prototype.hasOwnProperty.call(labels, key)) {
        continue;
      }

      const v: unknown =
        readOwnValue(nestedAttributes, key) ?? readOwnValue(seriesLabels, key);

      if (v === undefined || v === null || v === "" || typeof v === "object") {
        continue;
      }

      writeOwnValue(labels, key, v as JSONObject[string]);
    }

    return labels;
  }

  private static buildContext(input: {
    matchedQuery: MetricQueryConfigData | null;
    matchedFormula: MetricFormulaConfigData | null;
    metricAlias: string;
    criteriaFilter: CriteriaFilter;
    queryConfigs: Array<MetricQueryConfigData>;
    formulaConfigs: Array<MetricFormulaConfigData>;
    nativeUnitsByMetricName?: { [key: string]: string } | undefined;
  }): MetricCriteriaContext {
    const q: MetricQueryConfigData | null = input.matchedQuery;
    const f: MetricFormulaConfigData | null = input.matchedFormula;

    const metricName: string =
      (q?.metricQueryData?.filterData?.metricName as string | undefined) ||
      f?.metricFormulaData?.metricFormula ||
      q?.metricAliasData?.title ||
      f?.metricAliasData?.title ||
      "Metric";

    /*
     * Prefer the legendUnit the user picked, but fall back to the
     * metric's native unit (loaded from MetricType by the worker). The
     * fallback matters for ratio metrics like system.filesystem.utilization,
     * whose native unit is OTel's dimensionless "1" — without it, a "%"
     * threshold can't be compared against the raw [0, 1] samples.
     */
    const rawMetricName: string | undefined =
      (q?.metricQueryData?.filterData?.metricName as string | undefined) ||
      undefined;
    const nativeUnitFromMap: string | undefined = rawMetricName
      ? input.nativeUnitsByMetricName?.[rawMetricName.toLowerCase()]
      : undefined;

    const unit: string | null =
      (q?.metricAliasData?.legendUnit as string | undefined) ||
      (f?.metricAliasData?.legendUnit as string | undefined) ||
      nativeUnitFromMap ||
      null;

    const aggregationType: MetricsAggregationType | null =
      (q?.metricQueryData?.filterData?.aggegationType as
        | MetricsAggregationType
        | undefined) || null;

    const filterAttributes: JSONObject =
      (q?.metricQueryData?.filterData?.attributes as JSONObject | undefined) ||
      {};

    const groupBy: Array<string> = q?.metricQueryData?.groupBy
      ? Object.keys(q.metricQueryData.groupBy as Record<string, unknown>)
      : [];

    /*
     * Include user-selected attribute keys as part of the groupBy view
     * so the root-cause block shows "Grouped By: host.name" not just the
     * raw columns ClickHouse was asked to partition on.
     */
    const groupByAttributeKeys: Array<string> =
      q?.metricQueryData?.groupByAttributeKeys || [];
    const allGroupBy: Array<string> = Array.from(
      new Set([...groupBy, ...groupByAttributeKeys]),
    );

    const components: Array<MetricComponent> | undefined = f
      ? MetricMonitorCriteria.buildFormulaComponents({
          formulaConfig: f,
          queryConfigs: input.queryConfigs,
          formulaConfigs: input.formulaConfigs,
          nativeUnitsByMetricName: input.nativeUnitsByMetricName,
        })
      : undefined;

    const displayName: string | undefined =
      MetricMonitorCriteria.getAliasDisplayName({
        aliasData: q?.metricAliasData || f?.metricAliasData,
        metricAlias: input.metricAlias,
      });

    return {
      metricName,
      alias: input.metricAlias,
      ...(displayName ? { displayName } : {}),
      unit,
      aggregationType,
      isFormula: Boolean(f),
      formulaExpression: f?.metricFormulaData?.metricFormula,
      filterAttributes,
      groupBy: allGroupBy,
      timeWindowMinutes:
        input.criteriaFilter.evaluateOverTimeOptions?.timeValueInMinutes,
      ...(components && components.length > 0 ? { components } : {}),
    };
  }

  /**
   * The human legend of a query or formula, or undefined when it is empty
   * or just repeats the alias. The shipped templates title every single
   * query with its own alias ("container_restarts"), which is not a name
   * worth promoting over the metric name; the ratio templates give their
   * formula a real legend ("Node Memory Utilization (%)").
   */
  public static getAliasDisplayName(input: {
    aliasData: MetricAliasData | undefined;
    metricAlias: string;
  }): string | undefined {
    const candidates: Array<string | undefined> = [
      input.aliasData?.legend,
      input.aliasData?.title,
    ];

    for (const candidate of candidates) {
      const trimmed: string = (candidate || "").trim();

      if (
        trimmed &&
        trimmed.toLowerCase() !== input.metricAlias.trim().toLowerCase()
      ) {
        return trimmed;
      }
    }

    return undefined;
  }

  /**
   * Resolve the variables the formula references to their source
   * query/formula definitions so the root cause can label each
   * component column with its metric name and native unit.
   */
  private static buildFormulaComponents(input: {
    formulaConfig: MetricFormulaConfigData;
    queryConfigs: Array<MetricQueryConfigData>;
    formulaConfigs: Array<MetricFormulaConfigData>;
    nativeUnitsByMetricName?: { [key: string]: string } | undefined;
  }): Array<MetricComponent> {
    const formula: string =
      input.formulaConfig.metricFormulaData?.metricFormula || "";
    const referenced: Array<string> =
      MetricFormulaEvaluator.getReferencedVariables(formula);

    const components: Array<MetricComponent> = [];
    const seen: Set<string> = new Set<string>();

    for (const alias of referenced) {
      const normalizedAlias: string = alias.toLowerCase();
      if (seen.has(normalizedAlias)) {
        continue;
      }
      seen.add(normalizedAlias);

      const queryMatch: MetricQueryConfigData | undefined =
        input.queryConfigs.find((q: MetricQueryConfigData) => {
          return (
            (q.metricAliasData?.metricVariable || "").toLowerCase() ===
            normalizedAlias
          );
        });

      if (queryMatch) {
        const name: string =
          (queryMatch.metricQueryData?.filterData?.metricName as
            | string
            | undefined) ||
          queryMatch.metricAliasData?.title ||
          normalizedAlias;
        /*
         * A component's values are in its legendUnit when it has one (the
         * worker converted them), and in the metric's own unit when it
         * does not — the ratio templates leave both sides unconverted, so
         * `used_mem` and `alloc_mem` are bytes. Without the fallback those
         * printed as bare 12-digit numbers under a formula that read
         * "88.82%".
         */
        const rawMetricName: string | undefined =
          (queryMatch.metricQueryData?.filterData?.metricName as
            | string
            | undefined) || undefined;
        const nativeUnit: string | undefined = rawMetricName
          ? input.nativeUnitsByMetricName?.[rawMetricName.toLowerCase()]
          : undefined;
        components.push({
          alias: normalizedAlias,
          name,
          unit: queryMatch.metricAliasData?.legendUnit || nativeUnit || null,
          isFormula: false,
        });
        continue;
      }

      const formulaMatch: MetricFormulaConfigData | undefined =
        input.formulaConfigs.find((fc: MetricFormulaConfigData) => {
          return (
            (fc.metricAliasData?.metricVariable || "").toLowerCase() ===
            normalizedAlias
          );
        });

      if (formulaMatch) {
        const name: string =
          formulaMatch.metricAliasData?.title ||
          formulaMatch.metricFormulaData?.metricFormula ||
          normalizedAlias;
        components.push({
          alias: normalizedAlias,
          name,
          unit: formulaMatch.metricAliasData?.legendUnit || null,
          isFormula: true,
        });
      }
    }

    return components;
  }

  /**
   * Evaluate one series against an anomaly criterion. For each sample
   * in the eval window we look up the baseline for its hour-of-week,
   * read from the days before it (MetricHourBaseline), and mark the
   * sample as breaching when it falls outside the configured direction.
   *
   * Returns no breach when:
   *   - The criterion has no metric name (formulas are not supported in
   *     v1 — we'd need to baseline the formula's output series too).
   *   - The projectId is missing (defensive — should never happen for
   *     metric monitors).
   *   - The baseline is missing or unreliable (cold-start). The
   *     metricContext.anomalyBaseline.state surfaces "Learning" so the
   *     UI can explain why nothing fired. That includes a query no table
   *     holds the data points of (MetricHourBaseline.getSource).
   */
  private static async evaluateAnomaly(input: {
    criteriaFilter: CriteriaFilter;
    metricContext: MetricCriteriaContext;
    aggregatedResult: AggregatedResult | undefined;
    seriesFingerprint: string | undefined;
    seriesLabels: JSONObject;
    projectId: { toString(): string } | undefined;
    nativeUnitsByMetricName?: { [key: string]: string } | undefined;
    baselineReads: BaselineReads;
    window?: MetricEvaluationWindow | null | undefined;
    telemetryServiceIds?: Array<ObjectID> | undefined;
    isNarrowedByMonitor?: boolean | undefined;
    scope?: MetricBaselineScope | undefined;
  }): Promise<MetricSeriesEvaluationResult> {
    const { criteriaFilter, metricContext } = input;

    const noBreach: () => MetricSeriesEvaluationResult = () => {
      return {
        fingerprint: input.seriesFingerprint,
        labels: input.seriesLabels,
        rootCause: null,
        context: metricContext,
      };
    };

    /*
     * Formulas don't carry a baselined metric name (the formula itself
     * is the "metric") — skip rather than misattribute. A future phase
     * can baseline formula output series.
     */
    if (metricContext.isFormula) {
      metricContext.anomalyBaseline = {
        state: "Learning",
        mean: 0,
        stddev: 0,
        expectedHigh: 0,
        expectedLow: 0,
        sigmaCount: 0,
        sampleCount: 0,
        hourOfWeek: -1,
        windowDays: 0,
      };
      return noBreach();
    }

    if (!input.projectId) {
      return noBreach();
    }

    // A bucket with no value is no data point, as on a threshold (#11647).
    const samples: Array<AggregateModel> = (
      (input.aggregatedResult && input.aggregatedResult.data) ||
      []
    ).filter((sample: AggregateModel): boolean => {
      return CompareCriteria.isReading(sample.value);
    });
    if (samples.length === 0) {
      const policy: NoDataPolicy =
        criteriaFilter.metricMonitorOptions?.onNoDataPolicy ||
        NoDataPolicy.Ignore;
      if (policy === NoDataPolicy.Trigger) {
        return {
          fingerprint: input.seriesFingerprint,
          labels: input.seriesLabels,
          rootCause: `No data received for ${metricContext.metricName} in the evaluation window — triggering per no-data policy.`,
          context: metricContext,
        };
      }
      return noBreach();
    }

    const sensitivity: AnomalyDetectionSensitivity =
      (criteriaFilter.metricMonitorOptions?.anomalyDetection?.sensitivity as
        | AnomalyDetectionSensitivity
        | undefined) || AnomalyDetectionSensitivity.Medium;
    const sigmaCount: number =
      MetricBaselineServiceClass.sigmaForSensitivity(sensitivity);
    const windowDays: number | undefined =
      criteriaFilter.metricMonitorOptions?.anomalyDetection?.windowDays;
    const minSamples: number | undefined =
      criteriaFilter.metricMonitorOptions?.anomalyDetection?.minSamples;

    /*
     * Look up baselines per distinct hour of the eval window. A 5-min
     * window almost always covers a single hour, but windows that straddle
     * the hour boundary need both baselines, and a window of weeks holds an
     * hour of the week once a week. Each is held to the days before its own,
     * which is yesterday for an hour that ended at midnight. A data point too
     * old for the rollup to reach behind it has no baseline and is skipped,
     * and the newest of its hour are still judged.
     */
    const hoursInWindow: Map<string, HourJudged> = new Map();
    for (const sample of samples) {
      const ts: Date =
        sample.timestamp instanceof Date
          ? sample.timestamp
          : new Date(sample.timestamp);
      if (!isNaN(ts.getTime())) {
        const key: string = MetricMonitorCriteria.getBaselineKey(ts);
        const hour: HourJudged | undefined = hoursInWindow.get(key);

        if (!hour || ts < hour.judgedAt) {
          hoursInWindow.set(key, {
            hourOfWeek: MetricBaselineServiceClass.computeHourOfWeek(ts),
            judgedAt: ts,
          });
        }
      }
    }

    if (hoursInWindow.size === 0) {
      return noBreach();
    }

    /*
     * The baseline is aggregated from the raw stored values, so it is in
     * the metric's NATIVE unit — but the samples were already converted
     * into the query's legendUnit by the worker. Rescale the baseline
     * into the sample unit before anything compares against it or
     * renders it; otherwise a "By" baseline read as "MB" puts the mean a
     * million times too high — AnomalouslyHigh can never fire,
     * AnomalouslyLow fires on every sample, and the root cause prints
     * the mean in TB.
     */
    const baselineUnit: string | undefined =
      input.nativeUnitsByMetricName?.[metricContext.metricName.toLowerCase()];

    const aggregationType: MetricsAggregationType =
      metricContext.aggregationType || MetricsAggregationType.Avg;

    // The window sets how long the query's data points are.
    const interval: AggregationInterval = input.window
      ? AggregationIntervalUtil.getAggregationIntervalForWindow({
          startDate: new Date(input.window.startMs),
          endDate: new Date(input.window.endMs),
        })
      : AggregationInterval.Minute;

    const query: MetricBaselineQuery = {
      aggregationType,
      isNarrowedByAttributes: input.scope
        ? Object.keys(input.scope.attributes).length > 0 ||
          input.scope.groupByAttributeKeys.length > 0
        : Boolean(input.isNarrowedByMonitor) ||
          Object.keys(metricContext.filterAttributes).length > 0 ||
          metricContext.groupBy.length > 0,
      interval,
      scope: input.scope,
      windowInMs: input.window
        ? input.window.endMs - input.window.startMs
        : undefined,
    };

    const baselineByHour: Map<string, BaselineSummary> = new Map();
    for (const [key, hour] of hoursInWindow) {
      const reading: Promise<MetricSeriesBaselines> =
        input.baselineReads.get(key) ||
        MetricMonitorCriteria.readBaselines({
          projectId: input.projectId.toString(),
          metricName: metricContext.metricName,
          hourOfWeek: hour.hourOfWeek,
          judgedAt: hour.judgedAt,
          windowDays,
          minSamples,
          // Empty is what a monitor that reads every service holds.
          primaryEntityId: input.telemetryServiceIds,
          query,
        });

      input.baselineReads.set(key, reading);

      const baseline: BaselineSummary | null =
        MetricBaselineServiceClass.getSeriesBaseline({
          baselines: await reading,
          seriesFingerprint: input.seriesFingerprint,
        });

      if (baseline && baseline.isReliable) {
        baselineByHour.set(
          key,
          MetricMonitorCriteria.convertBaselineToUnit({
            baseline,
            fromUnit: baselineUnit,
            toUnit: metricContext.unit || undefined,
          }),
        );
      }
    }

    if (baselineByHour.size === 0) {
      // Cold-start: surface state but don't fire.
      const firstHour: number = Array.from(hoursInWindow.values())[0]!
        .hourOfWeek;
      metricContext.anomalyBaseline = {
        state: "Learning",
        mean: 0,
        stddev: 0,
        expectedHigh: 0,
        expectedLow: 0,
        sigmaCount,
        sampleCount: 0,
        hourOfWeek: firstHour,
        windowDays:
          windowDays || MetricBaselineServiceClass.DEFAULT_WINDOW_DAYS,
      };
      return noBreach();
    }

    /*
     * Walk every sample, compare to its hour's baseline. The first
     * breaching sample produces the root-cause string and seeds
     * metricContext.anomalyBaseline; remaining breaches accumulate
     * into breachingSamples for the incident render.
     */
    const breachingSamples: Array<{
      value: number;
      timestamp: Date;
      attributes: JSONObject;
    }> = [];

    let firstBreach: {
      sample: AggregateModel;
      baseline: BaselineSummary;
      sigma: number;
    } | null = null;

    for (const sample of samples) {
      const ts: Date =
        sample.timestamp instanceof Date
          ? sample.timestamp
          : new Date(sample.timestamp);
      if (isNaN(ts.getTime())) {
        continue;
      }
      const baseline: BaselineSummary | undefined = baselineByHour.get(
        MetricMonitorCriteria.getBaselineKey(ts),
      );
      if (!baseline) {
        continue;
      }

      const band: BaselineBand | null = MetricBaselineServiceClass.getBand({
        baseline,
        sigmaCount,
      });
      if (!band) {
        // Zero-variance baseline → we'd alert on every sample. Skip.
        continue;
      }

      const observedSigma: number =
        baseline.stddev > 0
          ? (sample.value - baseline.mean) / baseline.stddev
          : sample.value - baseline.mean;

      const breaches: boolean = MetricMonitorCriteria.anomalyBreaches(
        sample.value,
        band.expectedHigh,
        MetricMonitorCriteria.canReadLow({
          aggregationType,
          time: ts,
          window: input.window,
          interval,
        })
          ? band.expectedLow
          : -Infinity,
        criteriaFilter.filterType,
      );

      if (breaches) {
        breachingSamples.push({
          value: sample.value,
          timestamp: ts,
          attributes: MetricMonitorCriteria.extractLabelAttributes(
            sample,
            input.seriesLabels,
          ),
        });
        if (!firstBreach) {
          firstBreach = { sample, baseline, sigma: observedSigma };
        }
      }
    }

    metricContext.totalSamplesInWindow = samples.length;

    if (!firstBreach) {
      // No breach. Mark Normal so the UI can show "baseline ready".
      const firstBaseline: BaselineSummary = Array.from(
        baselineByHour.values(),
      )[0]!;
      metricContext.anomalyBaseline = {
        state: "Normal",
        mean: firstBaseline.mean,
        stddev: firstBaseline.stddev,
        expectedHigh: firstBaseline.mean + sigmaCount * firstBaseline.stddev,
        expectedLow: firstBaseline.mean - sigmaCount * firstBaseline.stddev,
        sigmaCount,
        sampleCount: firstBaseline.sampleCount,
        hourOfWeek: firstBaseline.hourOfWeek,
        windowDays: firstBaseline.windowDays,
      };
      return noBreach();
    }

    const baseline: BaselineSummary = firstBreach.baseline;
    const anomaly: MetricAnomalyBaseline = {
      state: "Anomalous",
      mean: baseline.mean,
      stddev: baseline.stddev,
      expectedHigh: baseline.mean + sigmaCount * baseline.stddev,
      expectedLow: baseline.mean - sigmaCount * baseline.stddev,
      sigmaCount,
      sampleCount: baseline.sampleCount,
      hourOfWeek: baseline.hourOfWeek,
      windowDays: baseline.windowDays,
      observedValue: firstBreach.sample.value,
      ...(baseline.stddev > 0 ? { observedSigma: firstBreach.sigma } : {}),
    };
    metricContext.anomalyBaseline = anomaly;

    metricContext.breachingSample = breachingSamples[0];
    metricContext.breachingSamples = breachingSamples;

    const direction: string =
      criteriaFilter.filterType === FilterType.AnomalouslyHigh
        ? "above"
        : criteriaFilter.filterType === FilterType.AnomalouslyLow
          ? "below"
          : firstBreach.sigma >= 0
            ? "above"
            : "below";

    const sigmaAbs: number = Math.abs(firstBreach.sigma);

    /*
     * Same rendering as the breaching-samples list and the comparison
     * sentence — an anomaly on a memory metric reads "1.07 GB", not
     * "1073741824.000 By". σ is a count of standard deviations, not a
     * quantity in the metric's unit, so it stays a bare number; the
     * standard deviation itself is in the metric's unit and does not.
     */
    const inMetricUnit: (value: number) => string = (value: number): string => {
      return MetricValueFormatter.format({
        value: value,
        unit: metricContext.unit,
        // Formula expressions are not metric names — see the guard above.
        metricName: metricContext.isFormula
          ? undefined
          : metricContext.metricName,
      });
    };

    // A baseline with no spread has no σ to count: it held one value.
    const rootCause: string =
      baseline.stddev > 0
        ? `${metricContext.metricName} value ${inMetricUnit(firstBreach.sample.value)} ` +
          `is ${sigmaAbs.toFixed(2)}σ ${direction} the same-hour baseline ` +
          `(mean ${inMetricUnit(baseline.mean)}, σ ${inMetricUnit(baseline.stddev)}, ` +
          `${baseline.sampleCount} samples over ${baseline.windowDays} days, sensitivity ${sensitivity}).`
        : `${metricContext.metricName} value ${inMetricUnit(firstBreach.sample.value)} ` +
          `is ${direction} the same-hour baseline, which held at ${inMetricUnit(baseline.mean)} ` +
          `for all ${baseline.sampleCount} samples over ${baseline.windowDays} days (sensitivity ${sensitivity}).`;

    return {
      fingerprint: input.seriesFingerprint,
      labels: input.seriesLabels,
      rootCause,
      context: metricContext,
    };
  }

  /*
   * What narrows a query, as far as it can be read back. The worker says what
   * it read each query with, a group by whole columns has no series a read
   * could hand back, and past a number of series a read costs too much.
   * Undefined when it cannot be: such a query keeps the baseline that says
   * nothing of them.
   */
  private static getBaselineScope(data: {
    matchedQuery: MetricQueryConfigData | null;
    queryIndex: number;
    queryAttributes: Array<Dictionary<unknown> | undefined> | undefined;
    groupByAttributeKeys: Array<string> | undefined;
    seriesCount: number | undefined;
  }): MetricBaselineScope | undefined {
    if (
      !data.queryAttributes ||
      (data.seriesCount || 0) > METRIC_BASELINE_MAX_SERIES ||
      Object.keys(data.matchedQuery?.metricQueryData?.groupBy || {}).length > 0
    ) {
      return undefined;
    }

    return {
      attributes: data.queryAttributes[data.queryIndex] || {},
      groupByAttributeKeys: data.groupByAttributeKeys || [],
    };
  }

  // A query with a scope is read a series at a time, and any other as one.
  private static async readBaselines(
    request: MetricBaselineRequest & { query: MetricBaselineQuery },
  ): Promise<MetricSeriesBaselines> {
    if (request.query.scope && request.query.isNarrowedByAttributes) {
      return await MetricBaselineService.getSeriesBaselines(request);
    }

    return {
      series: new Map<string, BaselineSummary>(),
      fallback: await MetricBaselineService.getBaseline(request),
    };
  }

  /*
   * Whether a data point can be judged too low. A Sum or a Count is what has
   * arrived so far, so one that is not all there reads low whatever the metric
   * does: the first of a window starts before it, the newest is still filling,
   * and the one before that may still have data on the way. So only a bucket
   * inside the window with a whole bucket after it is judged low. It can be
   * judged high at any time: all it can do is grow.
   */
  private static canReadLow(data: {
    aggregationType: MetricsAggregationType;
    time: Date;
    window: MetricEvaluationWindow | null | undefined;
    interval: AggregationInterval;
  }): boolean {
    if (
      !data.window ||
      (data.aggregationType !== MetricsAggregationType.Sum &&
        data.aggregationType !== MetricsAggregationType.Count)
    ) {
      return true;
    }

    const bucketMs: number = AggregationIntervalUtil.getAggregationIntervalMs(
      data.interval,
    );

    return (
      data.time.getTime() >= data.window.startMs &&
      data.time.getTime() + 2 * bucketMs <= data.window.endMs
    );
  }

  // Which baseline judges a data point: that of its hour on its own day.
  private static getBaselineKey(time: Date): string {
    return `${MetricBaselineServiceClass.computeHourOfWeek(time)} ${MetricHourBaseline.toDayText(time)}`;
  }

  /**
   * Rescale every quantity in a baseline from one unit into another.
   * Every supported unit family converts by a pure multiplier (no
   * offsets), so the spread terms (stddev, MAD) scale by the same
   * factor as the location terms. When the units match, either is
   * missing, or they aren't convertible, the baseline is returned
   * unchanged — the same pass-through the worker applies to samples.
   */
  private static convertBaselineToUnit(input: {
    baseline: BaselineSummary;
    fromUnit: string | undefined;
    toUnit: string | undefined;
  }): BaselineSummary {
    const { baseline, fromUnit, toUnit } = input;

    if (!fromUnit || !toUnit || fromUnit === toUnit) {
      return baseline;
    }

    const convert: (value: number) => number = (value: number): number => {
      return MetricUnitUtil.convertToMetricUnit({
        value,
        fromUnit,
        metricUnit: toUnit,
      });
    };

    return {
      ...baseline,
      mean: convert(baseline.mean),
      stddev: convert(baseline.stddev),
      median: convert(baseline.median),
      p95: convert(baseline.p95),
      minObserved: convert(baseline.minObserved),
      maxObserved: convert(baseline.maxObserved),
      ...(baseline.mad !== undefined ? { mad: convert(baseline.mad) } : {}),
    };
  }

  private static anomalyBreaches(
    value: number,
    expectedHigh: number,
    expectedLow: number,
    filterType: FilterType | undefined,
  ): boolean {
    switch (filterType) {
      case FilterType.AnomalouslyHigh:
        return value > expectedHigh;
      case FilterType.AnomalouslyLow:
        return value < expectedLow;
      case FilterType.Anomalous:
        return value > expectedHigh || value < expectedLow;
      default:
        return false;
    }
  }
}
