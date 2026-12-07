import FixProductionCheck from "../../../../Types/AI/FixProductionCheck";
import FixProductionStatus from "../../../../Types/AI/FixProductionStatus";
import { shortCommitSha } from "../../../../Utils/Telemetry/ChangeEventFields";

/*
 * Whether a merged AI fix fixed its exception in production - the pure
 * decisions behind FixProductionVerifier, so every threshold is pinned by
 * tests - and what every kind of fix shares: the wait for the deploy that
 * ships it, and the words for a deploy, a time and a count. The other kinds'
 * rules are PerformanceFixVerdict, RecurrenceFixVerdict and
 * TelemetryFixVerdict.
 *
 * A merged pull request has fixed nothing until it runs. The fix counts as
 * shipped once a recorded deploy of the exception's service contains its
 * commit, and as working once the exception has stayed away long enough to
 * mean something: long enough that, at the rate it happened before the fix,
 * it would have happened several times. One occurrence in the deployed fix
 * is a regression, however long it was quiet before.
 */

export const FIX_PRODUCTION_THRESHOLDS: {
  // Old pods can still throw for a while after a deploy starts.
  readonly rolloutGraceMinutes: number;
  // The least time a deployed fix is watched before it counts as working.
  readonly minWatchHours: number;
  // The longest a deployed fix is watched; after it, it is decided either way.
  readonly maxWatchDays: number;
  /*
   * How many occurrences the exception's rate before the fix must predict
   * for the watched time before their absence shows the fix works.
   */
  readonly minExpectedOccurrences: number;
  // How long after merging a deploy that contains the fix is waited for.
  readonly maxDeployWaitDays: number;
  // The window before the merge that measures how often the exception happened.
  readonly baselineDays: number;
} = {
  rolloutGraceMinutes: 10,
  minWatchHours: 24,
  maxWatchDays: 7,
  minExpectedOccurrences: 3,
  maxDeployWaitDays: 14,
  baselineDays: 7,
};

export const HOUR_IN_MS: number = 60 * 60 * 1000;

// AIAgentTaskPullRequest.productionSummary is a LongText column.
export const MAX_PRODUCTION_SUMMARY_LENGTH: number = 500;

// The longest a name (an operation, a monitor, a span) runs in a summary.
export const MAX_SUMMARY_NAME_LENGTH: number = 80;

export interface FixProductionVerdict {
  status: FixProductionStatus;
  // One or two sentences for people.
  summary: string;
}

/*
 * A name as a summary quotes it: on one line, and cut short with "…" when
 * it is long (a span can be named by a whole SQL statement).
 */
export function quoteName(name: string): string {
  const oneLine: string = name.replace(/\s+/g, " ").trim();

  return `"${
    oneLine.length > MAX_SUMMARY_NAME_LENGTH
      ? `${oneLine.slice(0, MAX_SUMMARY_NAME_LENGTH - 1)}…`
      : oneLine
  }"`;
}

// A verdict held to its column: a summary past it is cut short with "…".
export function fitVerdict(
  verdict: FixProductionVerdict,
): FixProductionVerdict {
  if (verdict.summary.length <= MAX_PRODUCTION_SUMMARY_LENGTH) {
    return verdict;
  }

  return {
    status: verdict.status,
    summary: `${verdict.summary.slice(0, MAX_PRODUCTION_SUMMARY_LENGTH - 1)}…`,
  };
}

/*
 * How far into its watch a deployed fix is: the time since the deploy's
 * rollout grace, never less than none.
 */
export function watchedMilliseconds(data: {
  deployedAt: Date;
  now: Date;
  rolloutGraceMinutes: number;
}): number {
  return Math.max(
    0,
    data.now.getTime() -
      (data.deployedAt.getTime() + data.rolloutGraceMinutes * 60 * 1000),
  );
}

// "1,204": a count as people read it.
export function formatCount(count: number): string {
  return Math.round(count).toLocaleString("en-US");
}

// How often the checks run (the Workers' VerifyFixesInProduction job).
export const CHECK_EVERY_MINUTES: number = 15;

// How often a deployed fix's telemetry is measured once it may be decided.
export const MEASURE_EVERY_MINUTES: number = 60;

/*
 * Whether a check measures a deployed fix's telemetry now. A p99 or a
 * search for what a fix adds reads far more than a count of exceptions,
 * and changes little from one check to the next: so it is read once the
 * fix has run minWatchHours, then at the first check of each hour after
 * that, and at every check once the watch is over and must be decided.
 */
export function isMeasureDue(data: {
  watchedMs: number;
  minWatchHours: number;
  maxWatchDays: number;
}): boolean {
  const pastMinimum: number = data.watchedMs - data.minWatchHours * HOUR_IN_MS;

  if (pastMinimum < 0) {
    return false;
  }

  if (data.watchedMs >= data.maxWatchDays * 24 * HOUR_IN_MS) {
    return true;
  }

  return (
    Math.floor(pastMinimum / (60 * 1000)) % MEASURE_EVERY_MINUTES <
    CHECK_EVERY_MINUTES
  );
}

// "version 2.3.2", "commit 1a2b3c4", or "a deploy".
export function describeDeploy(data: {
  version?: string | undefined;
  commitSha?: string | undefined;
}): string {
  if (data.version) {
    return `version ${data.version}`;
  }

  if (data.commitSha) {
    return `commit ${shortCommitSha(data.commitSha)}`;
  }

  return "a deploy";
}

// "30 minutes", "5 hours", "3 days".
export function describeDuration(milliseconds: number): string {
  const hours: number = milliseconds / HOUR_IN_MS;

  if (hours < 1) {
    const minutes: number = Math.max(1, Math.round(milliseconds / 60000));
    return `${minutes} minute${minutes === 1 ? "" : "s"}`;
  }

  if (hours < 48) {
    const wholeHours: number = Math.round(hours);
    return `${wholeHours} hour${wholeHours === 1 ? "" : "s"}`;
  }

  const days: number = Math.round(hours / 24);
  return `${days} day${days === 1 ? "" : "s"}`;
}

export function describeCount(count: number): string {
  return count === 1 ? "once" : `${formatCount(count)} times`;
}

/*
 * Whether a recorded deploy contains the fix: the same commit (either may be
 * abbreviated), or - by GitHub's compare of the fix's commit with the
 * deploy's - a later one. "behind" and "diverged" deploys do not contain it.
 */
export function deployContainsFix(data: {
  deployCommitSha: string;
  fixCommitSha: string;
  // GitHub's compare status for base = the fix, head = the deploy.
  compareStatus?: string | undefined;
}): boolean {
  const deploy: string = data.deployCommitSha.trim().toLowerCase();
  const fix: string = data.fixCommitSha.trim().toLowerCase();

  if (deploy && fix && (deploy.startsWith(fix) || fix.startsWith(deploy))) {
    return true;
  }

  return data.compareStatus === "ahead" || data.compareStatus === "identical";
}

/*
 * A merged fix no recorded deploy contains yet: still waited for, or, past
 * maxDeployWaitDays, Unverifiable.
 */
export function decideDeployWait(data: {
  mergedAt: Date;
  now: Date;
}): FixProductionVerdict | null {
  const waited: number = data.now.getTime() - data.mergedAt.getTime();

  if (waited < FIX_PRODUCTION_THRESHOLDS.maxDeployWaitDays * 24 * HOUR_IN_MS) {
    return null;
  }

  return {
    status: FixProductionStatus.Unverifiable,
    summary: `No recorded deploy of the service contained the fix in the ${FIX_PRODUCTION_THRESHOLDS.maxDeployWaitDays} days after it merged. Record deploys with their commit (the oneuptime deploy command, or the vcs.ref.head.revision resource attribute) to verify fixes in production.`,
  };
}

/*
 * A deployed fix, watched: Regressed on any occurrence since it shipped,
 * Verified once its quiet time would have held minExpectedOccurrences at
 * the rate before the fix (and at least minWatchHours), Unverifiable once
 * maxWatchDays passed without that, Watching until then.
 */
export function decideWatchVerdict(data: {
  deployedAt: Date;
  now: Date;
  // Occurrences since the deploy (after the rollout grace, or in its version).
  occurrencesSinceDeploy: number;
  // Occurrences in the baselineDays before the fix merged.
  baselineOccurrences: number;
  // describeDeploy's words for the deploy.
  deployLabel: string;
}): FixProductionVerdict {
  const thresholds: typeof FIX_PRODUCTION_THRESHOLDS =
    FIX_PRODUCTION_THRESHOLDS;

  if (data.occurrencesSinceDeploy > 0) {
    return {
      status: FixProductionStatus.Regressed,
      summary: `The exception happened ${describeCount(
        data.occurrencesSinceDeploy,
      )} after ${data.deployLabel} shipped the fix, so the fix did not stop it.`,
    };
  }

  const watchStart: number =
    data.deployedAt.getTime() + thresholds.rolloutGraceMinutes * 60 * 1000;
  const watched: number = Math.max(0, data.now.getTime() - watchStart);
  const watchedHours: number = watched / HOUR_IN_MS;
  const baselinePerHour: number =
    data.baselineOccurrences / (thresholds.baselineDays * 24);
  const expected: number = baselinePerHour * watchedHours;
  const before: string = `before the fix it happened ${describeCount(
    data.baselineOccurrences,
  )} in ${thresholds.baselineDays} days`;

  if (
    watchedHours >= thresholds.minWatchHours &&
    expected >= thresholds.minExpectedOccurrences
  ) {
    return {
      status: FixProductionStatus.Verified,
      summary: `No occurrence in the ${describeDuration(
        watched,
      )} since ${data.deployLabel} shipped the fix; ${before}.`,
    };
  }

  if (watchedHours >= thresholds.maxWatchDays * 24) {
    return {
      status: FixProductionStatus.Unverifiable,
      summary: `No occurrence in the ${describeDuration(
        watched,
      )} since ${data.deployLabel} shipped the fix, but ${before}: too rare for its absence to show the fix works.`,
    };
  }

  // Worded the same on every check, so a check that learns nothing writes nothing.
  return {
    status: FixProductionStatus.Watching,
    summary: `${capitalize(
      data.deployLabel,
    )} shipped the fix, and the exception has not happened since; ${before}.`,
  };
}

export function capitalize(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1);
}

/*
 * What a fix pull request's row records when GitHub says it merged.
 * Only the fields that are set: written straight into the row's update.
 */
export interface FixMergedFields {
  mergedAt: Date;
  mergeCommitSha?: string;
  productionCheck?: FixProductionCheck;
  productionStatus?: FixProductionStatus;
  productionStatusAt?: Date;
  productionSummary?: string;
}

/*
 * The merge commit and time, and - for a fix whose effect production shows
 * (FixProductionCheckHelper.forTaskType) - the start of its production
 * watch, and which check it is watched with.
 */
export function fieldsWhenMerged(data: {
  mergeCommitSha?: string | undefined;
  mergedAt?: Date | undefined;
  productionCheck: FixProductionCheck | null;
  now: Date;
}): FixMergedFields {
  return {
    mergedAt: data.mergedAt || data.now,
    ...(data.mergeCommitSha ? { mergeCommitSha: data.mergeCommitSha } : {}),
    ...(data.productionCheck
      ? {
          productionCheck: data.productionCheck,
          productionStatus: FixProductionStatus.AwaitingDeploy,
          productionStatusAt: data.now,
          productionSummary:
            "Merged. Waiting for a recorded deploy of the service that contains the fix.",
        }
      : {}),
  };
}

// --- TraceFailingOperation (watched under FixProductionCheck.Exception) ---

export const OPERATION_FAILURE_FIX_THRESHOLDS: {
  readonly rolloutGraceMinutes: number;
  readonly minWatchHours: number;
  readonly maxWatchDays: number;
  readonly baselineDays: number;
  readonly minSpans: number;
  readonly minFailedSpans: number;
  // Minimum relative reduction in failure rate (0.5 = 50% lower error rate).
  readonly minFailureReduction: number;
} = {
  rolloutGraceMinutes: FIX_PRODUCTION_THRESHOLDS.rolloutGraceMinutes,
  minWatchHours: 24,
  maxWatchDays: 7,
  baselineDays: 7,
  minSpans: 100,
  minFailedSpans: 10,
  minFailureReduction: 0.5,
};

export interface OperationFailureMeasure {
  spanCount: number;
  failedSpanCount: number;
}

function formatFailureRate(rate: number): string {
  const pct: number = rate * 100;

  if (!Number.isFinite(pct) || pct <= 0) {
    return "0%";
  }

  if (pct < 0.1) {
    return "<0.1%";
  }

  if (pct < 10) {
    return `${pct.toFixed(1)}%`;
  }

  return `${Math.round(pct)}%`;
}

export function decideOperationFailureBaseline(data: {
  baseline: OperationFailureMeasure;
  operationName: string;
}): FixProductionVerdict | null {
  const thresholds: typeof OPERATION_FAILURE_FIX_THRESHOLDS =
    OPERATION_FAILURE_FIX_THRESHOLDS;

  if (
    data.baseline.spanCount >= thresholds.minSpans &&
    data.baseline.failedSpanCount >= thresholds.minFailedSpans
  ) {
    return null;
  }

  return fitVerdict({
    status: FixProductionStatus.Unverifiable,
    summary: `Operation ${quoteName(data.operationName)} had ${formatCount(
      data.baseline.failedSpanCount,
    )} failed spans out of ${formatCount(data.baseline.spanCount)} in the ${
      thresholds.baselineDays
    } days before the fix merged: too few to compare failure rates against.`,
  });
}

export function decideOperationFailureVerdict(data: {
  deployedAt: Date;
  now: Date;
  baseline: OperationFailureMeasure;
  sinceDeploy: OperationFailureMeasure | null;
  deployLabel: string;
  operationName: string;
}): FixProductionVerdict {
  const thresholds: typeof OPERATION_FAILURE_FIX_THRESHOLDS =
    OPERATION_FAILURE_FIX_THRESHOLDS;
  const watched: number = watchedMilliseconds({
    deployedAt: data.deployedAt,
    now: data.now,
    rolloutGraceMinutes: thresholds.rolloutGraceMinutes,
  });
  const isOver: boolean = watched >= thresholds.maxWatchDays * 24 * HOUR_IN_MS;
  const opLabel: string = quoteName(data.operationName);
  const baselineRate: number =
    data.baseline.spanCount > 0
      ? data.baseline.failedSpanCount / data.baseline.spanCount
      : 0;

  const watching: (reason: string) => FixProductionVerdict = (
    reason: string,
  ): FixProductionVerdict => {
    return fitVerdict({
      status: FixProductionStatus.Watching,
      summary: `${capitalize(data.deployLabel)} shipped the fix. Operation ${opLabel} failed ${formatFailureRate(
        baselineRate,
      )} of the time in the ${
        thresholds.baselineDays
      } days before it merged; ${reason}`,
    });
  };

  if (watched < thresholds.minWatchHours * HOUR_IN_MS || !data.sinceDeploy) {
    return watching("it is compared again once the fix has run for a day.");
  }

  const since: OperationFailureMeasure = data.sinceDeploy;

  if (since.spanCount < thresholds.minSpans) {
    if (isOver) {
      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `Operation ${opLabel} ran ${describeCount(
          since.spanCount,
        )} in the ${describeDuration(watched)} since ${
          data.deployLabel
        } shipped the fix: too few to measure its failure rate.`,
      });
    }

    return watching("it has not run often enough since to compare.");
  }

  const sinceRate: number =
    since.spanCount > 0 ? since.failedSpanCount / since.spanCount : 0;
  const ratio: number = baselineRate > 0 ? sinceRate / baselineRate : 1;
  const sinceWords: string = `in the ${describeDuration(watched)} since ${
    data.deployLabel
  } shipped the fix (${formatCount(since.failedSpanCount)} of ${formatCount(
    since.spanCount,
  )} spans)`;

  if (ratio <= 1 - thresholds.minFailureReduction) {
    return fitVerdict({
      status: FixProductionStatus.Verified,
      summary: `The failure rate of ${opLabel} fell from ${formatFailureRate(
        baselineRate,
      )} to ${formatFailureRate(sinceRate)} ${sinceWords}.`,
    });
  }

  if (ratio >= 1) {
    return fitVerdict({
      status: FixProductionStatus.Regressed,
      summary: `Operation ${opLabel} still fails ${formatFailureRate(
        sinceRate,
      )} of the time ${sinceWords}, against ${formatFailureRate(
        baselineRate,
      )} before the fix merged.`,
    });
  }

  if (isOver) {
    return fitVerdict({
      status: FixProductionStatus.Unverifiable,
      summary: `The failure rate of ${opLabel} fell from ${formatFailureRate(
        baselineRate,
      )} to ${formatFailureRate(sinceRate)} ${sinceWords}: ${Math.round(
        (1 - ratio) * 100,
      )}% lower, too little to confirm the fix.`,
    });
  }

  return watching(
    `its failure rate is lower since, but not yet by ${Math.round(
      thresholds.minFailureReduction * 100,
    )}%.`,
  );
}

// --- ExceptionMissingStackTrace (watched under FixProductionCheck.Exception) ---

export const MISSING_STACK_TRACE_FIX_THRESHOLDS: {
  readonly rolloutGraceMinutes: number;
  readonly minWatchHours: number;
  readonly maxWatchDays: number;
  readonly baselineDays: number;
  // Minimum exceptions since deploy with 0 stack traces before calling Regressed.
  readonly minExceptions: number;
} = {
  rolloutGraceMinutes: FIX_PRODUCTION_THRESHOLDS.rolloutGraceMinutes,
  minWatchHours: 24,
  maxWatchDays: 7,
  baselineDays: 7,
  minExceptions: 5,
};

export interface MissingStackTraceMeasure {
  totalCount: number;
  withStackTraceCount: number;
}

export function decideMissingStackTraceBaseline(data: {
  baseline: MissingStackTraceMeasure;
  serviceLabel: string;
}): FixProductionVerdict | null {
  const missing: number = Math.max(
    0,
    data.baseline.totalCount - data.baseline.withStackTraceCount,
  );

  if (missing > 0) {
    return null;
  }

  return fitVerdict({
    status: FixProductionStatus.Unverifiable,
    summary: `${capitalize(
      data.serviceLabel,
    )} recorded no exceptions missing stack traces in the ${
      MISSING_STACK_TRACE_FIX_THRESHOLDS.baselineDays
    } days before the fix merged, so there is no baseline to compare against.`,
  });
}

export function decideMissingStackTraceVerdict(data: {
  deployedAt: Date;
  now: Date;
  baseline: MissingStackTraceMeasure;
  sinceDeploy: MissingStackTraceMeasure | null;
  deployLabel: string;
  serviceLabel: string;
}): FixProductionVerdict {
  const thresholds: typeof MISSING_STACK_TRACE_FIX_THRESHOLDS =
    MISSING_STACK_TRACE_FIX_THRESHOLDS;
  const watched: number = watchedMilliseconds({
    deployedAt: data.deployedAt,
    now: data.now,
    rolloutGraceMinutes: thresholds.rolloutGraceMinutes,
  });
  const isOver: boolean = watched >= thresholds.maxWatchDays * 24 * HOUR_IN_MS;

  const watching: (reason: string) => FixProductionVerdict = (
    reason: string,
  ): FixProductionVerdict => {
    return fitVerdict({
      status: FixProductionStatus.Watching,
      summary: `${capitalize(data.deployLabel)} shipped the fix; watching exceptions from ${
        data.serviceLabel
      } (${reason}).`,
    });
  };

  if (watched < thresholds.minWatchHours * HOUR_IN_MS || !data.sinceDeploy) {
    return watching("it is checked again once the fix has run for a day");
  }

  const since: MissingStackTraceMeasure = data.sinceDeploy;
  const sinceWords: string = `in the ${describeDuration(watched)} since ${
    data.deployLabel
  } shipped the fix`;
  const baselineShare: number =
    data.baseline.totalCount > 0
      ? data.baseline.withStackTraceCount / data.baseline.totalCount
      : 0;
  const sinceShare: number =
    since.totalCount > 0 ? since.withStackTraceCount / since.totalCount : 0;

  if (
    since.withStackTraceCount > 0 &&
    (baselineShare === 0 || sinceShare >= Math.min(1, baselineShare + 0.25))
  ) {
    return fitVerdict({
      status: FixProductionStatus.Verified,
      summary: `${formatCount(since.withStackTraceCount)} of ${formatCount(
        since.totalCount,
      )} exceptions from ${
        data.serviceLabel
      } carried stack traces ${sinceWords}.`,
    });
  }

  if (
    since.totalCount >= thresholds.minExceptions &&
    sinceShare <= baselineShare
  ) {
    return fitVerdict({
      status: FixProductionStatus.Regressed,
      summary: `${formatCount(
        since.totalCount - since.withStackTraceCount,
      )} of ${formatCount(since.totalCount)} exceptions from ${
        data.serviceLabel
      } still arrived without stack traces ${sinceWords}.`,
    });
  }

  if (isOver) {
    return fitVerdict({
      status: FixProductionStatus.Unverifiable,
      summary:
        since.totalCount === 0
          ? `${capitalize(
              data.serviceLabel,
            )} recorded no exceptions ${sinceWords}, so whether stack traces now arrive cannot be told.`
          : `Only ${formatCount(since.withStackTraceCount)} of ${formatCount(
              since.totalCount,
            )} exceptions from ${
              data.serviceLabel
            } carried stack traces ${sinceWords}: too little to confirm the fix.`,
    });
  }

  return watching("waiting for more exceptions to confirm stack traces arrive");
}
