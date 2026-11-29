import Metric from "../../../../../Models/AnalyticsModels/Metric";
import {
  MonitorCheckCondition,
  MonitorWindowAggregate,
} from "../../../../../Server/Services/MetricService";
import CompareCriteria from "../../../../../Server/Utils/Monitor/Criteria/CompareCriteria";

export type MonitorWindowAggregateInput = {
  percentile?: number | undefined;
  condition?: MonitorCheckCondition | undefined;
  includeWidestGap?: boolean | undefined;
};

/**
 * In-memory simulation of ClickHouse's `MetricService.aggregateMonitorWindow`
 * for unit tests that supply sample `Metric` rows.
 */
export function aggregateSamplesInMemory(
  samples: Array<Metric>,
  input?: MonitorWindowAggregateInput | undefined,
): MonitorWindowAggregate {
  const validValues: Array<number> = [];
  const validTimesMs: Array<number> = [];

  for (const metric of samples) {
    if (metric.value === undefined || metric.value === null) {
      continue;
    }

    const numericValue: number = Number(metric.value);
    if (!Number.isFinite(numericValue)) {
      continue;
    }

    validValues.push(numericValue);

    if (metric.time instanceof Date && !isNaN(metric.time.getTime())) {
      validTimesMs.push(metric.time.getTime());
    }
  }

  if (validValues.length === 0) {
    return {
      sampleCount: 0,
      avgValue: null,
      sumValue: null,
      minValue: null,
      maxValue: null,
      quantileValue: null,
      matchCount: input?.condition ? 0 : null,
      matchMinValue: null,
      matchMaxValue: null,
      firstAt: null,
      lastAt: null,
      widestGapMs: null,
    };
  }

  let sum: number = 0;
  let min: number = validValues[0]!;
  let max: number = validValues[0]!;

  for (const value of validValues) {
    sum += value;
    if (value < min) {
      min = value;
    }
    if (value > max) {
      max = value;
    }
  }

  let quantileValue: number | null = null;
  if (input?.percentile !== undefined) {
    const computed: number = CompareCriteria.getPercentileOf({
      values: validValues,
      percentile: input.percentile,
    });
    quantileValue = Number.isFinite(computed) ? computed : null;
  }

  let matchCount: number | null = null;
  let matchMinValue: number | null = null;
  let matchMaxValue: number | null = null;

  if (input?.condition) {
    const { comparison, threshold } = input.condition;
    matchCount = 0;

    for (const value of validValues) {
      let matched: boolean = false;
      switch (comparison) {
        case "gt":
          matched = value > threshold;
          break;
        case "gte":
          matched = value >= threshold;
          break;
        case "lt":
          matched = value < threshold;
          break;
        case "lte":
          matched = value <= threshold;
          break;
        case "eq":
          matched = value === threshold;
          break;
        case "ne":
          matched = value !== threshold;
          break;
      }

      if (matched) {
        matchCount += 1;
        if (matchMinValue === null || value < matchMinValue) {
          matchMinValue = value;
        }
        if (matchMaxValue === null || value > matchMaxValue) {
          matchMaxValue = value;
        }
      }
    }
  }

  let firstAt: Date | null = null;
  let lastAt: Date | null = null;
  let widestGapMs: number | null = null;

  if (validTimesMs.length > 0) {
    validTimesMs.sort((a: number, b: number): number => {
      return a - b;
    });
    firstAt = new Date(validTimesMs[0]!);
    lastAt = new Date(validTimesMs[validTimesMs.length - 1]!);

    if (input?.includeWidestGap && validTimesMs.length >= 2) {
      let maxGap: number = 0;
      for (let i: number = 1; i < validTimesMs.length; i++) {
        const gap: number = validTimesMs[i]! - validTimesMs[i - 1]!;
        if (gap > maxGap) {
          maxGap = gap;
        }
      }
      widestGapMs = maxGap;
    }
  }

  return {
    sampleCount: validValues.length,
    avgValue: sum / validValues.length,
    sumValue: sum,
    minValue: min,
    maxValue: max,
    quantileValue: quantileValue,
    matchCount: matchCount,
    matchMinValue: matchMinValue,
    matchMaxValue: matchMaxValue,
    firstAt: firstAt,
    lastAt: lastAt,
    widestGapMs: widestGapMs,
  };
}
