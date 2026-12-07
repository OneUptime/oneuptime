import { CostOptimizationBaselineKind } from "../../../../Types/AI/FixProductionBaseline";
import FixProductionStatus from "../../../../Types/AI/FixProductionStatus";
import {
  formatCpuCores,
  formatMemoryBytes,
} from "../../../../Types/Kubernetes/KubernetesRightSizing";
import { formatDurationMs } from "../SRE/ChangeImpact";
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
 * Whether a merged FinOps-to-Code right-sizing PR (FixCostOptimization,
 * #13211) BOTH realized its expected cost/request reduction AND kept the
 * workload/service free of reliability regressions — the pure decisions
 * behind CostOptimizationFixWatch, so every threshold is pinned by tests.
 *
 * A right-sizing change that cuts spend at the cost of OOMKills, CFS CPU
 * throttling spikes, or p99 latency regressions is NEVER verified: reliability
 * guardrails take precedence and downgrade the verdict to Regressed with an
 * explicit guardrail explanation. Conversely, a change whose cost/requests
 * stayed flat or increased after deploy is also Regressed (savings did not
 * materialize or drifted back).
 */

export const COST_OPTIMIZATION_FIX_THRESHOLDS: {
  // Rollout grace period after deploy before post-deploy metrics count.
  readonly rolloutGraceMinutes: number;
  // Minimum time a deployed right-sizing PR must run before savings are Verified.
  readonly minWatchHours: number;
  // Longest time a deployed right-sizing PR is watched before final decision.
  readonly maxWatchDays: number;
  // Pre-merge baseline window length in days.
  readonly baselineDays: number;
  // Minimum KubernetesCostAllocation samples needed to judge a K8s workload.
  readonly minKubernetesCostSamples: number;
  // Minimum daily CloudCost samples needed to judge a Cloud resource.
  readonly minCloudCostSamples: number;
  // Absolute cost/request reduction % that satisfies verification on its own.
  readonly minCostReductionPercent: number;
  // Minimum realized fraction of expectedSavingsPercent (0.5 = >=50% of expected).
  readonly minRealizedExpectedShare: number;
  // Floor so tiny savings expectations do not verify on normal 1-4% jitter.
  readonly minNoiseFloorReductionPercent: number;
  // Minimum post-deploy CPU throttling % (0-100) to flag a throttling spike.
  readonly minCpuThrottlingPercentAfter: number;
  // Minimum percentage-point increase in CPU throttling over baseline.
  readonly cpuThrottlingMinIncreasePoints: number;
  // Post-deploy CPU throttling must be at least this multiple of baseline (>0).
  readonly cpuThrottlingRatio: number;
  // Severe post-deploy throttling % that flags even when baseline was unrecorded.
  readonly severeCpuThrottlingPercentWithoutBaseline: number;
  // Minimum throttling metric samples before flagging a throttling spike.
  readonly minCpuThrottlingSamples: number;
  // Post-deploy p99 latency must be at least this multiple of baseline p99...
  readonly p99LatencyRatio: number;
  // ...and at least this many milliseconds slower (avoids sub-50ms jitter).
  readonly p99LatencyMinIncreaseMs: number;
  // Minimum spans in both baseline and post-deploy windows to compare p99.
  readonly minLatencySpans: number;
  // When baseline already had OOMKills > 0, daily rate increase ratio that flags.
  readonly oomKillRateIncreaseRatio: number;
} = {
  rolloutGraceMinutes: FIX_PRODUCTION_THRESHOLDS.rolloutGraceMinutes,
  minWatchHours: 24,
  maxWatchDays: 7,
  baselineDays: 7,
  minKubernetesCostSamples: 4,
  minCloudCostSamples: 1,
  minCostReductionPercent: 10,
  minRealizedExpectedShare: 0.5,
  minNoiseFloorReductionPercent: 5,
  minCpuThrottlingPercentAfter: 10,
  cpuThrottlingMinIncreasePoints: 5,
  cpuThrottlingRatio: 1.5,
  severeCpuThrottlingPercentWithoutBaseline: 25,
  minCpuThrottlingSamples: 10,
  p99LatencyRatio: 1.25,
  p99LatencyMinIncreaseMs: 50,
  minLatencySpans: 50,
  oomKillRateIncreaseRatio: 1.25,
};

// Pre-merge or post-deploy cost, allocation, and reliability measurements.
export interface CostOptimizationMeasure {
  // Projected monthly spend in USD over the measured window, when priced.
  monthlyCostUsd?: number | undefined;
  // Average CPU cores requested per container (Kubernetes workloads).
  cpuRequestCores?: number | undefined;
  // Average RAM bytes requested per container (Kubernetes workloads).
  memoryRequestBytes?: number | undefined;
  // Cost/allocation records observed over the window.
  costSampleCount: number;
  // OOMKill events observed over the window (0 = none).
  oomKillCount: number;
  // Percentage (0-100) of CFS CPU periods throttled, when cAdvisor metrics exist.
  cpuThrottlingPercent?: number | undefined;
  // Number of throttling metric samples backing cpuThrottlingPercent.
  cpuThrottlingSamples?: number | undefined;
  // Service p99 latency in milliseconds, when a service is linked.
  p99LatencyMs?: number | undefined;
  // Number of spans backing p99LatencyMs.
  latencySpanCount?: number | undefined;
}

export interface CostReductionAssessment {
  basis: "cost" | "allocation" | "none";
  // Positive means reduction (e.g. 30 = 30% cheaper); negative means increase.
  reductionPercent: number;
  requiredReductionPercent: number;
  isAchieved: boolean;
  isUnchangedOrHigher: boolean;
  // Short parenthetical/clause describing before -> after figures.
  detail: string;
}

export interface ReliabilityGuardrailAssessment {
  hasRegression: boolean;
  oomKillRegressed: boolean;
  cpuThrottlingRegressed: boolean;
  p99LatencyRegressed: boolean;
  reasons: Array<string>;
}

export function minCostSamplesForKind(
  kind: CostOptimizationBaselineKind,
): number {
  return kind === CostOptimizationBaselineKind.CloudResource
    ? COST_OPTIMIZATION_FIX_THRESHOLDS.minCloudCostSamples
    : COST_OPTIMIZATION_FIX_THRESHOLDS.minKubernetesCostSamples;
}

// Human-readable quoted label for the targeted workload or cloud resource.
export function describeCostTarget(data: {
  targetName: string;
  namespace?: string | undefined;
  containerName?: string | undefined;
}): string {
  const parts: Array<string> = [];

  if (data.namespace) {
    parts.push(`${data.namespace}/${data.targetName}`);
  } else {
    parts.push(data.targetName);
  }

  if (data.containerName && data.containerName !== data.targetName) {
    parts.push(`(${data.containerName})`);
  }

  return quoteName(parts.join(" "));
}

function formatUsdMonthly(usd: number): string {
  if (!Number.isFinite(usd) || usd <= 0) {
    return "$0/mo";
  }

  if (usd >= 100) {
    return `$${Math.round(usd).toLocaleString("en-US")}/mo`;
  }

  return `$${usd.toFixed(2)}/mo`;
}

function formatPercent(percent: number): string {
  if (!Number.isFinite(percent)) {
    return "0%";
  }

  const rounded: number = Math.round(percent * 10) / 10;

  return Number.isInteger(rounded) ? `${rounded}%` : `${rounded.toFixed(1)}%`;
}

/*
 * Minimum reduction percentage needed to confirm realized savings:
 * satisfies EITHER >=50% of expectedSavingsPercent (above a 5% noise floor)
 * OR >=10% absolute cost/request reduction.
 */
export function computeRequiredReductionPercent(
  expectedSavingsPercent: number,
): number {
  const thresholds: typeof COST_OPTIMIZATION_FIX_THRESHOLDS =
    COST_OPTIMIZATION_FIX_THRESHOLDS;

  if (!Number.isFinite(expectedSavingsPercent) || expectedSavingsPercent <= 0) {
    return thresholds.minCostReductionPercent;
  }

  const halfExpected: number =
    expectedSavingsPercent * thresholds.minRealizedExpectedShare;

  return Math.min(
    thresholds.minCostReductionPercent,
    Math.max(thresholds.minNoiseFloorReductionPercent, halfExpected),
  );
}

/*
 * Compares post-deploy cost (preferred when USD spend is priced on both sides)
 * or CPU/memory request allocations against the pre-merge baseline.
 */
export function computeCostReduction(data: {
  baseline: CostOptimizationMeasure;
  sinceDeploy: CostOptimizationMeasure;
  expectedSavingsPercent: number;
}): CostReductionAssessment {
  const requiredReductionPercent: number = computeRequiredReductionPercent(
    data.expectedSavingsPercent,
  );
  const baseCost: number | undefined = data.baseline.monthlyCostUsd;
  const sinceCost: number | undefined = data.sinceDeploy.monthlyCostUsd;

  if (
    typeof baseCost === "number" &&
    Number.isFinite(baseCost) &&
    baseCost > 0 &&
    typeof sinceCost === "number" &&
    Number.isFinite(sinceCost) &&
    sinceCost >= 0
  ) {
    const reductionPercent: number = ((baseCost - sinceCost) / baseCost) * 100;
    const savedUsd: number = Math.max(0, baseCost - sinceCost);
    const isAchieved: boolean = reductionPercent >= requiredReductionPercent;
    const isUnchangedOrHigher: boolean = reductionPercent <= 0;

    let detail: string;

    if (reductionPercent > 0) {
      detail = `monthly cost fell ${formatPercent(reductionPercent)} (${formatUsdMonthly(baseCost)} -> ${formatUsdMonthly(sinceCost)}, saving ${formatUsdMonthly(savedUsd)})`;
    } else if (reductionPercent < 0) {
      detail = `monthly cost rose ${formatPercent(Math.abs(reductionPercent))} (${formatUsdMonthly(baseCost)} -> ${formatUsdMonthly(sinceCost)})`;
    } else {
      detail = `monthly cost stayed at ${formatUsdMonthly(baseCost)}`;
    }

    return {
      basis: "cost",
      reductionPercent,
      requiredReductionPercent,
      isAchieved,
      isUnchangedOrHigher,
      detail,
    };
  }

  // Fallback to Kubernetes CPU / memory request allocation reduction when USD spend is unpriced.
  const dimensions: Array<{
    reductionPercent: number;
    label: string;
  }> = [];

  if (
    typeof data.baseline.cpuRequestCores === "number" &&
    Number.isFinite(data.baseline.cpuRequestCores) &&
    data.baseline.cpuRequestCores > 0 &&
    typeof data.sinceDeploy.cpuRequestCores === "number" &&
    Number.isFinite(data.sinceDeploy.cpuRequestCores) &&
    data.sinceDeploy.cpuRequestCores >= 0
  ) {
    const cpuReduction: number =
      ((data.baseline.cpuRequestCores - data.sinceDeploy.cpuRequestCores) /
        data.baseline.cpuRequestCores) *
      100;
    dimensions.push({
      reductionPercent: cpuReduction,
      label: `CPU request ${formatCpuCores(data.baseline.cpuRequestCores)} -> ${formatCpuCores(data.sinceDeploy.cpuRequestCores)}`,
    });
  }

  if (
    typeof data.baseline.memoryRequestBytes === "number" &&
    Number.isFinite(data.baseline.memoryRequestBytes) &&
    data.baseline.memoryRequestBytes > 0 &&
    typeof data.sinceDeploy.memoryRequestBytes === "number" &&
    Number.isFinite(data.sinceDeploy.memoryRequestBytes) &&
    data.sinceDeploy.memoryRequestBytes >= 0
  ) {
    const memReduction: number =
      ((data.baseline.memoryRequestBytes -
        data.sinceDeploy.memoryRequestBytes) /
        data.baseline.memoryRequestBytes) *
      100;
    dimensions.push({
      reductionPercent: memReduction,
      label: `memory request ${formatMemoryBytes(data.baseline.memoryRequestBytes)} -> ${formatMemoryBytes(data.sinceDeploy.memoryRequestBytes)}`,
    });
  }

  if (dimensions.length === 0) {
    return {
      basis: "none",
      reductionPercent: 0,
      requiredReductionPercent,
      isAchieved: false,
      isUnchangedOrHigher: true,
      detail: "no comparable cost or resource request figures were recorded",
    };
  }

  /*
   * When both CPU and memory requests exist, ignore an untouched dimension
   * (|delta| <= 1%) so a CPU-only or memory-only right-sizing PR is judged on
   * the resource it actually adjusted. If both moved, average their % deltas.
   */
  let reductionPercent: number;

  if (dimensions.length === 2) {
    const first: { reductionPercent: number; label: string } = dimensions[0]!;
    const second: { reductionPercent: number; label: string } = dimensions[1]!;
    const firstMoved: boolean = Math.abs(first.reductionPercent) > 1;
    const secondMoved: boolean = Math.abs(second.reductionPercent) > 1;

    if (firstMoved && !secondMoved) {
      reductionPercent = first.reductionPercent;
    } else if (secondMoved && !firstMoved) {
      reductionPercent = second.reductionPercent;
    } else {
      reductionPercent = (first.reductionPercent + second.reductionPercent) / 2;
    }
  } else {
    reductionPercent = dimensions[0]!.reductionPercent;
  }

  const joinedLabels: string = dimensions
    .map((d: { label: string }): string => {
      return d.label;
    })
    .join(", ");

  return {
    basis: "allocation",
    reductionPercent,
    requiredReductionPercent,
    isAchieved: reductionPercent >= requiredReductionPercent,
    isUnchangedOrHigher: reductionPercent <= 0,
    detail: `resource requests changed (${joinedLabels}; ${reductionPercent >= 0 ? `${formatPercent(reductionPercent)} lower` : `${formatPercent(Math.abs(reductionPercent))} higher`})`,
  };
}

/*
 * Evaluates all three post-deploy reliability guardrails:
 *   1. OOMKills: any new OOMKill when baseline had 0, or a rising OOMKill rate.
 *   2. CPU Throttling: CFS throttled-period ratio spike above noise floor.
 *   3. p99 Latency: service p99 latency regression above ratio + ms floors.
 *
 * Missing or thin optional telemetry (e.g., when cAdvisor is off or no trace
 * service is linked) never false-fails.
 */
export function evaluateReliabilityGuardrails(data: {
  baseline: CostOptimizationMeasure;
  sinceDeploy: CostOptimizationMeasure;
  baselineWindowDays?: number | undefined;
  watchedMs?: number | undefined;
}): ReliabilityGuardrailAssessment {
  const thresholds: typeof COST_OPTIMIZATION_FIX_THRESHOLDS =
    COST_OPTIMIZATION_FIX_THRESHOLDS;
  const reasons: Array<string> = [];

  // 1. OOMKill guardrail
  let oomKillRegressed: boolean = false;
  const baseOom: number = Number.isFinite(data.baseline.oomKillCount)
    ? Math.max(0, data.baseline.oomKillCount)
    : 0;
  const sinceOom: number = Number.isFinite(data.sinceDeploy.oomKillCount)
    ? Math.max(0, data.sinceDeploy.oomKillCount)
    : 0;

  if (sinceOom > 0) {
    if (baseOom === 0) {
      oomKillRegressed = true;
      reasons.push(
        `${formatCount(sinceOom)} OOMKill${sinceOom === 1 ? "" : "s"} observed after deploy (against 0 before merge)`,
      );
    } else {
      const baseDays: number = Math.max(
        1,
        data.baselineWindowDays ?? thresholds.baselineDays,
      );
      const watchedDays: number = Math.max(
        1 / 24,
        (data.watchedMs ?? thresholds.minWatchHours * HOUR_IN_MS) /
          (24 * HOUR_IN_MS),
      );
      const basePerDay: number = baseOom / baseDays;
      const sincePerDay: number = sinceOom / watchedDays;

      if (
        sinceOom > baseOom ||
        sincePerDay >= basePerDay * thresholds.oomKillRateIncreaseRatio
      ) {
        oomKillRegressed = true;
        reasons.push(
          `OOMKills spiked after deploy (${formatCount(sinceOom)} observed vs ${formatCount(baseOom)} in the ${baseDays}-day baseline)`,
        );
      }
    }
  }

  // 2. CPU throttling guardrail
  let cpuThrottlingRegressed: boolean = false;
  const baseThrottle: number | undefined = data.baseline.cpuThrottlingPercent;
  const sinceThrottle: number | undefined =
    data.sinceDeploy.cpuThrottlingPercent;
  const sinceThrottleSamples: number | undefined =
    data.sinceDeploy.cpuThrottlingSamples;
  const hasEnoughThrottleSamples: boolean =
    sinceThrottleSamples === undefined ||
    sinceThrottleSamples >= thresholds.minCpuThrottlingSamples;

  if (
    typeof sinceThrottle === "number" &&
    Number.isFinite(sinceThrottle) &&
    hasEnoughThrottleSamples
  ) {
    const safeSinceThrottle: number = Math.max(0, sinceThrottle);

    if (typeof baseThrottle === "number" && Number.isFinite(baseThrottle)) {
      const safeBaseThrottle: number = Math.max(0, baseThrottle);
      const deltaPoints: number = safeSinceThrottle - safeBaseThrottle;
      const ratioMet: boolean =
        safeBaseThrottle === 0
          ? true
          : safeSinceThrottle >=
            safeBaseThrottle * thresholds.cpuThrottlingRatio;

      if (
        safeSinceThrottle >= thresholds.minCpuThrottlingPercentAfter &&
        deltaPoints >= thresholds.cpuThrottlingMinIncreasePoints &&
        ratioMet
      ) {
        cpuThrottlingRegressed = true;
        reasons.push(
          `CPU throttling spiked from ${formatPercent(safeBaseThrottle)} to ${formatPercent(safeSinceThrottle)}`,
        );
      }
    } else if (
      safeSinceThrottle >= thresholds.severeCpuThrottlingPercentWithoutBaseline
    ) {
      cpuThrottlingRegressed = true;
      reasons.push(
        `CPU throttling reached ${formatPercent(safeSinceThrottle)} after deploy`,
      );
    }
  }

  // 3. p99 latency regression guardrail
  let p99LatencyRegressed: boolean = false;
  const baseP99: number | undefined = data.baseline.p99LatencyMs;
  const sinceP99: number | undefined = data.sinceDeploy.p99LatencyMs;
  const baseSpans: number | undefined = data.baseline.latencySpanCount;
  const sinceSpans: number | undefined = data.sinceDeploy.latencySpanCount;
  const hasEnoughLatencySpans: boolean =
    (baseSpans === undefined || baseSpans >= thresholds.minLatencySpans) &&
    (sinceSpans === undefined || sinceSpans >= thresholds.minLatencySpans);

  if (
    typeof baseP99 === "number" &&
    Number.isFinite(baseP99) &&
    baseP99 > 0 &&
    typeof sinceP99 === "number" &&
    Number.isFinite(sinceP99) &&
    hasEnoughLatencySpans
  ) {
    const deltaMs: number = sinceP99 - baseP99;
    const ratio: number = sinceP99 / baseP99;

    if (
      ratio >= thresholds.p99LatencyRatio &&
      deltaMs >= thresholds.p99LatencyMinIncreaseMs
    ) {
      p99LatencyRegressed = true;
      const pctIncrease: number = Math.round((ratio - 1) * 100);
      reasons.push(
        `p99 latency regressed from ${formatDurationMs(baseP99)} to ${formatDurationMs(sinceP99)} (+${pctIncrease}%)`,
      );
    }
  }

  return {
    hasRegression: reasons.length > 0,
    oomKillRegressed,
    cpuThrottlingRegressed,
    p99LatencyRegressed,
    reasons,
  };
}

/*
 * A pre-merge baseline too thin to compare against: Unverifiable at once,
 * before waiting for a deploy.
 */
export function decideCostOptimizationBaseline(data: {
  kind: CostOptimizationBaselineKind;
  baseline: CostOptimizationMeasure;
  targetLabel: string;
}): FixProductionVerdict | null {
  const minSamples: number = minCostSamplesForKind(data.kind);
  const hasBaselineValue: boolean = Boolean(
    (typeof data.baseline.monthlyCostUsd === "number" &&
      Number.isFinite(data.baseline.monthlyCostUsd) &&
      data.baseline.monthlyCostUsd > 0) ||
      (typeof data.baseline.cpuRequestCores === "number" &&
        Number.isFinite(data.baseline.cpuRequestCores) &&
        data.baseline.cpuRequestCores > 0) ||
      (typeof data.baseline.memoryRequestBytes === "number" &&
        Number.isFinite(data.baseline.memoryRequestBytes) &&
        data.baseline.memoryRequestBytes > 0),
  );

  if (data.baseline.costSampleCount >= minSamples && hasBaselineValue) {
    return null;
  }

  if (data.baseline.costSampleCount < minSamples) {
    return fitVerdict({
      status: FixProductionStatus.Unverifiable,
      summary: `${capitalize(data.targetLabel)} recorded ${formatCount(
        data.baseline.costSampleCount,
      )} cost allocation sample${data.baseline.costSampleCount === 1 ? "" : "s"} in the ${
        COST_OPTIMIZATION_FIX_THRESHOLDS.baselineDays
      } days before the fix merged: too few to establish a cost baseline.`,
    });
  }

  return fitVerdict({
    status: FixProductionStatus.Unverifiable,
    summary: `${capitalize(data.targetLabel)} had no positive baseline cost or resource request figures in the ${
      COST_OPTIMIZATION_FIX_THRESHOLDS.baselineDays
    } days before the fix merged, so realized savings cannot be verified.`,
  });
}

/*
 * Decides the post-deploy verdict for a merged FinOps-to-Code right-sizing PR:
 *   - OOMKill spike fails fast to Regressed even before minWatchHours.
 *   - Before minWatchHours (or without a post-deploy reading): Watching.
 *   - Once watched >= minWatchHours:
 *       1. Any reliability guardrail violation (OOMKill, CPU throttling spike,
 *          or p99 latency regression) -> Regressed with explicit explanation
 *          placed first so truncation never hides it.
 *       2. Insufficient post-deploy cost samples -> Watching until
 *          maxWatchDays, then Unverifiable.
 *       3. Target savings achieved (>=50% of expected or >=10% reduction) with
 *          clean reliability guardrails -> Verified.
 *       4. Cost/requests stayed flat or increased -> Regressed (savings not
 *          realized / drifted).
 *       5. Marginal reduction between 0% and required threshold -> Watching
 *          until maxWatchDays, then Unverifiable.
 */
export function decideCostOptimizationVerdict(data: {
  kind: CostOptimizationBaselineKind;
  deployedAt: Date;
  now: Date;
  baseline: CostOptimizationMeasure;
  sinceDeploy: CostOptimizationMeasure | null;
  expectedSavingsPercent: number;
  deployLabel: string;
  targetLabel: string;
}): FixProductionVerdict {
  const thresholds: typeof COST_OPTIMIZATION_FIX_THRESHOLDS =
    COST_OPTIMIZATION_FIX_THRESHOLDS;
  const watched: number = watchedMilliseconds({
    deployedAt: data.deployedAt,
    now: data.now,
    rolloutGraceMinutes: thresholds.rolloutGraceMinutes,
  });
  const isOver: boolean = watched >= thresholds.maxWatchDays * 24 * HOUR_IN_MS;

  const watching: (reason: string) => FixProductionVerdict = (
    reason: string,
  ): FixProductionVerdict => {
    const baselineDesc: string =
      typeof data.baseline.monthlyCostUsd === "number" &&
      data.baseline.monthlyCostUsd > 0
        ? `Baseline spend for ${data.targetLabel} was ${formatUsdMonthly(data.baseline.monthlyCostUsd)}`
        : `Watching ${data.targetLabel} against its pre-merge resource baseline`;

    return fitVerdict({
      status: FixProductionStatus.Watching,
      summary: `${capitalize(data.deployLabel)} shipped the right-sizing change. ${baselineDesc}; ${reason}`,
    });
  };

  if (!data.sinceDeploy) {
    return watching(
      "savings and OOM/throttling/latency guardrails are checked once the change has run for a day.",
    );
  }

  const guardrails: ReliabilityGuardrailAssessment =
    evaluateReliabilityGuardrails({
      baseline: data.baseline,
      sinceDeploy: data.sinceDeploy,
      baselineWindowDays: thresholds.baselineDays,
      watchedMs: watched,
    });

  // OOMKills are an immediate reliability failure — never wait 24h to regress.
  if (guardrails.oomKillRegressed) {
    const reduction: CostReductionAssessment = computeCostReduction({
      baseline: data.baseline,
      sinceDeploy: data.sinceDeploy,
      expectedSavingsPercent: data.expectedSavingsPercent,
    });
    const costNote: string =
      reduction.basis !== "none" ? ` (${capitalize(reduction.detail)}.)` : "";

    return fitVerdict({
      status: FixProductionStatus.Regressed,
      summary: `Reliability guardrail regressed for ${data.targetLabel} after ${data.deployLabel} shipped the right-sizing change: ${guardrails.reasons.join("; ")}.${costNote}`,
    });
  }

  if (watched < thresholds.minWatchHours * HOUR_IN_MS) {
    return watching(
      "savings and OOM/throttling/latency guardrails are checked once the change has run for a day.",
    );
  }

  // After minWatchHours, any reliability guardrail violation (throttling / p99 / OOM) regresses immediately.
  if (guardrails.hasRegression) {
    const reduction: CostReductionAssessment = computeCostReduction({
      baseline: data.baseline,
      sinceDeploy: data.sinceDeploy,
      expectedSavingsPercent: data.expectedSavingsPercent,
    });
    const costNote: string =
      reduction.basis !== "none" ? ` (${capitalize(reduction.detail)}.)` : "";

    return fitVerdict({
      status: FixProductionStatus.Regressed,
      summary: `Reliability guardrail regressed for ${data.targetLabel} after ${data.deployLabel} shipped the right-sizing change: ${guardrails.reasons.join("; ")}.${costNote}`,
    });
  }

  const minSamples: number = minCostSamplesForKind(data.kind);

  if (data.sinceDeploy.costSampleCount < minSamples) {
    if (isOver) {
      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `${capitalize(data.targetLabel)} recorded ${formatCount(
          data.sinceDeploy.costSampleCount,
        )} cost allocation sample${data.sinceDeploy.costSampleCount === 1 ? "" : "s"} in the ${describeDuration(watched)} since ${
          data.deployLabel
        } shipped the right-sizing change: too few to verify realized savings.`,
      });
    }

    return watching(
      "there are not enough post-deploy cost allocation samples yet to compare.",
    );
  }

  const reduction: CostReductionAssessment = computeCostReduction({
    baseline: data.baseline,
    sinceDeploy: data.sinceDeploy,
    expectedSavingsPercent: data.expectedSavingsPercent,
  });

  if (reduction.basis === "none") {
    if (isOver) {
      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `No comparable cost or request allocation data was recorded for ${data.targetLabel} in the ${describeDuration(watched)} since ${data.deployLabel} shipped the change.`,
      });
    }

    return watching(
      "waiting for comparable post-deploy cost or allocation readings.",
    );
  }

  const sinceWords: string = `in the ${describeDuration(watched)} since ${
    data.deployLabel
  } shipped the right-sizing change`;

  if (reduction.isAchieved) {
    return fitVerdict({
      status: FixProductionStatus.Verified,
      summary: `Verified savings for ${data.targetLabel}: ${reduction.detail} ${sinceWords}, with zero OOMKills and no CPU throttling or p99 latency regression.`,
    });
  }

  if (reduction.isUnchangedOrHigher) {
    const expectedNote: string =
      data.expectedSavingsPercent > 0
        ? ` (expected ~${formatPercent(data.expectedSavingsPercent)} reduction)`
        : "";

    return fitVerdict({
      status: FixProductionStatus.Regressed,
      summary: `Cost savings were not realized for ${data.targetLabel}: ${reduction.detail} ${sinceWords}${expectedNote}; the change may not have applied or drifted back.`,
    });
  }

  if (isOver) {
    return fitVerdict({
      status: FixProductionStatus.Unverifiable,
      summary: `${capitalize(data.targetLabel)} showed only a ${formatPercent(
        reduction.reductionPercent,
      )} reduction (${reduction.detail}) ${sinceWords}, below the ${formatPercent(
        reduction.requiredReductionPercent,
      )} threshold needed to confirm realized savings.`,
    });
  }

  return watching(
    `${reduction.detail}, below the ${formatPercent(
      reduction.requiredReductionPercent,
    )} reduction threshold so far.`,
  );
}
