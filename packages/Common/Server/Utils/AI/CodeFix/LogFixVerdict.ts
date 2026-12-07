import { LogPatternFixKind } from "../../../../Types/AI/FixProductionBaseline";
import FixProductionStatus from "../../../../Types/AI/FixProductionStatus";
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
 * Whether a merged AI log fix resolved its log problem in production - the
 * pure decisions behind LogFixWatch, so every threshold is pinned by tests.
 *
 * Covers every Logs lane insight type and ErrorLogSpike:
 *
 *   - ErrorPattern / ErrorLogSpike: compares the hourly occurrence rate of
 *     matching Error/Fatal logs after deploy against the week before merge.
 *     Verified once the rate falls by at least 50% over enough expected
 *     occurrences; Regressed if the rate is unchanged or higher.
 *   - NoisyPattern: compares the pattern's share of the service's logs
 *     before merge vs after deploy. Verified once its share falls by at
 *     least 50%; Regressed if unchanged or higher.
 *   - NoTraceContext: compares the percentage of the service's logs
 *     carrying a traceId before merge vs after deploy. Verified once the
 *     traced share rises by at least 10 percentage points (and reaches at
 *     least 10%); Regressed if it did not rise at all.
 *   - SilentFailures: checks whether failed requests of the operation now
 *     write at least one log line. Verified once at least half of sampled
 *     failed requests log; Regressed if enough failed requests occur with
 *     zero logs.
 */

export const LOG_FIX_THRESHOLDS: {
  readonly rolloutGraceMinutes: number;
  readonly minWatchHours: number;
  readonly maxWatchDays: number;
  readonly baselineDays: number;
  // Minimum occurrences expected at baseline rate before a drop counts for ErrorPattern / ErrorLogSpike.
  readonly minExpectedOccurrences: number;
  // Minimum relative reduction (fraction) for ErrorPattern, ErrorLogSpike, and NoisyPattern.
  readonly minRateReduction: number;
  // Minimum total logs in a window for NoisyPattern and NoTraceContext.
  readonly minTotalLogs: number;
  // Minimum traced-log share (0-100) and gain (percentage points) for NoTraceContext.
  readonly minTracedLogPercent: number;
  // Minimum failed requests sampled to declare a SilentFailures fix Regressed.
  readonly minFailedRequests: number;
} = {
  rolloutGraceMinutes: FIX_PRODUCTION_THRESHOLDS.rolloutGraceMinutes,
  minWatchHours: 24,
  maxWatchDays: 7,
  baselineDays: 7,
  minExpectedOccurrences: 5,
  minRateReduction: 0.5,
  minTotalLogs: 100,
  minTracedLogPercent: 10,
  minFailedRequests: 5,
};

// Counts measured over one window for a log check.
export interface LogMeasure {
  matchedCount: number;
  totalCount: number;
}

// Human-readable subject for a log check summary.
export function describeLogSubject(data: {
  kind: LogPatternFixKind;
  pattern?: string | undefined;
  operationName?: string | undefined;
  serviceName?: string | undefined;
}): string {
  switch (data.kind) {
    case LogPatternFixKind.ErrorPattern:
      return data.pattern
        ? `error log ${quoteName(data.pattern)}`
        : "the error log pattern";
    case LogPatternFixKind.NoisyPattern:
      return data.pattern
        ? `noisy log ${quoteName(data.pattern)}`
        : "the noisy log pattern";
    case LogPatternFixKind.ErrorLogSpike:
      return data.serviceName
        ? `error logs from ${quoteName(data.serviceName)}`
        : "the project's error logs";
    case LogPatternFixKind.NoTraceContext:
      return data.serviceName
        ? `logs from ${quoteName(data.serviceName)}`
        : "the service's logs";
    case LogPatternFixKind.SilentFailures:
      return data.operationName
        ? `failed requests of ${quoteName(data.operationName)}`
        : "the service's failed requests";
  }
}

function formatRatePerHour(rate: number): string {
  if (!Number.isFinite(rate) || rate <= 0) {
    return "0/hr";
  }

  if (rate < 0.1) {
    return "<0.1/hr";
  }

  if (rate < 10) {
    return `${rate.toFixed(1)}/hr`;
  }

  return `${formatCount(rate)}/hr`;
}

function formatPercent(percent: number): string {
  if (!Number.isFinite(percent) || percent <= 0) {
    return "0%";
  }

  if (percent < 0.1) {
    return "<0.1%";
  }

  if (percent < 10) {
    return `${percent.toFixed(1)}%`;
  }

  return `${Math.round(percent)}%`;
}

/*
 * A baseline too thin to compare with: Unverifiable at once, before any
 * deploy - no later check can add logs to the week before the merge.
 */
export function decideLogBaseline(data: {
  kind: LogPatternFixKind;
  baseline: LogMeasure;
  subjectLabel: string;
}): FixProductionVerdict | null {
  const thresholds: typeof LOG_FIX_THRESHOLDS = LOG_FIX_THRESHOLDS;

  switch (data.kind) {
    case LogPatternFixKind.ErrorPattern:
    case LogPatternFixKind.ErrorLogSpike:
      if (data.baseline.matchedCount >= thresholds.minExpectedOccurrences) {
        return null;
      }

      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `${capitalize(data.subjectLabel)} appeared ${formatCount(
          data.baseline.matchedCount,
        )} times in the ${
          thresholds.baselineDays
        } days before the fix merged: too rarely to compare after deploy.`,
      });

    case LogPatternFixKind.NoisyPattern:
      if (
        data.baseline.totalCount >= thresholds.minTotalLogs &&
        data.baseline.matchedCount > 0
      ) {
        return null;
      }

      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `${capitalize(data.subjectLabel)} had too few baseline logs (${formatCount(
          data.baseline.matchedCount,
        )} of ${formatCount(data.baseline.totalCount)}) in the ${
          thresholds.baselineDays
        } days before the fix merged to measure a reduction against.`,
      });

    case LogPatternFixKind.NoTraceContext:
      if (data.baseline.totalCount >= thresholds.minTotalLogs) {
        return null;
      }

      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `${capitalize(data.subjectLabel)} had only ${formatCount(
          data.baseline.totalCount,
        )} lines in the ${
          thresholds.baselineDays
        } days before the fix merged: too few to measure trace context coverage against.`,
      });

    case LogPatternFixKind.SilentFailures:
      if (data.baseline.totalCount > 0) {
        return null;
      }

      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `No failed requests were found for ${data.subjectLabel} in the ${thresholds.baselineDays} days before the fix merged, so there is no baseline to compare against.`,
      });
  }
}

/*
 * A deployed log fix, measured: Watching until minWatchHours (and enough
 * data); then Verified, Regressed, or Unverifiable once maxWatchDays passes.
 */
export function decideLogVerdict(data: {
  kind: LogPatternFixKind;
  deployedAt: Date;
  now: Date;
  baseline: LogMeasure;
  baselineHours?: number | undefined;
  sinceDeploy: LogMeasure | null;
  deployLabel: string;
  subjectLabel: string;
}): FixProductionVerdict {
  const thresholds: typeof LOG_FIX_THRESHOLDS = LOG_FIX_THRESHOLDS;
  const watched: number = watchedMilliseconds({
    deployedAt: data.deployedAt,
    now: data.now,
    rolloutGraceMinutes: thresholds.rolloutGraceMinutes,
  });
  const watchedHours: number = watched / HOUR_IN_MS;
  const isOver: boolean = watchedHours >= thresholds.maxWatchDays * 24;
  const baselineHours: number =
    data.baselineHours && data.baselineHours > 0
      ? data.baselineHours
      : thresholds.baselineDays * 24;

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

  const since: LogMeasure = data.sinceDeploy;
  const sinceWords: string = `in the ${describeDuration(watched)} since ${
    data.deployLabel
  } shipped the fix`;

  switch (data.kind) {
    case LogPatternFixKind.ErrorPattern:
    case LogPatternFixKind.ErrorLogSpike: {
      const baselineRate: number = data.baseline.matchedCount / baselineHours;
      const sinceRate: number =
        watchedHours > 0 ? since.matchedCount / watchedHours : 0;
      const expected: number = baselineRate * watchedHours;

      // Clear regression even before expected reaches floor if volume already equals/exceeds baseline rate.
      if (
        since.matchedCount >= thresholds.minExpectedOccurrences &&
        baselineRate > 0 &&
        sinceRate >= baselineRate
      ) {
        return fitVerdict({
          status: FixProductionStatus.Regressed,
          summary: `${capitalize(data.subjectLabel)} is still occurring at ${formatRatePerHour(
            sinceRate,
          )} (${formatCount(
            since.matchedCount,
          )} lines ${sinceWords}), against ${formatRatePerHour(
            baselineRate,
          )} before the fix merged.`,
        });
      }

      if (expected < thresholds.minExpectedOccurrences) {
        if (isOver) {
          return fitVerdict({
            status: FixProductionStatus.Unverifiable,
            summary: `${capitalize(data.subjectLabel)} occurred ${formatCount(
              since.matchedCount,
            )} times ${sinceWords}, but its baseline rate (${formatRatePerHour(
              baselineRate,
            )}) was too low to confirm a fix.`,
          });
        }

        return watching("waiting for more time at the baseline rate to tell");
      }

      const ratio: number = baselineRate > 0 ? sinceRate / baselineRate : 1;

      if (ratio <= 1 - thresholds.minRateReduction) {
        return fitVerdict({
          status: FixProductionStatus.Verified,
          summary: `${capitalize(data.subjectLabel)} fell from ${formatRatePerHour(
            baselineRate,
          )} to ${formatRatePerHour(sinceRate)} (${formatCount(
            since.matchedCount,
          )} lines ${sinceWords}).`,
        });
      }

      if (ratio >= 1) {
        return fitVerdict({
          status: FixProductionStatus.Regressed,
          summary: `${capitalize(data.subjectLabel)} is still occurring at ${formatRatePerHour(
            sinceRate,
          )} (${formatCount(
            since.matchedCount,
          )} lines ${sinceWords}), against ${formatRatePerHour(
            baselineRate,
          )} before the fix merged.`,
        });
      }

      if (isOver) {
        return fitVerdict({
          status: FixProductionStatus.Unverifiable,
          summary: `${capitalize(data.subjectLabel)} fell from ${formatRatePerHour(
            baselineRate,
          )} to ${formatRatePerHour(sinceRate)} ${sinceWords}: ${Math.round(
            (1 - ratio) * 100,
          )}% lower, too small a drop to confirm the fix.`,
        });
      }

      return watching(
        `the rate is lower since, but not yet by ${Math.round(
          thresholds.minRateReduction * 100,
        )}%`,
      );
    }

    case LogPatternFixKind.NoisyPattern: {
      if (since.totalCount < thresholds.minTotalLogs) {
        if (isOver) {
          return fitVerdict({
            status: FixProductionStatus.Unverifiable,
            summary: `Only ${formatCount(
              since.totalCount,
            )} logs arrived ${sinceWords}: too few to measure ${
              data.subjectLabel
            }'s share.`,
          });
        }

        return watching("not enough logs have arrived yet to compare");
      }

      const baselineShare: number =
        data.baseline.totalCount > 0
          ? (data.baseline.matchedCount / data.baseline.totalCount) * 100
          : 0;
      const sinceShare: number = (since.matchedCount / since.totalCount) * 100;
      const ratio: number = baselineShare > 0 ? sinceShare / baselineShare : 1;

      if (ratio <= 1 - thresholds.minRateReduction) {
        return fitVerdict({
          status: FixProductionStatus.Verified,
          summary: `${capitalize(data.subjectLabel)}'s share of logs fell from ${formatPercent(
            baselineShare,
          )} to ${formatPercent(sinceShare)} ${sinceWords}.`,
        });
      }

      if (ratio >= 1) {
        return fitVerdict({
          status: FixProductionStatus.Regressed,
          summary: `${capitalize(data.subjectLabel)} still makes up ${formatPercent(
            sinceShare,
          )} of logs ${sinceWords}, against ${formatPercent(
            baselineShare,
          )} before the fix merged.`,
        });
      }

      if (isOver) {
        return fitVerdict({
          status: FixProductionStatus.Unverifiable,
          summary: `${capitalize(data.subjectLabel)}'s share fell from ${formatPercent(
            baselineShare,
          )} to ${formatPercent(sinceShare)} ${sinceWords}: ${Math.round(
            (1 - ratio) * 100,
          )}% lower, too small a drop to confirm the fix.`,
        });
      }

      return watching(
        `its share is lower since, but not yet by ${Math.round(
          thresholds.minRateReduction * 100,
        )}%`,
      );
    }

    case LogPatternFixKind.NoTraceContext: {
      if (since.totalCount < thresholds.minTotalLogs) {
        if (isOver) {
          return fitVerdict({
            status: FixProductionStatus.Unverifiable,
            summary: `Only ${formatCount(
              since.totalCount,
            )} logs arrived ${sinceWords}: too few to check trace context coverage.`,
          });
        }

        return watching("not enough logs have arrived yet to check trace IDs");
      }

      const baselinePercent: number =
        data.baseline.totalCount > 0
          ? (data.baseline.matchedCount / data.baseline.totalCount) * 100
          : 0;
      const sincePercent: number =
        (since.matchedCount / since.totalCount) * 100;
      const targetPercent: number = Math.min(
        100,
        Math.max(
          thresholds.minTracedLogPercent,
          baselinePercent + thresholds.minTracedLogPercent,
        ),
      );

      if (sincePercent >= targetPercent) {
        return fitVerdict({
          status: FixProductionStatus.Verified,
          summary: `${capitalize(data.subjectLabel)} carrying trace context rose from ${formatPercent(
            baselinePercent,
          )} to ${formatPercent(sincePercent)} ${sinceWords}.`,
        });
      }

      if (sincePercent <= baselinePercent) {
        return fitVerdict({
          status: FixProductionStatus.Regressed,
          summary: `Only ${formatPercent(sincePercent)} of ${
            data.subjectLabel
          } carry trace context ${sinceWords}, against ${formatPercent(
            baselinePercent,
          )} before the fix merged.`,
        });
      }

      if (isOver) {
        return fitVerdict({
          status: FixProductionStatus.Unverifiable,
          summary: `${capitalize(data.subjectLabel)} carrying trace context rose only from ${formatPercent(
            baselinePercent,
          )} to ${formatPercent(
            sincePercent,
          )} ${sinceWords}: too little to confirm trace context propagation.`,
        });
      }

      return watching("trace context coverage is rising, still watching");
    }

    case LogPatternFixKind.SilentFailures: {
      if (
        since.totalCount > 0 &&
        since.matchedCount / since.totalCount >= 0.5
      ) {
        return fitVerdict({
          status: FixProductionStatus.Verified,
          summary: `${formatCount(since.matchedCount)} of ${formatCount(
            since.totalCount,
          )} ${data.subjectLabel} wrote logs ${sinceWords}.`,
        });
      }

      if (
        since.totalCount >= thresholds.minFailedRequests &&
        since.matchedCount === 0
      ) {
        return fitVerdict({
          status: FixProductionStatus.Regressed,
          summary: `None of the ${formatCount(since.totalCount)} ${
            data.subjectLabel
          } wrote a log line ${sinceWords}, so failures are still silent.`,
        });
      }

      if (isOver) {
        return fitVerdict({
          status: FixProductionStatus.Unverifiable,
          summary:
            since.totalCount === 0
              ? `No ${data.subjectLabel} occurred ${sinceWords}, so whether failures now log cannot be told.`
              : `Only ${formatCount(since.matchedCount)} of ${formatCount(
                  since.totalCount,
                )} ${data.subjectLabel} wrote logs ${sinceWords}: inconclusive.`,
        });
      }

      return watching(
        "waiting for enough failed requests to confirm failure logging",
      );
    }
  }
}
