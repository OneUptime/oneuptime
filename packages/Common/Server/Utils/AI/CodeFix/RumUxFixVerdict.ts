import { RumUxFixKind } from "../../../../Types/AI/FixProductionBaseline";
import FixProductionStatus from "../../../../Types/AI/FixProductionStatus";
import {
  CORE_WEB_VITAL_RULES,
  CoreWebVitalKey,
} from "../SRE/Insights/Detectors/RumWebVitalsRegressionDetector";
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
 * Whether a merged AI frontend UX fix improved user experience in production -
 * the pure decisions behind RumUxFixWatch (#13208), so every threshold is
 * pinned by unit tests.
 *
 * Covers all three RUM UX regression categories:
 *
 *   - Frustration (RumFrustrationSpike): compares per-session frustration rate
 *     on the route before merge vs after deploy. Verified once frustration
 *     drops by >=40% relative or falls to/below the healthy floor (0.02
 *     events/session) with sufficient sessions; Regressed when frustration
 *     stays at or above baseline; Watching/Unverifiable when traffic is too
 *     thin or the change is marginal.
 *   - WebVitals (RumWebVitalsRegression): compares p75 LCP, INP, or CLS
 *     before merge vs after deploy. Verified when p75 drops out of Poor or
 *     improves by >=15% relative with sufficient samples; Regressed when it
 *     stays Poor (without >=15% improvement) or worsens; Watching/Unverifiable
 *     when samples are thin or improvement outside Poor is marginal.
 *   - Funnel (ProductFunnelDrop): compares step conversion rate (0-100%) after
 *     deploy against the regressed pre-merge baseline and the prior healthy
 *     baseline. Verified once >=50% of the prior conversion drop is recovered
 *     with sufficient entered sessions; Regressed when conversion stays at or
 *     below the depressed rate; Watching/Unverifiable when sessions are thin
 *     or recovery is partial.
 */

export const RUM_UX_FIX_THRESHOLDS: {
  readonly rolloutGraceMinutes: number;
  // Minimum hours a deployed fix runs before post-deploy RUM telemetry is judged.
  readonly minWatchHours: number;
  // Maximum days a deployed fix is watched before deciding Unverifiable.
  readonly maxWatchDays: number;
  // Pre-merge window (hours) measured for the baseline (24h so recent spikes are not diluted).
  readonly baselineWindowHours: number;
  // Minimum sessions on each side for Frustration verification.
  readonly minFrustrationSessions: number;
  // Fractional drop required for Frustration verification (0.4 = >=40% drop).
  readonly minFrustrationRelativeDrop: number;
  // Healthy floor (events/session): dropping from above this to <= this verifies the fix.
  readonly frustrationHealthyFloorRate: number;
  // Minimum vital observations on each side for WebVitals verification.
  readonly minWebVitalSamples: number;
  // Fractional reduction in p75 required for WebVitals verification (0.15 = >=15% improvement).
  readonly minWebVitalRelativeImprovement: number;
  // Minimum entered sessions on each side for Funnel verification.
  readonly minFunnelSessions: number;
  // Fraction of the prior drop that must be recovered for Funnel verification (0.5 = >=50%).
  readonly minFunnelDropRecovery: number;
  // Minimum prior percentage-point drop required to measure funnel recovery.
  readonly minFunnelBaselineDropPp: number;
} = {
  rolloutGraceMinutes: FIX_PRODUCTION_THRESHOLDS.rolloutGraceMinutes,
  minWatchHours: 24,
  maxWatchDays: 7,
  baselineWindowHours: 24,
  minFrustrationSessions: 30,
  minFrustrationRelativeDrop: 0.4,
  frustrationHealthyFloorRate: 0.02,
  minWebVitalSamples: 30,
  minWebVitalRelativeImprovement: 0.15,
  minFunnelSessions: 30,
  minFunnelDropRecovery: 0.5,
  minFunnelBaselineDropPp: 1,
};

/*
 * Reading over one window for a RUM UX production check:
 *   - Frustration: value = frustration events per session (>= 0), sampleCount = sessions
 *   - WebVitals:   value = p75 (ms for LCP/INP, score for CLS), sampleCount = observations
 *   - Funnel:      value = step conversion rate (0-100%), sampleCount = entered sessions
 */
export interface RumUxMeasure {
  value: number;
  sampleCount: number;
  eventCount?: number | undefined;
  convertedCount?: number | undefined;
}

export function getWebVitalPoorThreshold(vitalKey: CoreWebVitalKey): number {
  return CORE_WEB_VITAL_RULES[vitalKey].poorThreshold;
}

export function formatRumUxFrustrationRate(rate: number): string {
  if (!Number.isFinite(rate) || rate <= 0) {
    return "0/session";
  }

  if (rate < 0.01) {
    return "<0.01/session";
  }

  return `${rate.toFixed(2)}/session`;
}

export function formatRumUxVitalValue(
  vitalKey: CoreWebVitalKey,
  value: number,
): string {
  const safe: number = Number.isFinite(value) ? Math.max(0, value) : 0;

  if (vitalKey === "cls") {
    return safe.toFixed(3);
  }

  return `${formatCount(safe)}\u00A0ms`;
}

export function formatRumUxConversionRate(percent: number): string {
  if (!Number.isFinite(percent) || percent <= 0) {
    return "0%";
  }

  const clamped: number = Math.min(100, percent);

  if (clamped >= 99.95) {
    return "100%";
  }

  return `${clamped.toFixed(1)}%`;
}

// Human-readable subject for a RUM UX verdict summary (every untrusted string quoted & bounded).
export function describeRumUxSubject(data: {
  kind: RumUxFixKind;
  rumApplicationName?: string | undefined;
  route?: string | undefined;
  vitalKey?: CoreWebVitalKey | undefined;
  vitalName?: string | undefined;
  funnelName?: string | undefined;
  fromStepName?: string | undefined;
  toStepName?: string | undefined;
}): string {
  const appSuffix: string = data.rumApplicationName
    ? ` in ${quoteName(data.rumApplicationName)}`
    : "";

  switch (data.kind) {
    case RumUxFixKind.Frustration:
      return data.route
        ? `user frustration on ${quoteName(data.route)}${appSuffix}`
        : `user frustration${appSuffix}`;

    case RumUxFixKind.WebVitals: {
      const vitalLabel: string = data.vitalKey
        ? data.vitalKey.toUpperCase()
        : data.vitalName
          ? quoteName(data.vitalName)
          : "Web Vital";
      const routePart: string = data.route
        ? ` on ${quoteName(data.route)}`
        : "";
      return `p75 ${vitalLabel}${routePart}${appSuffix}`;
    }

    case RumUxFixKind.Funnel: {
      if (data.fromStepName && data.toStepName) {
        return `funnel conversion ${quoteName(
          `${data.fromStepName} -> ${data.toStepName}`,
        )}${appSuffix}`;
      }
      if (data.funnelName) {
        return `funnel conversion for ${quoteName(data.funnelName)}${appSuffix}`;
      }
      return `funnel step conversion${appSuffix}`;
    }
  }
}

/*
 * A baseline too thin or non-regressed to compare against: Unverifiable at
 * once before waiting for a deploy.
 */
export function decideRumUxBaseline(data: {
  kind: RumUxFixKind;
  baseline: RumUxMeasure;
  // Funnel only: prior healthy conversion rate (0-100%) before the drop.
  targetValue?: number | undefined;
  vitalKey?: CoreWebVitalKey | undefined;
  subjectLabel: string;
}): FixProductionVerdict | null {
  const thresholds: typeof RUM_UX_FIX_THRESHOLDS = RUM_UX_FIX_THRESHOLDS;
  const windowHours: number = thresholds.baselineWindowHours;

  switch (data.kind) {
    case RumUxFixKind.Frustration: {
      if (data.baseline.sampleCount < thresholds.minFrustrationSessions) {
        return fitVerdict({
          status: FixProductionStatus.Unverifiable,
          summary: `${capitalize(data.subjectLabel)} had ${formatCount(
            data.baseline.sampleCount,
          )} sessions in the ${windowHours} hours before the fix merged: too few to verify a frustration drop against.`,
        });
      }

      if (!Number.isFinite(data.baseline.value) || data.baseline.value <= 0) {
        return fitVerdict({
          status: FixProductionStatus.Unverifiable,
          summary: `${capitalize(
            data.subjectLabel,
          )} recorded 0 frustration events per session in the ${windowHours} hours before the fix merged, so there is no elevated baseline to compare against.`,
        });
      }

      return null;
    }

    case RumUxFixKind.WebVitals: {
      if (data.baseline.sampleCount < thresholds.minWebVitalSamples) {
        return fitVerdict({
          status: FixProductionStatus.Unverifiable,
          summary: `${capitalize(data.subjectLabel)} recorded ${formatCount(
            data.baseline.sampleCount,
          )} samples in the ${windowHours} hours before the fix merged: too few to measure p75 against.`,
        });
      }

      if (!Number.isFinite(data.baseline.value) || data.baseline.value <= 0) {
        return fitVerdict({
          status: FixProductionStatus.Unverifiable,
          summary: `${capitalize(
            data.subjectLabel,
          )} had no positive baseline p75 in the ${windowHours} hours before the fix merged, so improvement cannot be verified.`,
        });
      }

      return null;
    }

    case RumUxFixKind.Funnel: {
      if (data.baseline.sampleCount < thresholds.minFunnelSessions) {
        return fitVerdict({
          status: FixProductionStatus.Unverifiable,
          summary: `${capitalize(data.subjectLabel)} had ${formatCount(
            data.baseline.sampleCount,
          )} entered sessions in the ${windowHours} hours before the fix merged: too few to verify conversion recovery against.`,
        });
      }

      if (
        !Number.isFinite(data.baseline.value) ||
        data.targetValue === undefined ||
        !Number.isFinite(data.targetValue) ||
        data.targetValue - data.baseline.value <
          thresholds.minFunnelBaselineDropPp
      ) {
        return fitVerdict({
          status: FixProductionStatus.Unverifiable,
          summary: `${capitalize(
            data.subjectLabel,
          )} had not dropped meaningfully below its prior healthy baseline before the fix merged, so recovery cannot be verified.`,
        });
      }

      return null;
    }
  }
}

/*
 * Post-deploy verdict evaluator for a RUM UX fix: Watching until minWatchHours
 * and minimum session/sample volume are reached; then Verified / Regressed /
 * Watching / Unverifiable according to the kind's improvement criteria.
 */
export function decideRumUxVerdict(data: {
  kind: RumUxFixKind;
  deployedAt: Date;
  now: Date;
  baseline: RumUxMeasure;
  // Funnel only: prior healthy conversion rate (0-100%) before the drop.
  targetValue?: number | undefined;
  // Post-deploy measurement; null before it is due to be read.
  sinceDeploy: RumUxMeasure | null;
  // describeDeploy's words for the deploy.
  deployLabel: string;
  // describeRumUxSubject's words for what is measured.
  subjectLabel: string;
  vitalKey?: CoreWebVitalKey | undefined;
}): FixProductionVerdict {
  const thresholds: typeof RUM_UX_FIX_THRESHOLDS = RUM_UX_FIX_THRESHOLDS;
  const watched: number = watchedMilliseconds({
    deployedAt: data.deployedAt,
    now: data.now,
    rolloutGraceMinutes: thresholds.rolloutGraceMinutes,
  });
  const isOver: boolean = watched >= thresholds.maxWatchDays * 24 * HOUR_IN_MS;
  const deploy: string = capitalize(data.deployLabel);

  // Worded identically on every check so an unchanged watch writes nothing.
  const watching: (reason: string) => FixProductionVerdict = (
    reason: string,
  ): FixProductionVerdict => {
    return fitVerdict({
      status: FixProductionStatus.Watching,
      summary: `${deploy} shipped the fix for ${data.subjectLabel}; ${reason}`,
    });
  };

  if (watched < thresholds.minWatchHours * HOUR_IN_MS || !data.sinceDeploy) {
    return watching("it is compared again once the fix has run for a day.");
  }

  const since: RumUxMeasure = data.sinceDeploy;

  switch (data.kind) {
    case RumUxFixKind.Frustration:
      return decideFrustrationVerdict({
        baseline: data.baseline,
        since,
        watched,
        isOver,
        deployLabel: data.deployLabel,
        subjectLabel: data.subjectLabel,
        watching,
      });

    case RumUxFixKind.WebVitals:
      return decideWebVitalsVerdict({
        baseline: data.baseline,
        since,
        watched,
        isOver,
        deployLabel: data.deployLabel,
        subjectLabel: data.subjectLabel,
        vitalKey: data.vitalKey || "lcp",
        watching,
      });

    case RumUxFixKind.Funnel:
      return decideFunnelVerdict({
        baseline: data.baseline,
        targetValue: data.targetValue,
        since,
        watched,
        isOver,
        deployLabel: data.deployLabel,
        subjectLabel: data.subjectLabel,
        watching,
      });
  }
}

function decideFrustrationVerdict(data: {
  baseline: RumUxMeasure;
  since: RumUxMeasure;
  watched: number;
  isOver: boolean;
  deployLabel: string;
  subjectLabel: string;
  watching: (reason: string) => FixProductionVerdict;
}): FixProductionVerdict {
  const thresholds: typeof RUM_UX_FIX_THRESHOLDS = RUM_UX_FIX_THRESHOLDS;
  const baselineRate: number =
    Number.isFinite(data.baseline.value) && data.baseline.value > 0
      ? data.baseline.value
      : 0;

  if (data.since.sampleCount < thresholds.minFrustrationSessions) {
    if (data.isOver) {
      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `${capitalize(data.subjectLabel)} had ${formatCount(
          data.since.sampleCount,
        )} sessions in the ${describeDuration(data.watched)} since ${
          data.deployLabel
        } shipped the fix: too few to tell whether frustration dropped.`,
      });
    }

    return data.watching("there are not enough sessions yet to compare.");
  }

  if (baselineRate <= 0) {
    return fitVerdict({
      status: FixProductionStatus.Unverifiable,
      summary: `${capitalize(
        data.subjectLabel,
      )} had no positive baseline frustration rate to compare against.`,
    });
  }

  const sinceRate: number = Number.isFinite(data.since.value)
    ? Math.max(0, data.since.value)
    : baselineRate;
  const ratio: number = sinceRate / baselineRate;
  const relativeDrop: number = 1 - ratio;
  const sinceWords: string = `in the ${describeDuration(data.watched)} since ${
    data.deployLabel
  } shipped the fix (${formatCount(data.since.sampleCount)} sessions)`;

  const droppedByEnough: boolean =
    relativeDrop >= thresholds.minFrustrationRelativeDrop;
  const droppedBelowFloor: boolean =
    baselineRate > thresholds.frustrationHealthyFloorRate &&
    sinceRate <= thresholds.frustrationHealthyFloorRate;

  if (droppedByEnough || droppedBelowFloor) {
    return fitVerdict({
      status: FixProductionStatus.Verified,
      summary: `${capitalize(
        data.subjectLabel,
      )} dropped from ${formatRumUxFrustrationRate(
        baselineRate,
      )} to ${formatRumUxFrustrationRate(sinceRate)} ${sinceWords}.`,
    });
  }

  if (ratio >= 1) {
    return fitVerdict({
      status: FixProductionStatus.Regressed,
      summary: `${capitalize(
        data.subjectLabel,
      )} remained elevated at ${formatRumUxFrustrationRate(
        sinceRate,
      )} ${sinceWords}, against ${formatRumUxFrustrationRate(
        baselineRate,
      )} before merge, so the fix did not reduce user frustration.`,
    });
  }

  if (data.isOver) {
    return fitVerdict({
      status: FixProductionStatus.Unverifiable,
      summary: `${capitalize(
        data.subjectLabel,
      )} moved from ${formatRumUxFrustrationRate(
        baselineRate,
      )} to ${formatRumUxFrustrationRate(sinceRate)} ${sinceWords}: ${Math.round(
        relativeDrop * 100,
      )}% lower, too little to tell the fix from normal variation.`,
    });
  }

  return data.watching(
    `frustration is lower since, but not yet by ${Math.round(
      thresholds.minFrustrationRelativeDrop * 100,
    )}%.`,
  );
}

function decideWebVitalsVerdict(data: {
  baseline: RumUxMeasure;
  since: RumUxMeasure;
  watched: number;
  isOver: boolean;
  deployLabel: string;
  subjectLabel: string;
  vitalKey: CoreWebVitalKey;
  watching: (reason: string) => FixProductionVerdict;
}): FixProductionVerdict {
  const thresholds: typeof RUM_UX_FIX_THRESHOLDS = RUM_UX_FIX_THRESHOLDS;
  const baselineP75: number =
    Number.isFinite(data.baseline.value) && data.baseline.value > 0
      ? data.baseline.value
      : 0;

  if (data.since.sampleCount < thresholds.minWebVitalSamples) {
    if (data.isOver) {
      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `${capitalize(data.subjectLabel)} recorded ${formatCount(
          data.since.sampleCount,
        )} samples in the ${describeDuration(data.watched)} since ${
          data.deployLabel
        } shipped the fix: too few to measure p75.`,
      });
    }

    return data.watching(
      "there are not enough Web Vitals samples yet to compare.",
    );
  }

  if (baselineP75 <= 0) {
    return fitVerdict({
      status: FixProductionStatus.Unverifiable,
      summary: `${capitalize(
        data.subjectLabel,
      )} had no positive baseline p75 to compare against.`,
    });
  }

  const sinceP75: number = Number.isFinite(data.since.value)
    ? Math.max(0, data.since.value)
    : baselineP75;
  const ratio: number = sinceP75 / baselineP75;
  const relativeImprovement: number = 1 - ratio;
  const poorThreshold: number = getWebVitalPoorThreshold(data.vitalKey);
  const wasPoor: boolean = baselineP75 > poorThreshold;
  const isStillPoor: boolean = sinceP75 > poorThreshold;
  const droppedOutOfPoor: boolean = wasPoor && !isStillPoor;
  const improvedByEnough: boolean =
    relativeImprovement >= thresholds.minWebVitalRelativeImprovement;

  const baselineText: string = formatRumUxVitalValue(
    data.vitalKey,
    baselineP75,
  );
  const sinceText: string = formatRumUxVitalValue(data.vitalKey, sinceP75);
  const sinceWords: string = `in the ${describeDuration(data.watched)} since ${
    data.deployLabel
  } shipped the fix (${formatCount(data.since.sampleCount)} samples)`;

  if (droppedOutOfPoor || improvedByEnough) {
    const outOfPoorNote: string = droppedOutOfPoor
      ? " (out of Poor threshold)"
      : "";

    return fitVerdict({
      status: FixProductionStatus.Verified,
      summary: `${capitalize(
        data.subjectLabel,
      )} improved from ${baselineText} to ${sinceText}${outOfPoorNote} ${sinceWords}.`,
    });
  }

  if (ratio >= 1 || isStillPoor) {
    const reason: string =
      ratio >= 1
        ? `did not improve (${sinceText} vs ${baselineText} before merge)`
        : `remained Poor at ${sinceText} (vs ${baselineText} before merge)`;

    return fitVerdict({
      status: FixProductionStatus.Regressed,
      summary: `${capitalize(
        data.subjectLabel,
      )} ${reason} ${sinceWords}, so the fix did not resolve the Web Vital regression.`,
    });
  }

  if (data.isOver) {
    return fitVerdict({
      status: FixProductionStatus.Unverifiable,
      summary: `${capitalize(
        data.subjectLabel,
      )} moved from ${baselineText} to ${sinceText} ${sinceWords}: ${Math.round(
        relativeImprovement * 100,
      )}% better, too little to tell the fix from normal variation.`,
    });
  }

  return data.watching(
    `p75 is lower since, but not yet by ${Math.round(
      thresholds.minWebVitalRelativeImprovement * 100,
    )}%.`,
  );
}

function decideFunnelVerdict(data: {
  baseline: RumUxMeasure;
  targetValue: number | undefined;
  since: RumUxMeasure;
  watched: number;
  isOver: boolean;
  deployLabel: string;
  subjectLabel: string;
  watching: (reason: string) => FixProductionVerdict;
}): FixProductionVerdict {
  const thresholds: typeof RUM_UX_FIX_THRESHOLDS = RUM_UX_FIX_THRESHOLDS;

  if (data.since.sampleCount < thresholds.minFunnelSessions) {
    if (data.isOver) {
      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `${capitalize(data.subjectLabel)} had ${formatCount(
          data.since.sampleCount,
        )} entered sessions in the ${describeDuration(data.watched)} since ${
          data.deployLabel
        } shipped the fix: too few to verify conversion recovery.`,
      });
    }

    return data.watching(
      "there are not enough funnel sessions yet to compare.",
    );
  }

  const baselineRate: number = Number.isFinite(data.baseline.value)
    ? Math.max(0, Math.min(100, data.baseline.value))
    : 0;
  const priorHealthyRate: number | undefined =
    data.targetValue !== undefined && Number.isFinite(data.targetValue)
      ? Math.max(0, Math.min(100, data.targetValue))
      : undefined;
  const priorDropPp: number =
    priorHealthyRate !== undefined ? priorHealthyRate - baselineRate : 0;

  if (priorHealthyRate === undefined || priorDropPp <= 0) {
    return fitVerdict({
      status: FixProductionStatus.Unverifiable,
      summary: `${capitalize(
        data.subjectLabel,
      )} has no prior healthy conversion baseline above its pre-merge rate to verify recovery against.`,
    });
  }

  const sinceRate: number = Number.isFinite(data.since.value)
    ? Math.max(0, Math.min(100, data.since.value))
    : baselineRate;
  const recoveredPp: number = sinceRate - baselineRate;
  const recoveryFraction: number = recoveredPp / priorDropPp;
  const sinceWords: string = `in the ${describeDuration(data.watched)} since ${
    data.deployLabel
  } shipped the fix (${formatCount(data.since.sampleCount)} sessions)`;

  if (recoveryFraction >= thresholds.minFunnelDropRecovery) {
    return fitVerdict({
      status: FixProductionStatus.Verified,
      summary: `${capitalize(
        data.subjectLabel,
      )} recovered from ${formatRumUxConversionRate(
        baselineRate,
      )} to ${formatRumUxConversionRate(
        sinceRate,
      )} (prior healthy ${formatRumUxConversionRate(
        priorHealthyRate,
      )}) ${sinceWords}.`,
    });
  }

  if (sinceRate <= baselineRate) {
    return fitVerdict({
      status: FixProductionStatus.Regressed,
      summary: `${capitalize(
        data.subjectLabel,
      )} stayed depressed at ${formatRumUxConversionRate(
        sinceRate,
      )} ${sinceWords}, against ${formatRumUxConversionRate(
        baselineRate,
      )} before merge (prior healthy ${formatRumUxConversionRate(
        priorHealthyRate,
      )}), so the fix did not restore conversion.`,
    });
  }

  if (data.isOver) {
    return fitVerdict({
      status: FixProductionStatus.Unverifiable,
      summary: `${capitalize(
        data.subjectLabel,
      )} moved from ${formatRumUxConversionRate(
        baselineRate,
      )} to ${formatRumUxConversionRate(sinceRate)} ${sinceWords}: ${Math.round(
        recoveryFraction * 100,
      )}% of the prior drop recovered, below the ${Math.round(
        thresholds.minFunnelDropRecovery * 100,
      )}% threshold.`,
    });
  }

  return data.watching(
    `conversion is higher since, but has not yet recovered ${Math.round(
      thresholds.minFunnelDropRecovery * 100,
    )}% of the prior drop.`,
  );
}
