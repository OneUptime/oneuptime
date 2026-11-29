import { LIMIT_PER_PROJECT } from "../../../../Types/Database/LimitMax";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import {
  CriteriaFilter,
  CriteriaFilterUtil,
  EvaluateOverTimeOptions,
  EvaluateOverTimeType,
  FilterType,
  NoDataPolicy,
} from "../../../../Types/Monitor/CriteriaFilter";
import ObjectID from "../../../../Types/ObjectID";
import Metric from "../../../../Models/AnalyticsModels/Metric";
import MonitorMetricTypeUtil from "../../../../Utils/Monitor/MonitorMetricType";
import MonitorMetricType from "../../../../Types/Monitor/MonitorMetricType";
import MonitorStepSeries, {
  MONITOR_STEP_ID_ATTRIBUTE,
  MonitorStepSeriesScope,
} from "../../../../Types/Monitor/MonitorStepSeries";
import MetricService, {
  MonitorCheckAttributeFilter,
  MonitorCheckCondition,
  MonitorWindowAggregate,
} from "../../../Services/MetricService";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import Includes from "../../../../Types/BaseDatabase/Includes";
import BadDataException from "../../../../Types/Exception/BadDataException";
import CronTab from "../../CronTab";
import MonitoringIntervalUtil from "../../../../Utils/Monitor/MonitoringIntervalUtil";
import logger from "../../Logger";
import WindowCoverage from "./WindowCoverage";
import CompareCriteria from "./CompareCriteria";
import { CriteriaFilterMatchHistoryReads } from "./CriteriaFilterMatchHistory";

/**
 * Outcome of trying to turn an "evaluate over time" filter into a value the
 * comparators can act on.
 */
export enum OverTimeEvaluationStatus {
  /** The filter is not configured to evaluate over time at all. */
  NotConfigured = "NotConfigured",
  /**
   * No metric series backs this CheckOn, so there is nothing to look back
   * over. Callers keep their historical behaviour (compare the value that
   * arrived with this check) rather than silently never firing.
   */
  Unsupported = "Unsupported",
  /**
   * The window is usable and `value` holds every sample in it (for
   * All Values / Any Value) or the aggregate (for Average / Sum / Min / Max).
   */
  Evaluated = "Evaluated",
  /**
   * The window is empty, still filling up, or could not be read. The filter
   * cannot be judged yet — what happens next is up to the no-data policy.
   */
  InsufficientData = "InsufficientData",
}

export interface OverTimeEvaluation {
  status: OverTimeEvaluationStatus;
  value: Array<number | boolean> | number | boolean | undefined;
  /** Number of samples the window returned. */
  sampleCount: number;
  /** Why the window was judged insufficient. Null otherwise. */
  noDataReason: string | null;
  /**
   * True when InsufficientData was caused by the metric read failing rather
   * than by a genuinely empty or partial window. A read failure must never
   * be reported as a breach, whatever the no-data policy says.
   */
  isReadError: boolean;
}

/**
 * What the calling criteria evaluator should do with an over-time filter.
 *
 * `earlyReturn` set means the filter has already been decided and the
 * evaluator must return that result verbatim - crucially WITHOUT falling
 * back to the value that arrived with this single check. That fallback was
 * the reason "All values over the last 5 minutes" fired off one bad probe.
 */
export interface OverTimeCriteriaValue {
  earlyReturn: { result: string | null } | null;
  value: Array<number | boolean> | number | boolean | undefined;
}

export default class EvaluateOverTime {
  /**
   * Resolve an "evaluate over time" criteria filter into the value its
   * comparator should use, applying the filter's no-data policy.
   *
   * This is the single entry point every monitor-type criteria evaluator
   * uses. It exists so the "window has no usable data" decision is made in
   * exactly one place: previously each evaluator did
   * `overTimeValue || <value from this check>`, which quietly turned every
   * over-time filter into an instantaneous one whenever the window came back
   * empty.
   *
   * Deliberately not span-decorated: this runs for every criteria filter on
   * every check and the vast majority return at the guard below without
   * doing any work. evaluateOverTime, which issues the metric read, carries
   * the span instead.
   */
  public static async getOverTimeValueForCriteriaFilter(data: {
    projectId: ObjectID;
    monitorId: ObjectID;
    criteriaFilter: CriteriaFilter;
    miscData?: JSONObject | undefined;
    /** Monitor's monitoringInterval cron. Used to size the expected window. */
    monitoringInterval?: string | undefined;
    /*
     * The rows of the series the step being judged reads (MonitorStepSeries,
     * #10906): a step of a monitor with several reads its own checks alone.
     * Every evaluator hands on what it was given, so the key is required;
     * undefined, from a caller judging no step, reads every row.
     */
    stepScope: MonitorStepSeriesScope | undefined;
    /*
     * The windows read for the probe result being judged
     * (OverTimeWindowReads): its own evaluation and the probe agreement
     * pass read each window once, as of one moment. Read here when not
     * given.
     */
    windowReads?: OverTimeWindowReads | undefined;
  }): Promise<OverTimeCriteriaValue> {
    /*
     * Every criteria evaluator calls this for every filter, so the common
     * case - a filter that does not evaluate over time - returns before any
     * of the machinery below runs.
     */
    if (
      !data.criteriaFilter.evaluateOverTime ||
      !data.criteriaFilter.evaluateOverTimeOptions
    ) {
      return {
        earlyReturn: null,
        value: undefined,
      };
    }

    const evaluation: OverTimeEvaluation = await this.evaluateOverTime({
      projectId: data.projectId,
      monitorId: data.monitorId,
      criteriaFilter: data.criteriaFilter,
      miscData: data.miscData,
      monitoringInterval: data.monitoringInterval,
      stepScope: data.stepScope,
      windowReads: data.windowReads,
    });

    if (
      evaluation.status === OverTimeEvaluationStatus.NotConfigured ||
      evaluation.status === OverTimeEvaluationStatus.Unsupported
    ) {
      // Historical behaviour: the caller compares this check's own value.
      return {
        earlyReturn: null,
        value: undefined,
      };
    }

    if (evaluation.status === OverTimeEvaluationStatus.Evaluated) {
      return {
        earlyReturn: null,
        value: evaluation.value,
      };
    }

    // InsufficientData - the no-data policy decides.
    const policy: NoDataPolicy = evaluation.isReadError
      ? NoDataPolicy.Ignore
      : data.criteriaFilter.evaluateOverTimeOptions?.onNoDataPolicy ||
        NoDataPolicy.Ignore;

    if (policy === NoDataPolicy.Trigger) {
      return {
        earlyReturn: {
          result:
            `${data.criteriaFilter.checkOn} has no data over the last ${data.criteriaFilter.evaluateOverTimeOptions?.timeValueInMinutes} minutes. ${evaluation.noDataReason || ""}`.trim(),
        },
        value: undefined,
      };
    }

    if (policy === NoDataPolicy.TreatAsZero) {
      /*
       * Zero for numeric series, and its boolean equivalent (false) for the
       * boolean series, whose samples evaluateOverTime maps 1 -> true.
       */
      return {
        earlyReturn: null,
        value: CriteriaFilterUtil.isBooleanSeries(data.criteriaFilter.checkOn)
          ? [false]
          : [0],
      };
    }

    // NoDataPolicy.Ignore - the filter simply does not fire yet.
    logger.debug(
      `Over time filter for ${data.criteriaFilter.checkOn} not evaluated: ${evaluation.noDataReason}`,
    );

    return {
      earlyReturn: { result: null },
      value: undefined,
    };
  }

  /**
   * Read the evaluation window and decide whether it can back the filter.
   */
  @CaptureSpan()
  public static async evaluateOverTime(data: {
    projectId: ObjectID;
    monitorId: ObjectID;
    criteriaFilter: CriteriaFilter;
    miscData?: JSONObject | undefined;
    monitoringInterval?: string | undefined;
    // The step's rows of the series (MonitorStepSeries); every row when not given.
    stepScope?: MonitorStepSeriesScope | undefined;
    /*
     * The windows read for the probe result being judged; the window ends at
     * their moment. Read here, ending now, when not given.
     */
    windowReads?: OverTimeWindowReads | undefined;
  }): Promise<OverTimeEvaluation> {
    const evaluateOverTimeOptions: EvaluateOverTimeOptions | undefined =
      data.criteriaFilter.evaluateOverTimeOptions;

    if (!data.criteriaFilter.evaluateOverTime || !evaluateOverTimeOptions) {
      return {
        status: OverTimeEvaluationStatus.NotConfigured,
        value: undefined,
        sampleCount: 0,
        noDataReason: null,
        isReadError: false,
      };
    }

    /*
     * Resolved from the whole filter, not from the CheckOn alone: a Database
     * Metric filter names its series in databaseMonitorOptions.metricType, so
     * the CheckOn-only lookup would return null for every one of them and
     * silently downgrade the filter to an instantaneous comparison.
     */
    const metricName: MonitorMetricType | null =
      MonitorMetricTypeUtil.getMonitorMetricTypeByCriteriaFilterOrNull(
        data.criteriaFilter,
      );

    if (!metricName) {
      /*
       * Nothing writes a series for this CheckOn, so there is no history to
       * look back over. Say so instead of throwing - the callers used to
       * swallow that throw and silently compare the instantaneous value.
       */
      return {
        status: OverTimeEvaluationStatus.Unsupported,
        value: undefined,
        sampleCount: 0,
        noDataReason: `${data.criteriaFilter.checkOn} is not recorded as a metric, so it cannot be evaluated over time.`,
        isReadError: false,
      };
    }

    /*
     * The dashboard persists the dropdown's string value while Terraform and
     * the API send a number, so coerce before doing arithmetic with it.
     */
    const windowInMinutes: number =
      Number(evaluateOverTimeOptions.timeValueInMinutes) || 0;

    if (windowInMinutes <= 0) {
      return {
        status: OverTimeEvaluationStatus.InsufficientData,
        value: undefined,
        sampleCount: 0,
        noDataReason: "No evaluation window configured.",
        isReadError: false,
      };
    }

    /*
     * Every window judged for one probe result ends at the same moment: its
     * own evaluation's and the probe agreement pass's, so they read - and
     * judge - the same rows.
     */
    const windowReads: OverTimeWindowReads =
      data.windowReads || new OverTimeWindowReads();
    const now: Date = windowReads.now;
    const windowStart: Date = OneUptimeDate.addRemoveMinutes(
      now,
      -windowInMinutes,
    );

    const isBooleanSeries: boolean = CriteriaFilterUtil.isBooleanSeries(
      data.criteriaFilter.checkOn,
    );

    /*
     * A boolean series saved with Average / Sum / Maximum / Minimum is judged
     * as All Values. Reducing it would hand the True / False comparators a
     * number such as 0.6, which matches neither, so the filter never fired.
     */
    const effectiveType: EvaluateOverTimeType | undefined =
      CriteriaFilterUtil.getEffectiveEvaluateOverTimeType(data.criteriaFilter);

    /*
     * A window that counts its checks, and a comparison with the previous
     * check, are judged by the criteria evaluator before any monitor type's
     * evaluator asks for a value here (CheckWindowCounts,
     * PreviousCheckComparison). A caller that asks anyway gets the strictest
     * reading of the window, All Values, never a count read as a value.
     */
    const evaluateOverTimeType: EvaluateOverTimeType | undefined =
      CriteriaFilterUtil.isCountedWindowType(effectiveType) ||
      effectiveType === EvaluateOverTimeType.PreviousCheck
        ? EvaluateOverTimeType.AllValues
        : effectiveType;

    const configuredIntervalInSeconds: number | null =
      this.getConfiguredSamplingIntervalInSeconds(data.monitoringInterval);

    const includeWidestGap: boolean =
      evaluateOverTimeType === EvaluateOverTimeType.AllValues &&
      configuredIntervalInSeconds === null;

    const percentile: number | undefined =
      evaluateOverTimeType === EvaluateOverTimeType.Percentile
        ? CriteriaFilterUtil.getPercentile(data.criteriaFilter)
        : undefined;

    const condition: MonitorCheckCondition | undefined =
      !isBooleanSeries &&
      (evaluateOverTimeType === EvaluateOverTimeType.AllValues ||
        evaluateOverTimeType === EvaluateOverTimeType.AnyValue)
        ? this.getConditionForSql(data.criteriaFilter, evaluateOverTimeType)
        : undefined;

    let aggregate: MonitorWindowAggregate;

    try {
      /*
       * Push avg / sum / min / max / quantile / countIf / min(time) /
       * max(time) into ClickHouse SQL instead of fetching up to 10,000 raw
       * rows into Node.js (#10823, #11746). Evaluates the ENTIRE window even
       * when it holds more than 10,000 checks and returns one row.
       */
      aggregate = await windowReads.getAggregate({
        projectId: data.projectId,
        monitorId: data.monitorId,
        metricName: metricName,
        windowStart: windowStart,
        /*
         * The step's own rows (#10906): a monitor checking a fast page and a
         * slow one averages, and waits on, each page's checks alone.
         */
        attributes: EvaluateOverTime.getWindowAttributes({
          miscData: data.miscData,
          stepScope: data.stepScope,
        }),
        percentile: percentile,
        condition: condition,
        includeWidestGap: includeWidestGap,
      });
    } catch (err) {
      logger.error(
        `Error in getting over time value for ${data.criteriaFilter.checkOn}`,
      );
      logger.error(err);

      return {
        status: OverTimeEvaluationStatus.InsufficientData,
        value: undefined,
        sampleCount: 0,
        noDataReason: "The metric store could not be read.",
        isReadError: true,
      };
    }

    if (
      !aggregate ||
      aggregate.sampleCount <= 0 ||
      aggregate.minValue === null ||
      aggregate.maxValue === null
    ) {
      return {
        status: OverTimeEvaluationStatus.InsufficientData,
        value: undefined,
        sampleCount: 0,
        noDataReason: `No data was recorded for ${data.criteriaFilter.checkOn} in the last ${windowInMinutes} minutes.`,
        isReadError: false,
      };
    }

    /*
     * "All Values" is the only evaluation type that claims something about
     * the WHOLE window, so it is the only one that needs the whole window to
     * be there. Array.every() is trivially true on a single sample, which is
     * exactly how one bad probe used to satisfy
     * "all values over the last 5 minutes".
     *
     * "Any Value" fires on a single breaching sample by design, and the
     * aggregates (Average / Sum / Min / Max / Percentile) are meaningful over
     * a partial window, so they are left alone.
     */
    if (evaluateOverTimeType === EvaluateOverTimeType.AllValues) {
      const isCovered: boolean = this.isAggregateWindowCovered({
        windowStart: windowStart,
        windowEnd: now,
        aggregate: aggregate,
        configuredIntervalInSeconds: configuredIntervalInSeconds,
      });

      if (!isCovered) {
        return {
          status: OverTimeEvaluationStatus.InsufficientData,
          value: undefined,
          sampleCount: aggregate.sampleCount,
          noDataReason: `Only ${aggregate.sampleCount} data point(s) recorded so far - not enough to cover the last ${windowInMinutes} minutes.`,
          isReadError: false,
        };
      }
    }

    if (
      evaluateOverTimeType === EvaluateOverTimeType.AnyValue ||
      evaluateOverTimeType === EvaluateOverTimeType.AllValues
    ) {
      return {
        status: OverTimeEvaluationStatus.Evaluated,
        value: this.toQuantifiedRepresentativeValues({
          aggregate: aggregate,
          isBooleanSeries: isBooleanSeries,
          condition: condition,
        }),
        sampleCount: aggregate.sampleCount,
        noDataReason: null,
        isReadError: false,
      };
    }

    return {
      status: OverTimeEvaluationStatus.Evaluated,
      value: this.getAggregateValueByEvaluationType({
        aggregate: aggregate,
        evaluateOverTimeType: evaluateOverTimeType!,
      }),
      sampleCount: aggregate.sampleCount,
      noDataReason: null,
      isReadError: false,
    };
  }

  private static getConditionForSql(
    criteriaFilter: CriteriaFilter,
    evaluateOverTimeType: EvaluateOverTimeType,
  ): MonitorCheckCondition | undefined {
    const threshold: number | null = CompareCriteria.convertToNumber(
      criteriaFilter.value,
    );

    if (threshold === null || !Number.isFinite(threshold)) {
      return undefined;
    }

    if (criteriaFilter.filterType === FilterType.EqualTo) {
      return { comparison: "eq", threshold: threshold };
    }

    if (criteriaFilter.filterType === FilterType.NotEqualTo) {
      return { comparison: "ne", threshold: threshold };
    }

    /*
     * For AllValues with ordering operators (>, >=, <, <=), [minValue, maxValue]
     * decides the quantifier AND carries the exact reporting range, while
     * sharing the exact same aggregate read key with Average/Min/Max/Sum on
     * the same window. For AnyValue, push the comparison into SQL countIf /
     * minIf / maxIf so notifications report the exact matching count and range
     * (e.g. "1 of 3 readings").
     */
    if (evaluateOverTimeType !== EvaluateOverTimeType.AnyValue) {
      return undefined;
    }

    switch (criteriaFilter.filterType) {
      case FilterType.GreaterThan:
        return { comparison: "gt", threshold: threshold };
      case FilterType.GreaterThanOrEqualTo:
        return { comparison: "gte", threshold: threshold };
      case FilterType.LessThan:
        return { comparison: "lt", threshold: threshold };
      case FilterType.LessThanOrEqualTo:
        return { comparison: "lte", threshold: threshold };
      default:
        return undefined;
    }
  }

  /*
   * Turns a 1-row ClickHouse window aggregate into a compact representative
   * array (1 or 2 elements) whose `every()` and `some()` comparisons under
   * CompareCriteria are mathematically equivalent to evaluating all N rows in
   * the window, annotated via WeakMap with the exact total/match counts and
   * matching min/max for human-readable summaries:
   *   - Boolean series (0/1): [true], [false], or [false, true].
   *   - Equality / inequality / AnyValue with SQL countIf: reflects matchCount
   *     vs sampleCount using observed boundary values.
   *   - AllValues ordering comparisons (>, >=, <, <=): [minValue, maxValue]
   *     (or [minValue] when equal) decides every/some identically to all N rows.
   */
  private static toQuantifiedRepresentativeValues(data: {
    aggregate: MonitorWindowAggregate;
    isBooleanSeries: boolean;
    condition: MonitorCheckCondition | undefined;
  }): Array<number | boolean> {
    const minValue: number = data.aggregate.minValue!;
    const maxValue: number = data.aggregate.maxValue!;
    const sampleCount: number = data.aggregate.sampleCount;

    if (data.isBooleanSeries) {
      const hasTrue: boolean = maxValue >= 1;
      const hasFalse: boolean = minValue < 1;

      const values: Array<boolean> =
        hasTrue && hasFalse ? [false, true] : [hasTrue];

      return CompareCriteria.attachWindowSeriesSummary(values, {
        totalCount: sampleCount,
      });
    }

    let values: Array<number>;

    if (data.condition && data.aggregate.matchCount !== null) {
      const threshold: number = data.condition.threshold;
      const matchCount: number = data.aggregate.matchCount;

      if (
        data.condition.comparison === "eq" ||
        data.condition.comparison === "ne"
      ) {
        const nonThresholdWitness: number =
          minValue !== threshold ? minValue : maxValue;

        if (data.condition.comparison === "eq") {
          if (matchCount >= sampleCount) {
            values = [threshold];
          } else if (matchCount <= 0) {
            values = minValue === maxValue ? [minValue] : [minValue, maxValue];
          } else {
            values = [threshold, nonThresholdWitness];
          }
        } else if (matchCount >= sampleCount) {
          values = minValue === maxValue ? [minValue] : [minValue, maxValue];
        } else if (matchCount <= 0) {
          values = [threshold];
        } else {
          values = [threshold, nonThresholdWitness];
        }
      } else {
        values = minValue === maxValue ? [minValue] : [minValue, maxValue];
      }

      return CompareCriteria.attachWindowSeriesSummary(values, {
        totalCount: sampleCount,
        matchCount: matchCount,
        matchMin: data.aggregate.matchMinValue ?? undefined,
        matchMax: data.aggregate.matchMaxValue ?? undefined,
      });
    }

    values = minValue === maxValue ? [minValue] : [minValue, maxValue];

    return CompareCriteria.attachWindowSeriesSummary(values, {
      totalCount: sampleCount,
    });
  }

  private static getAggregateValueByEvaluationType(data: {
    aggregate: MonitorWindowAggregate;
    evaluateOverTimeType: EvaluateOverTimeType;
  }): number {
    switch (data.evaluateOverTimeType) {
      case EvaluateOverTimeType.Percentile:
        return data.aggregate.quantileValue ?? NaN;
      case EvaluateOverTimeType.Average:
        return data.aggregate.avgValue ?? 0;
      case EvaluateOverTimeType.MaximumValue:
        return data.aggregate.maxValue ?? 0;
      case EvaluateOverTimeType.MunimumValue:
        return data.aggregate.minValue ?? 0;
      case EvaluateOverTimeType.Sum:
        return data.aggregate.sumValue ?? 0;
      default:
        return 0;
    }
  }

  private static getConfiguredSamplingIntervalInSeconds(
    monitoringInterval?: string | undefined,
  ): number | null {
    return CronTab.getIntervalInSeconds(
      MonitoringIntervalUtil.toCronOrNull(monitoringInterval) ||
        monitoringInterval,
    );
  }

  private static isAggregateWindowCovered(data: {
    windowStart: Date;
    windowEnd: Date;
    aggregate: MonitorWindowAggregate;
    configuredIntervalInSeconds: number | null;
  }): boolean {
    if (data.aggregate.sampleCount <= 0) {
      return false;
    }

    const firstMs: number | null = data.aggregate.firstAt
      ? data.aggregate.firstAt.getTime()
      : null;
    const lastMs: number | null = data.aggregate.lastAt
      ? data.aggregate.lastAt.getTime()
      : null;

    if (
      firstMs === null ||
      lastMs === null ||
      !Number.isFinite(firstMs) ||
      !Number.isFinite(lastMs)
    ) {
      return data.aggregate.sampleCount > 1;
    }

    let intervalInSeconds: number | null = data.configuredIntervalInSeconds;

    if (intervalInSeconds === null) {
      if (
        data.aggregate.sampleCount >= 2 &&
        data.aggregate.widestGapMs !== null &&
        Number.isFinite(data.aggregate.widestGapMs) &&
        data.aggregate.widestGapMs > 0
      ) {
        intervalInSeconds = data.aggregate.widestGapMs / 1000;
      } else {
        return false;
      }
    }

    return WindowCoverage.judge({
      windowStartMs: data.windowStart.getTime(),
      windowEndMs: data.windowEnd.getTime(),
      readingTimesMs: [firstMs, lastMs],
      intervalMs: intervalInSeconds * 1000,
    }).isCovered;
  }

  /*
   * The attributes a window's rows are read by: the series' own (a disk's
   * path), and the step's (MonitorStepSeries) - the step's id, or on a
   * monitor with one step its id or none. Empty when there are none.
   *
   * Each is a value, or a list of values (Includes), as the evaluators
   * hand them; a value of none is no filter. Anything else is refused
   * rather than read as its text, which would match no row.
   */
  public static getWindowAttributes(data: {
    miscData?: JSONObject | undefined;
    stepScope?: MonitorStepSeriesScope | undefined;
  }): MonitorCheckAttributeFilter {
    const attributes: MonitorCheckAttributeFilter = {};

    for (const [key, value] of Object.entries(data.miscData || {})) {
      if (value === undefined || value === null) {
        continue;
      }

      if (value instanceof Includes) {
        attributes[key] = (value.values || []).map(
          (item: string | ObjectID | number): string => {
            return String(item);
          },
        );
        continue;
      }

      if (
        typeof value === "string" ||
        typeof value === "number" ||
        typeof value === "boolean"
      ) {
        attributes[key] = String(value);
        continue;
      }

      throw new BadDataException(
        `A monitor's window is read by attribute values, not by ${key}'s ${typeof value}.`,
      );
    }

    if (data.stepScope) {
      attributes[MONITOR_STEP_ID_ATTRIBUTE] =
        MonitorStepSeries.getAttributeValues(data.stepScope);
    }

    return attributes;
  }

  /**
   * The rows one monitor series holds over a window, newest first: what an
   * over-time filter reads. The series filters above read their window
   * through it, and so do the filters judged from their match history
   * (CriteriaFilterMatchHistory), so the two cannot drift apart in how they
   * read one. One lean read of the rows' time and value
   * (MetricService.readMonitorWindowRows), at most LIMIT_PER_PROJECT of them:
   * a read cut at that limit leaves out the oldest rows rather than any.
   *
   * `readAttributeKeys` also reads those attributes of each row, for a
   * caller that splits one read between the probes that wrote it.
   */
  public static async readWindowRows(data: {
    projectId: ObjectID;
    monitorId: ObjectID;
    metricName: string;
    windowStart: Date;
    windowEnd: Date;
    attributes?: MonitorCheckAttributeFilter | undefined;
    readAttributeKeys?: Array<string> | undefined;
  }): Promise<Array<Metric>> {
    return await MetricService.readMonitorWindowRows({
      projectId: data.projectId,
      monitorId: data.monitorId,
      metricName: data.metricName,
      windowStart: data.windowStart,
      windowEnd: data.windowEnd,
      attributes: data.attributes,
      readAttributeKeys: data.readAttributeKeys,
      limit: LIMIT_PER_PROJECT,
    });
  }

  /**
   * How far apart consecutive samples are expected to be, in seconds.
   *
   * The monitor's own schedule is authoritative when we have it. Otherwise
   * infer it from the data: the widest gap actually observed between
   * consecutive samples is the longest wait the window has demonstrated, so
   * it is the safest estimate of the cadence.
   *
   * Public so a filter judged from its match history
   * (CriteriaFilterMatchHistory) measures its checks against the same
   * cadence.
   */
  public static getSamplingIntervalInSeconds(data: {
    monitoringInterval?: string | undefined;
    sortedSampleTimes: Array<number>;
  }): number | null {
    /*
     * Through the normalizer first: a monitor storing "5m" has a perfectly
     * well-defined cadence, and treating it as "cadence unknown" made
     * over-time windows fall back to guessing from the data.
     */
    const configuredIntervalInSeconds: number | null =
      CronTab.getIntervalInSeconds(
        MonitoringIntervalUtil.toCronOrNull(data.monitoringInterval) ||
          data.monitoringInterval,
      );

    if (configuredIntervalInSeconds !== null) {
      return configuredIntervalInSeconds;
    }

    if (data.sortedSampleTimes.length < 2) {
      return null;
    }

    let widestGapInSeconds: number = 0;

    for (let i: number = 1; i < data.sortedSampleTimes.length; i++) {
      const gapInSeconds: number =
        (data.sortedSampleTimes[i]! - data.sortedSampleTimes[i - 1]!) / 1000;

      if (gapInSeconds > widestGapInSeconds) {
        widestGapInSeconds = gapInSeconds;
      }
    }

    if (widestGapInSeconds <= 0) {
      return null;
    }

    return widestGapInSeconds;
  }
}

/**
 * The over-time windows read while one probe result is judged. Its own
 * evaluation reads each over-time filter's window, and the probe agreement
 * pass judges every other probe's last check again (MonitorResource), which
 * read the same window of the same series once more for each probe: a
 * monitor checked from five probes with two over-time filters read ten
 * windows a result, fifty a minute. They are one read each here, handed to
 * every filter, evaluation and probe that asks for the same window of the
 * same series and attributes, as of the moment this instance was made - so
 * every check of the result is judged on the same rows. A read that fails
 * fails for each of them, and is not sent again.
 */
export class OverTimeWindowReads {
  public readonly now: Date;

  private readonly reads: Map<string, Promise<Array<Metric>>>;

  private readonly aggregateReads: Map<string, Promise<MonitorWindowAggregate>>;

  /*
   * The over-time windows of each probe result being handled, beside its
   * match histories: whatever shares those reads - the check's own
   * evaluation and the probe agreement pass - shares these, as of the same
   * moment.
   */
  private static readonly byMatchHistoryReads: WeakMap<
    CriteriaFilterMatchHistoryReads,
    OverTimeWindowReads
  > = new WeakMap<CriteriaFilterMatchHistoryReads, OverTimeWindowReads>();

  public constructor(now?: Date | undefined) {
    this.now = now || OneUptimeDate.getCurrentDate();
    this.reads = new Map<string, Promise<Array<Metric>>>();
    this.aggregateReads = new Map<string, Promise<MonitorWindowAggregate>>();
  }

  public static forMatchHistoryReads(
    matchHistoryReads: CriteriaFilterMatchHistoryReads,
  ): OverTimeWindowReads {
    let reads: OverTimeWindowReads | undefined =
      OverTimeWindowReads.byMatchHistoryReads.get(matchHistoryReads);

    if (!reads) {
      reads = new OverTimeWindowReads(matchHistoryReads.now);
      OverTimeWindowReads.byMatchHistoryReads.set(matchHistoryReads, reads);
    }

    return reads;
  }

  // One series' SQL-pushed aggregates from windowStart until this instance's now.
  public getAggregate(data: {
    projectId: ObjectID;
    monitorId: ObjectID;
    metricName: string;
    windowStart: Date;
    attributes: MonitorCheckAttributeFilter;
    percentile?: number | undefined;
    condition?: MonitorCheckCondition | undefined;
    includeWidestGap?: boolean | undefined;
  }): Promise<MonitorWindowAggregate> {
    const readKey: string = JSON.stringify([
      data.projectId.toString(),
      data.monitorId.toString(),
      data.metricName,
      Object.keys(data.attributes)
        .sort()
        .map((key: string): [string, string | Array<string>] => {
          return [key, data.attributes[key]!];
        }),
      data.windowStart.getTime(),
      data.percentile ?? null,
      data.condition
        ? [data.condition.comparison, data.condition.threshold]
        : null,
      Boolean(data.includeWidestGap),
    ]);

    let read: Promise<MonitorWindowAggregate> | undefined =
      this.aggregateReads.get(readKey);

    if (!read) {
      read = MetricService.aggregateMonitorWindow({
        projectId: data.projectId,
        monitorId: data.monitorId,
        metricName: data.metricName,
        windowStart: data.windowStart,
        windowEnd: this.now,
        attributes: data.attributes,
        percentile: data.percentile,
        condition: data.condition,
        includeWidestGap: data.includeWidestGap,
      });

      this.aggregateReads.set(readKey, read);
    }

    return read;
  }

  // One series' rows from windowStart until this instance's now, newest first.
  public getRows(data: {
    projectId: ObjectID;
    monitorId: ObjectID;
    metricName: string;
    windowStart: Date;
    attributes: MonitorCheckAttributeFilter;
  }): Promise<Array<Metric>> {
    const readKey: string = JSON.stringify([
      data.projectId.toString(),
      data.monitorId.toString(),
      data.metricName,
      Object.keys(data.attributes)
        .sort()
        .map((key: string): [string, string | Array<string>] => {
          return [key, data.attributes[key]!];
        }),
      data.windowStart.getTime(),
    ]);

    let read: Promise<Array<Metric>> | undefined = this.reads.get(readKey);

    if (!read) {
      read = EvaluateOverTime.readWindowRows({
        projectId: data.projectId,
        monitorId: data.monitorId,
        metricName: data.metricName,
        windowStart: data.windowStart,
        windowEnd: this.now,
        attributes: data.attributes,
      });

      this.reads.set(readKey, read);
    }

    return read;
  }
}
