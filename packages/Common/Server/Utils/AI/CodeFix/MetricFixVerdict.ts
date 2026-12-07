import { MetricHealthFixKind } from "../../../../Types/AI/FixProductionBaseline";
import FixProductionStatus from "../../../../Types/AI/FixProductionStatus";
import {
  MetricShapeReading,
  getHistogramValueCount,
} from "../../../../Utils/Metrics/MetricInsight";
import {
  FIX_PRODUCTION_THRESHOLDS,
  FixProductionVerdict,
  HOUR_IN_MS,
  capitalize,
  describeDuration,
  fitVerdict,
  formatCount,
  quoteName,
  watchedMilliseconds,
} from "./FixProductionVerdict";

/*
 * Whether a merged AI metric fix resolved its metric problem in production
 * - the pure decisions behind MetricFixWatch, so every threshold is pinned
 * by tests.
 *
 * Covers every Metrics lane insight type and MetricDrift:
 *
 *   - HighCardinalityAttribute: compares distinct attribute values over
 *     equal 24h windows (before merge vs most recent 24h after deploy).
 *     Verified when distinct values fall by at least 50% (including 0 when
 *     the attribute is removed) while the metric still emits data points;
 *     Regressed when distinct values stay at or above baseline.
 *   - HighCardinalityName: compares distinct metric names matching the
 *     id-collapsed pattern over equal 24h windows. Verified when distinct
 *     names fall by at least 50% (including 0) while the service still
 *     emits metrics; Regressed when unchanged or higher.
 *   - HistogramBuckets: checks whether histogram observations are no longer
 *     piled into the smallest/largest bucket (or missing explicit buckets).
 *     Verified when explicit buckets exist, worst extreme-bucket share is
 *     at or below 70%, and (if it had buckets before) dropped by at least
 *     20 percentage points; Regressed if still NoBuckets or share >= baseline.
 *   - MissingMetrics / MissingRequestMetrics: checks whether the service
 *     emits metrics (or request metrics) once it handles enough spans after
 *     deploy. Verified as soon as data points arrive after minWatchHours;
 *     Regressed when enough spans arrive with 0 matching metrics.
 *   - MetricDrift: compares the metric's mean since deploy against the
 *     drifted baseline and the prior healthy mean. Verified when the mean
 *     recovers at least 50% of the drift back toward the prior mean;
 *     Regressed when it did not move back toward the prior mean at all.
 */

export const METRIC_FIX_THRESHOLDS: {
  readonly rolloutGraceMinutes: number;
  readonly minWatchHours: number;
  readonly maxWatchDays: number;
  // Equal-length window (in hours) for cardinality checks so distinct counts are apples-to-apples.
  readonly cardinalityWindowHours: number;
  readonly baselineDays: number;
  readonly minDataPoints: number;
  readonly minHistogramValues: number;
  readonly minServiceSpans: number;
  readonly minDriftSamples: number;
  // Minimum fractional reduction in distinct values / metric names (0.5 = 50%).
  readonly minCardinalityReduction: number;
  // Maximum share (0-100) in an extreme bucket for a histogram to count as healthy.
  readonly maxHealthyBucketShare: number;
  // Minimum percentage-point improvement for a histogram that already had buckets.
  readonly minBucketShareDrop: number;
  // Minimum fractional recovery toward prior mean (0.5 = 50% back toward prior healthy mean).
  readonly minDriftRecovery: number;
} = {
  rolloutGraceMinutes: FIX_PRODUCTION_THRESHOLDS.rolloutGraceMinutes,
  minWatchHours: 24,
  maxWatchDays: 7,
  cardinalityWindowHours: 24,
  baselineDays: 7,
  minDataPoints: 100,
  minHistogramValues: 100,
  minServiceSpans: 100,
  minDriftSamples: 10,
  minCardinalityReduction: 0.5,
  maxHealthyBucketShare: 70,
  minBucketShareDrop: 20,
  minDriftRecovery: 0.5,
};

// Reading over one window for a metric health check.
export interface MetricMeasure {
  value: number;
  sampleCount: number;
  // HistogramBuckets only: true when the histogram has no explicit bucket bounds.
  hasNoBuckets?: boolean | undefined;
}

/*
 * Computes the worst extreme-bucket share (0-100) of a histogram reading,
 * matching MetricInsight.readHistogramBuckets' definition of smallest (first
 * bound > 0) and largest (+Inf) buckets. Using max(smallestShare, largestShare)
 * prevents an overcorrected bucket set from passing verification.
 */
export function measureHistogramShape(
  shape: MetricShapeReading | null | undefined,
): MetricMeasure {
  if (!shape || shape.pointType !== "Histogram") {
    return { value: 0, sampleCount: 0 };
  }

  const valueCount: number = getHistogramValueCount(shape);

  if (valueCount <= 0) {
    return { value: 0, sampleCount: 0 };
  }

  const bounds: Array<number> = (shape.bounds || []).map(Number);
  const counts: Array<number> = (shape.bucketCounts || []).map(Number);

  if (bounds.length === 0) {
    return { value: 100, sampleCount: valueCount, hasNoBuckets: true };
  }

  const isValidBounds: boolean =
    bounds.every((bound: number, index: number): boolean => {
      return (
        Number.isFinite(bound) &&
        (index === 0 || bound > (bounds[index - 1] as number))
      );
    }) &&
    counts.length === bounds.length + 1 &&
    counts.every((count: number): boolean => {
      return Number.isFinite(count) && count >= 0;
    });

  if (!isValidBounds) {
    return { value: 0, sampleCount: 0 };
  }

  const total: number = counts.reduce((sum: number, count: number): number => {
    return sum + count;
  }, 0);

  if (total <= 0) {
    return { value: 0, sampleCount: 0 };
  }

  let smallestIndex: number = bounds.findIndex((bound: number): boolean => {
    return bound > 0;
  });

  if (smallestIndex === -1) {
    smallestIndex = bounds.length - 1;
  }

  const smallestShare: number =
    ((counts[smallestIndex] as number) / total) * 100;
  const largestShare: number =
    ((counts[bounds.length] as number) / total) * 100;

  return {
    value: Math.round(Math.max(smallestShare, largestShare) * 10) / 10,
    sampleCount: valueCount,
    hasNoBuckets: false,
  };
}

// Human-readable subject for a metric health summary.
export function describeMetricSubject(data: {
  kind: MetricHealthFixKind;
  metricName?: string | undefined;
  attributeKey?: string | undefined;
  namePattern?: string | undefined;
  serviceName?: string | undefined;
}): string {
  switch (data.kind) {
    case MetricHealthFixKind.HighCardinalityAttribute:
      if (data.attributeKey && data.metricName) {
        return `attribute ${quoteName(data.attributeKey)} on metric ${quoteName(data.metricName)}`;
      }
      return data.metricName
        ? `metric ${quoteName(data.metricName)}`
        : "the high-cardinality attribute";

    case MetricHealthFixKind.HighCardinalityName:
      return data.namePattern
        ? `metric names matching ${quoteName(data.namePattern)}`
        : "the high-cardinality metric names";

    case MetricHealthFixKind.HistogramBuckets:
      return data.metricName
        ? `histogram ${quoteName(data.metricName)}`
        : "the histogram's buckets";

    case MetricHealthFixKind.MissingMetrics:
      return data.serviceName
        ? `metrics from ${quoteName(data.serviceName)}`
        : "the service's metrics";

    case MetricHealthFixKind.MissingRequestMetrics:
      return data.serviceName
        ? `request metrics from ${quoteName(data.serviceName)}`
        : "the service's request metrics";

    case MetricHealthFixKind.MetricDrift:
      return data.metricName
        ? `metric ${quoteName(data.metricName)}`
        : "the drifted metric";
  }
}

function formatNumber(value: number): string {
  if (!Number.isFinite(value)) {
    return "0";
  }

  if (Math.abs(value) >= 100) {
    return formatCount(value);
  }

  return String(Number(value.toFixed(2)));
}

function formatPercent(percent: number): string {
  if (!Number.isFinite(percent) || percent <= 0) {
    return "0%";
  }

  if (percent < 10) {
    return `${percent.toFixed(1)}%`;
  }

  return `${Math.round(percent)}%`;
}

/*
 * A baseline too thin to compare with: Unverifiable at once, before any
 * deploy.
 */
export function decideMetricBaseline(data: {
  kind: MetricHealthFixKind;
  baseline: MetricMeasure;
  targetValue?: number | undefined;
  subjectLabel: string;
}): FixProductionVerdict | null {
  const thresholds: typeof METRIC_FIX_THRESHOLDS = METRIC_FIX_THRESHOLDS;

  switch (data.kind) {
    case MetricHealthFixKind.HighCardinalityAttribute:
      if (
        data.baseline.value > 0 &&
        data.baseline.sampleCount >= thresholds.minDataPoints
      ) {
        return null;
      }

      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `${capitalize(data.subjectLabel)} had ${formatCount(
          data.baseline.value,
        )} distinct values across ${formatCount(
          data.baseline.sampleCount,
        )} data points before the fix merged: too little baseline data to compare against.`,
      });

    case MetricHealthFixKind.HighCardinalityName:
      if (
        data.baseline.value > 1 &&
        data.baseline.sampleCount >= thresholds.minDataPoints
      ) {
        return null;
      }

      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `${capitalize(data.subjectLabel)} had ${formatCount(
          data.baseline.value,
        )} distinct names across ${formatCount(
          data.baseline.sampleCount,
        )} data points before the fix merged: too little baseline data to compare against.`,
      });

    case MetricHealthFixKind.HistogramBuckets:
      if (
        data.baseline.sampleCount >= thresholds.minHistogramValues &&
        (data.baseline.hasNoBuckets ||
          data.baseline.value > thresholds.maxHealthyBucketShare)
      ) {
        return null;
      }

      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `${capitalize(data.subjectLabel)} did not show a clear bucket problem before the fix merged (${formatCount(
          data.baseline.sampleCount,
        )} observations, ${formatPercent(
          data.baseline.value,
        )} in an extreme bucket), so it cannot be verified.`,
      });

    case MetricHealthFixKind.MissingMetrics:
    case MetricHealthFixKind.MissingRequestMetrics:
      if (data.baseline.sampleCount >= thresholds.minServiceSpans) {
        return null;
      }

      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `The service recorded only ${formatCount(
          data.baseline.sampleCount,
        )} spans before the fix merged: too little traffic to verify ${
          data.subjectLabel
        }.`,
      });

    case MetricHealthFixKind.MetricDrift: {
      const drift: number =
        data.targetValue !== undefined &&
        Number.isFinite(data.targetValue) &&
        Number.isFinite(data.baseline.value)
          ? Math.abs(data.baseline.value - data.targetValue)
          : 0;

      if (
        drift > 0 &&
        data.baseline.sampleCount >= thresholds.minDriftSamples
      ) {
        return null;
      }

      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `${capitalize(data.subjectLabel)} had insufficient baseline drift data (${formatCount(
          data.baseline.sampleCount,
        )} samples) before the fix merged to verify recovery.`,
      });
    }
  }
}

/*
 * A deployed metric fix, measured: Watching until minWatchHours (and enough
 * samples/traffic); then Verified, Regressed, or Unverifiable once
 * maxWatchDays passes.
 */
export function decideMetricVerdict(data: {
  kind: MetricHealthFixKind;
  deployedAt: Date;
  now: Date;
  baseline: MetricMeasure;
  targetValue?: number | undefined;
  sinceDeploy: MetricMeasure | null;
  deployLabel: string;
  subjectLabel: string;
}): FixProductionVerdict {
  const thresholds: typeof METRIC_FIX_THRESHOLDS = METRIC_FIX_THRESHOLDS;
  const watched: number = watchedMilliseconds({
    deployedAt: data.deployedAt,
    now: data.now,
    rolloutGraceMinutes: thresholds.rolloutGraceMinutes,
  });
  const watchedHours: number = watched / HOUR_IN_MS;
  const isOver: boolean = watchedHours >= thresholds.maxWatchDays * 24;

  const watching: (reason: string) => FixProductionVerdict = (
    reason: string,
  ): FixProductionVerdict => {
    return fitVerdict({
      status: FixProductionStatus.Watching,
      summary: `${capitalize(data.deployLabel)} shipped the fix; watching ${
        data.subjectLabel
      } (${reason}).`,
    });
  };

  if (watchedHours < thresholds.minWatchHours || !data.sinceDeploy) {
    return watching("it is compared again once the fix has run for a day");
  }

  const since: MetricMeasure = data.sinceDeploy;
  const sinceWords: string = `in the ${describeDuration(watched)} since ${
    data.deployLabel
  } shipped the fix`;

  switch (data.kind) {
    case MetricHealthFixKind.HighCardinalityAttribute:
    case MetricHealthFixKind.HighCardinalityName: {
      const noun: string =
        data.kind === MetricHealthFixKind.HighCardinalityAttribute
          ? "distinct values"
          : "distinct names";

      if (since.sampleCount < thresholds.minDataPoints) {
        if (isOver) {
          return fitVerdict({
            status: FixProductionStatus.Unverifiable,
            summary: `Only ${formatCount(
              since.sampleCount,
            )} data points arrived ${sinceWords}: too few to check ${
              data.subjectLabel
            }.`,
          });
        }

        return watching("not enough metric data points have arrived yet");
      }

      const safeSince: number = Number.isFinite(since.value)
        ? Math.max(0, since.value)
        : data.baseline.value;
      const ratio: number =
        data.baseline.value > 0 ? safeSince / data.baseline.value : 1;

      if (ratio <= 1 - thresholds.minCardinalityReduction) {
        return fitVerdict({
          status: FixProductionStatus.Verified,
          summary: `${capitalize(data.subjectLabel)} fell from ${formatCount(
            data.baseline.value,
          )} to ${formatCount(safeSince)} ${noun} ${sinceWords}.`,
        });
      }

      if (ratio >= 1) {
        return fitVerdict({
          status: FixProductionStatus.Regressed,
          summary: `${capitalize(data.subjectLabel)} still had ${formatCount(
            safeSince,
          )} ${noun} ${sinceWords}, against ${formatCount(
            data.baseline.value,
          )} before the fix merged.`,
        });
      }

      if (isOver) {
        return fitVerdict({
          status: FixProductionStatus.Unverifiable,
          summary: `${capitalize(data.subjectLabel)} fell from ${formatCount(
            data.baseline.value,
          )} to ${formatCount(safeSince)} ${noun} ${sinceWords}: ${Math.round(
            (1 - ratio) * 100,
          )}% lower, too little to confirm the cardinality fix.`,
        });
      }

      return watching(
        `cardinality is lower since, but not yet by ${Math.round(
          thresholds.minCardinalityReduction * 100,
        )}%`,
      );
    }

    case MetricHealthFixKind.HistogramBuckets: {
      if (since.sampleCount < thresholds.minHistogramValues) {
        if (isOver) {
          return fitVerdict({
            status: FixProductionStatus.Unverifiable,
            summary: `${capitalize(data.subjectLabel)} recorded ${formatCount(
              since.sampleCount,
            )} observations ${sinceWords}: too few to check its buckets.`,
          });
        }

        return watching("not enough histogram observations yet to compare");
      }

      if (since.hasNoBuckets) {
        return fitVerdict({
          status: FixProductionStatus.Regressed,
          summary: `${capitalize(
            data.subjectLabel,
          )} still has no explicit bucket bounds ${sinceWords}.`,
        });
      }

      const drop: number = data.baseline.value - since.value;

      if (
        since.value <= thresholds.maxHealthyBucketShare &&
        (data.baseline.hasNoBuckets || drop >= thresholds.minBucketShareDrop)
      ) {
        return fitVerdict({
          status: FixProductionStatus.Verified,
          summary: data.baseline.hasNoBuckets
            ? `${capitalize(
                data.subjectLabel,
              )} now reports explicit buckets with at most ${formatPercent(
                since.value,
              )} in an extreme bucket ${sinceWords}.`
            : `${capitalize(
                data.subjectLabel,
              )}'s extreme-bucket share fell from ${formatPercent(
                data.baseline.value,
              )} to ${formatPercent(since.value)} ${sinceWords}.`,
        });
      }

      if (since.value >= data.baseline.value) {
        return fitVerdict({
          status: FixProductionStatus.Regressed,
          summary: `${capitalize(data.subjectLabel)} still puts ${formatPercent(
            since.value,
          )} of observations in an extreme bucket ${sinceWords}, against ${formatPercent(
            data.baseline.value,
          )} before the fix merged.`,
        });
      }

      if (isOver) {
        return fitVerdict({
          status: FixProductionStatus.Unverifiable,
          summary: `${capitalize(
            data.subjectLabel,
          )}'s extreme-bucket share moved from ${formatPercent(
            data.baseline.value,
          )} to ${formatPercent(since.value)} ${sinceWords}: too small a change to confirm the fix.`,
        });
      }

      return watching("bucket distribution improved slightly, still watching");
    }

    case MetricHealthFixKind.MissingMetrics:
    case MetricHealthFixKind.MissingRequestMetrics: {
      if (since.value > 0) {
        return fitVerdict({
          status: FixProductionStatus.Verified,
          summary: `${capitalize(data.subjectLabel)} are now arriving (${formatCount(
            since.value,
          )} data points ${sinceWords}).`,
        });
      }

      if (since.sampleCount >= thresholds.minServiceSpans) {
        return fitVerdict({
          status: FixProductionStatus.Regressed,
          summary: `The service handled ${formatCount(
            since.sampleCount,
          )} spans ${sinceWords} with no ${
            data.kind === MetricHealthFixKind.MissingRequestMetrics
              ? "request metrics"
              : "metrics"
          } arriving, so the fix did not emit them.`,
        });
      }

      if (isOver) {
        return fitVerdict({
          status: FixProductionStatus.Unverifiable,
          summary: `The service handled only ${formatCount(
            since.sampleCount,
          )} spans ${sinceWords}: too little traffic to confirm ${
            data.subjectLabel
          }.`,
        });
      }

      return watching("waiting for traffic to confirm metrics arrive");
    }

    case MetricHealthFixKind.MetricDrift: {
      if (since.sampleCount < thresholds.minDriftSamples) {
        if (isOver) {
          return fitVerdict({
            status: FixProductionStatus.Unverifiable,
            summary: `${capitalize(data.subjectLabel)} reported ${formatCount(
              since.sampleCount,
            )} samples ${sinceWords}: too few to check drift recovery.`,
          });
        }

        return watching("not enough metric samples yet to check recovery");
      }

      const target: number =
        data.targetValue !== undefined ? data.targetValue : data.baseline.value;
      const drift: number = Math.abs(data.baseline.value - target);
      const remainingDrift: number = Math.abs(since.value - target);
      const recovery: number = drift > 0 ? 1 - remainingDrift / drift : 0;

      if (recovery >= thresholds.minDriftRecovery) {
        return fitVerdict({
          status: FixProductionStatus.Verified,
          summary: `${capitalize(data.subjectLabel)} recovered from ${formatNumber(
            data.baseline.value,
          )} to ${formatNumber(since.value)} (prior baseline ${formatNumber(
            target,
          )}) ${sinceWords}.`,
        });
      }

      if (recovery <= 0) {
        return fitVerdict({
          status: FixProductionStatus.Regressed,
          summary: `${capitalize(data.subjectLabel)} remained at ${formatNumber(
            since.value,
          )} ${sinceWords}, against ${formatNumber(
            data.baseline.value,
          )} before merge (prior baseline ${formatNumber(target)}).`,
        });
      }

      if (isOver) {
        return fitVerdict({
          status: FixProductionStatus.Unverifiable,
          summary: `${capitalize(data.subjectLabel)} moved from ${formatNumber(
            data.baseline.value,
          )} to ${formatNumber(since.value)} ${sinceWords}: ${Math.round(
            recovery * 100,
          )}% recovery toward ${formatNumber(
            target,
          )}, too little to confirm the fix.`,
        });
      }

      return watching(
        `moving back toward ${formatNumber(target)}, not yet by ${Math.round(
          thresholds.minDriftRecovery * 100,
        )}%`,
      );
    }
  }
}
