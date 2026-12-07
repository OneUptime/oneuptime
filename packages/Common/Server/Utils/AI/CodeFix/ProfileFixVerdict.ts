import FixProductionStatus from "../../../../Types/AI/FixProductionStatus";
import {
  ProfileCategory,
  formatProfileShare,
  getProfileCategoryNoun,
  isProfileCategory,
} from "../../../../Utils/Profiles/ProfileTypes";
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
 * Whether a merged AI profile fix reduced a slow function's own-code share
 * in production - the pure decisions behind ProfileFixWatch, so every
 * threshold is pinned by tests.
 *
 * A profile fix (ProfileHotspot) names one function of a service's own code
 * and the profile kind it was hot in (CPU time, wall time, etc.). Its
 * own-code share in the week before the merge is the baseline; its own-code
 * share after the deploy (from the rollout grace on) shows whether the fix
 * worked.
 *
 * Conservative both ways, because a profile's shares move with traffic mix:
 * no verdict before the fix has run a whole day on enough profile samples.
 * Then a share at least a quarter lower (including 0% when the function is
 * optimized away) is Verified, one no lower at all is Regressed (and the
 * ProfileHotspot insight reopens), and anything between is watched until
 * maxWatchDays, when it is Unverifiable.
 */

export const PROFILE_FIX_THRESHOLDS: {
  readonly rolloutGraceMinutes: number;
  // The least time a deployed fix runs before its profile share is compared.
  readonly minWatchHours: number;
  // The longest a deployed fix is watched; after it, it is decided either way.
  readonly maxWatchDays: number;
  // The window before the merge whose share is the baseline.
  readonly baselineDays: number;
  // Total samples the service's profile window needs before a share means anything.
  readonly minWindowSamples: number;
  // How much lower ownShare must be, as a fraction, to count as faster.
  readonly minImprovement: number;
} = {
  rolloutGraceMinutes: FIX_PRODUCTION_THRESHOLDS.rolloutGraceMinutes,
  minWatchHours: 24,
  maxWatchDays: 7,
  baselineDays: 7,
  minWindowSamples: 200,
  minImprovement: 0.25,
};

// A function's own-code share over a profile window.
export interface ProfileMeasure {
  // 0-100: the function's own-code share of the service's profile window.
  ownShare: number;
  // Total profile samples in the service's window.
  windowSampleCount: number;
  // Samples through the function (0 if optimized away or not sampled).
  functionSampleCount: number;
}

// Human-readable name for the function being watched.
export function describeProfileFunction(data: {
  functionName: string;
  fileName?: string | undefined;
}): string {
  return quoteName(data.functionName);
}

// Human-readable noun for the profile category ("CPU time", "wall time", etc.).
export function describeProfileCategory(category: string | undefined): string {
  if (category && isProfileCategory(category.toLowerCase())) {
    return getProfileCategoryNoun(category.toLowerCase() as ProfileCategory);
  }

  return "profile time";
}

/*
 * A baseline too thin to compare with: Unverifiable at once, before any
 * deploy - no later check can add profile samples to the week before merge.
 */
export function decideProfileBaseline(data: {
  baseline: ProfileMeasure;
  functionLabel: string;
  categoryNoun: string;
}): FixProductionVerdict | null {
  if (
    Number.isFinite(data.baseline.ownShare) &&
    data.baseline.ownShare > 0 &&
    data.baseline.windowSampleCount >= PROFILE_FIX_THRESHOLDS.minWindowSamples
  ) {
    return null;
  }

  if (
    data.baseline.windowSampleCount < PROFILE_FIX_THRESHOLDS.minWindowSamples
  ) {
    return fitVerdict({
      status: FixProductionStatus.Unverifiable,
      summary: `The service recorded ${formatCount(
        data.baseline.windowSampleCount,
      )} profile samples in the ${
        PROFILE_FIX_THRESHOLDS.baselineDays
      } days before the fix merged: too few to measure ${
        data.functionLabel
      }'s share of ${data.categoryNoun} against.`,
    });
  }

  return fitVerdict({
    status: FixProductionStatus.Unverifiable,
    summary: `${capitalize(data.functionLabel)} took 0% of ${
      data.categoryNoun
    } in the ${
      PROFILE_FIX_THRESHOLDS.baselineDays
    } days before the fix merged, so there is no baseline share to compare against.`,
  });
}

/*
 * A deployed profile fix, measured: Watching until it has run minWatchHours
 * on minWindowSamples samples; then Verified when ownShare is at least
 * minImprovement lower than baseline (including 0%), Regressed when it is
 * not lower at all, and watched until maxWatchDays in between, when it is
 * Unverifiable.
 */
export function decideProfileVerdict(data: {
  deployedAt: Date;
  now: Date;
  baseline: ProfileMeasure;
  // The deployed fix's profile reading; null before it is read (too early).
  sinceDeploy: ProfileMeasure | null;
  // describeDeploy's words for the deploy.
  deployLabel: string;
  // describeProfileFunction's words for the function.
  functionLabel: string;
  // describeProfileCategory's words for the profile category.
  categoryNoun: string;
}): FixProductionVerdict {
  const thresholds: typeof PROFILE_FIX_THRESHOLDS = PROFILE_FIX_THRESHOLDS;
  const watched: number = watchedMilliseconds({
    deployedAt: data.deployedAt,
    now: data.now,
    rolloutGraceMinutes: thresholds.rolloutGraceMinutes,
  });
  const isOver: boolean = watched >= thresholds.maxWatchDays * 24 * HOUR_IN_MS;

  // Worded the same on every check, so a check that learns nothing writes nothing.
  const watching: (reason: string) => FixProductionVerdict = (
    reason: string,
  ): FixProductionVerdict => {
    return fitVerdict({
      status: FixProductionStatus.Watching,
      summary: `${capitalize(data.deployLabel)} shipped the fix. ${capitalize(
        data.functionLabel,
      )} took ${formatProfileShare(data.baseline.ownShare)} of ${
        data.categoryNoun
      } in the ${thresholds.baselineDays} days before it merged; ${reason}`,
    });
  };

  if (watched < thresholds.minWatchHours * HOUR_IN_MS || !data.sinceDeploy) {
    return watching("it is compared again once the fix has run for a day.");
  }

  const since: ProfileMeasure = data.sinceDeploy;

  if (since.windowSampleCount < thresholds.minWindowSamples) {
    if (isOver) {
      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `The service recorded ${formatCount(
          since.windowSampleCount,
        )} profile samples in the ${describeDuration(watched)} since ${
          data.deployLabel
        } shipped the fix: too few to measure ${data.functionLabel}'s share of ${
          data.categoryNoun
        }.`,
      });
    }

    return watching("there are not enough profile samples yet to compare.");
  }

  const safeSinceShare: number = Number.isFinite(since.ownShare)
    ? Math.max(0, since.ownShare)
    : data.baseline.ownShare;
  const ratio: number =
    data.baseline.ownShare > 0 ? safeSinceShare / data.baseline.ownShare : 1;
  const sinceWords: string = `in the ${describeDuration(watched)} since ${
    data.deployLabel
  } shipped the fix (${formatCount(since.windowSampleCount)} samples)`;

  if (ratio <= 1 - thresholds.minImprovement) {
    return fitVerdict({
      status: FixProductionStatus.Verified,
      summary: `${capitalize(data.functionLabel)}'s share of ${
        data.categoryNoun
      } fell from ${formatProfileShare(
        data.baseline.ownShare,
      )} to ${formatProfileShare(safeSinceShare)} ${sinceWords}.`,
    });
  }

  if (ratio >= 1) {
    return fitVerdict({
      status: FixProductionStatus.Regressed,
      summary: `${capitalize(data.functionLabel)} still takes ${formatProfileShare(
        safeSinceShare,
      )} of ${data.categoryNoun} ${sinceWords}, against ${formatProfileShare(
        data.baseline.ownShare,
      )} in the ${
        thresholds.baselineDays
      } days before it merged, so the fix did not make it faster.`,
    });
  }

  if (isOver) {
    return fitVerdict({
      status: FixProductionStatus.Unverifiable,
      summary: `${capitalize(data.functionLabel)}'s share of ${
        data.categoryNoun
      } fell from ${formatProfileShare(
        data.baseline.ownShare,
      )} to ${formatProfileShare(safeSinceShare)} ${sinceWords}: ${Math.round(
        (1 - ratio) * 100,
      )}% lower, too little to tell the fix from normal variation.`,
    });
  }

  return watching(
    `its share is lower since, but not yet by ${Math.round(
      thresholds.minImprovement * 100,
    )}%.`,
  );
}
