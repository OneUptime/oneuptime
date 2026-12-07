import AIInsightEvidence, {
  AIInsightImpactPriorityEvidence,
  AIInsightImpactPriorityFactorEvidence,
} from "../../Types/AI/AIInsightEvidence";
import AIInsightSeverity from "../../Types/AI/AIInsightSeverity";
import ServiceTier from "../../Types/Service/ServiceTier";

/*
 * UNIFIED BUSINESS & USER IMPACT PRIORITY SCORER (0–100).
 *
 * Combines OneUptime's operational impact signals — unique affected users,
 * SLO error-budget burn, service tier, Service Map blast radius, RUM
 * frustration / conversion drop, FinOps cloud cost delta, and severity — into
 * a single deterministic, explainable 0–100 priority score across Exceptions,
 * AI Insights, Alerts, and Incidents.
 *
 * Key design guarantees:
 *  - Pure & deterministic: zero I/O, zero LLM calls, zero locale-dependent
 *    formatting, strict total-order tie-breaking.
 *  - Missing-signal normalization: factors whose signal is unavailable (for
 *    example, a project that does not use RUM, SLOs, or FinOps) are excluded
 *    and the remaining weights are re-normalized to 1.0, so projects with
 *    fewer configured pillars are NEVER penalized.
 *  - Explainable: every score carries a per-factor breakdown (rawScore,
 *    configuredWeight, normalizedWeight, contribution) whose contributions
 *    sum to the final score, plus plain-English explanation sentences.
 */

export enum ImpactPriorityEntityKind {
  Incident = "incident",
  Alert = "alert",
  Exception = "exception",
  Insight = "insight",
}

export enum ImpactPrioritySeverity {
  Critical = "Critical",
  High = "High",
  Medium = "Medium",
  Low = "Low",
  Info = "Info",
}

export enum ImpactPriorityBand {
  Critical = "Critical",
  High = "High",
  Medium = "Medium",
  Low = "Low",
}

export enum ImpactPriorityFactorKey {
  AffectedUsers = "affectedUsers",
  SloBurn = "sloBurn",
  ServiceTier = "serviceTier",
  BlastRadius = "blastRadius",
  RumImpact = "rumImpact",
  CostDelta = "costDelta",
  Severity = "severity",
}

export const IMPACT_PRIORITY_FACTOR_KEYS: ReadonlyArray<ImpactPriorityFactorKey> =
  [
    ImpactPriorityFactorKey.AffectedUsers,
    ImpactPriorityFactorKey.SloBurn,
    ImpactPriorityFactorKey.ServiceTier,
    ImpactPriorityFactorKey.BlastRadius,
    ImpactPriorityFactorKey.RumImpact,
    ImpactPriorityFactorKey.CostDelta,
    ImpactPriorityFactorKey.Severity,
  ];

export type ImpactPriorityWeights = Record<ImpactPriorityFactorKey, number>;

export const DEFAULT_IMPACT_PRIORITY_WEIGHTS: Readonly<ImpactPriorityWeights> =
  {
    [ImpactPriorityFactorKey.AffectedUsers]: 22,
    [ImpactPriorityFactorKey.SloBurn]: 20,
    [ImpactPriorityFactorKey.ServiceTier]: 14,
    [ImpactPriorityFactorKey.BlastRadius]: 12,
    [ImpactPriorityFactorKey.RumImpact]: 12,
    [ImpactPriorityFactorKey.CostDelta]: 8,
    [ImpactPriorityFactorKey.Severity]: 12,
  };

const FACTOR_LABELS: Record<ImpactPriorityFactorKey, string> = {
  [ImpactPriorityFactorKey.AffectedUsers]: "Affected Users",
  [ImpactPriorityFactorKey.SloBurn]: "SLO Error-Budget Burn",
  [ImpactPriorityFactorKey.ServiceTier]: "Service Tier",
  [ImpactPriorityFactorKey.BlastRadius]: "Service Map Blast Radius",
  [ImpactPriorityFactorKey.RumImpact]: "RUM User Experience",
  [ImpactPriorityFactorKey.CostDelta]: "Cloud Cost Delta",
  [ImpactPriorityFactorKey.Severity]: "Severity",
};

// Lower rank wins in deterministic tie-breaking.
const SEVERITY_TIE_RANK: Record<ImpactPrioritySeverity, number> = {
  [ImpactPrioritySeverity.Critical]: 0,
  [ImpactPrioritySeverity.High]: 1,
  [ImpactPrioritySeverity.Medium]: 2,
  [ImpactPrioritySeverity.Low]: 3,
  [ImpactPrioritySeverity.Info]: 4,
};

// Active Incidents outrank Alerts, which outrank Exceptions, which outrank preventive Insights on exact ties.
const ENTITY_KIND_TIE_RANK: Record<ImpactPriorityEntityKind, number> = {
  [ImpactPriorityEntityKind.Incident]: 0,
  [ImpactPriorityEntityKind.Alert]: 1,
  [ImpactPriorityEntityKind.Exception]: 2,
  [ImpactPriorityEntityKind.Insight]: 3,
};

export interface ImpactPrioritySloSignal {
  maxBurnRate?: number | null | undefined;
  minErrorBudgetRemainingPercent?: number | null | undefined;
  affectedSloCount?: number | null | undefined;
  isBudgetExhausted?: boolean | null | undefined;
  isAtRisk?: boolean | null | undefined;
}

export interface ImpactPriorityBlastRadiusSignal {
  connectedServiceCount?: number | null | undefined;
  // Upstream services that depend on (call) this service.
  dependentServiceCount?: number | null | undefined;
}

export interface ImpactPriorityRumSignal {
  frustratedSessionRatePercent?: number | null | undefined;
  frustrationCount?: number | null | undefined;
  conversionDropPercent?: number | null | undefined;
  errorSessionRatePercent?: number | null | undefined;
}

export interface ImpactPriorityCostSignal {
  dailyCostIncreaseUsd?: number | null | undefined;
  monthlyCostIncreaseUsd?: number | null | undefined;
  costIncreasePercent?: number | null | undefined;
}

export interface ImpactPrioritySignals {
  affectedUsers?: number | null | undefined;
  totalActiveUsers?: number | null | undefined;
  slo?: ImpactPrioritySloSignal | null | undefined;
  serviceTier?: ServiceTier | string | null | undefined;
  blastRadius?: ImpactPriorityBlastRadiusSignal | number | null | undefined;
  rum?: ImpactPriorityRumSignal | null | undefined;
  costDelta?: ImpactPriorityCostSignal | null | undefined;
  severity?:
    | AIInsightSeverity
    | ImpactPrioritySeverity
    | string
    | null
    | undefined;
  // Direct 0–100 severity score (e.g., mapped from a project's custom IncidentSeverity/AlertSeverity order).
  severityScore?: number | null | undefined;
}

export interface ImpactPriorityInput {
  entityKind?: ImpactPriorityEntityKind | undefined;
  id?: string | undefined;
  fingerprint?: string | undefined;
  title?: string | undefined;
  occurrenceCount?: number | null | undefined;
  detectedAt?: Date | string | null | undefined;
  signals: ImpactPrioritySignals;
}

export interface ImpactPriorityScorerOptions {
  weights?: Partial<ImpactPriorityWeights> | undefined;
}

export interface ImpactPriorityFactorBreakdown {
  key: ImpactPriorityFactorKey;
  label: string;
  available: boolean;
  rawScore: number | null;
  configuredWeight: number;
  normalizedWeight: number;
  contribution: number;
  summary?: string | undefined;
}

export interface ImpactPriorityTieBreakers {
  severityRank: number;
  entityKindRank: number;
  affectedUsers: number;
  sloBurnRate: number;
  occurrenceCount: number;
  detectedAtMs: number;
  stableKey: string;
}

export interface ImpactPriorityResult {
  // 0–100 display/ranking score rounded to one decimal place (exact integer when whole).
  score: number;
  // 0–100 score rounded to four decimal places for precise comparison without float noise.
  exactScore: number;
  band: ImpactPriorityBand;
  entityKind: ImpactPriorityEntityKind;
  availableFactorCount: number;
  totalFactorCount: number;
  missingFactors: Array<ImpactPriorityFactorKey>;
  factors: Array<ImpactPriorityFactorBreakdown>;
  // Single concise plain-English summary sentence.
  explanation: string;
  // Lead summary sentence followed by per-factor factual detail sentences.
  explanationSentences: Array<string>;
  tieBreakers: ImpactPriorityTieBreakers;
}

export interface RankedImpactItem<T> {
  item: T;
  priority: ImpactPriorityResult;
}

export interface InsightPriorityLike {
  id?: { toString(): string } | string | null | undefined;
  fingerprint?: string | undefined;
  title?: string | undefined;
  severity?: AIInsightSeverity | string | undefined;
  occurrenceCount?: number | undefined;
  lastSeenAt?: Date | string | undefined;
  firstSeenAt?: Date | string | undefined;
  evidence?: AIInsightEvidence | undefined;
}

interface FactorEvaluation {
  key: ImpactPriorityFactorKey;
  available: boolean;
  rawScore: number | null;
  summary?: string | undefined;
  sentence?: string | undefined;
}

function clamp(value: number, min: number, max: number): number {
  if (!Number.isFinite(value)) {
    return min;
  }

  return Math.min(max, Math.max(min, value));
}

function roundTo(value: number, decimals: number): number {
  const factor: number = Math.pow(10, decimals);
  return Math.round(value * factor) / factor;
}

function readFiniteNumber(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

function readNonNegativeNumber(value: unknown): number | null {
  const parsed: number | null = readFiniteNumber(value);

  if (parsed === null) {
    return null;
  }

  return Math.max(0, parsed);
}

// Locale-independent integer grouping ("1,250") so outputs are identical across Node/ICU builds.
function formatInt(value: number): string {
  const whole: number = Math.max(0, Math.round(value));
  return String(whole).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
}

// Locale-independent compact decimal formatting ("12", "14.4").
function formatCompactNumber(value: number): string {
  const rounded: number = roundTo(value, 1);

  if (Number.isInteger(rounded)) {
    return formatInt(rounded);
  }

  const fixed: string = rounded.toFixed(1);
  const dotIndex: number = fixed.indexOf(".");

  if (dotIndex < 0) {
    return formatInt(rounded);
  }

  const intPart: string = fixed
    .slice(0, dotIndex)
    .replace(/\B(?=(\d{3})+(?!\d))/g, ",");
  const fracPart: string = fixed.slice(dotIndex);

  return `${intPart}${fracPart}`;
}

function plural(count: number, singular: string, pluralWord: string): string {
  return count === 1 ? singular : pluralWord;
}

function compareAsciiStrings(a: string, b: string): number {
  if (a < b) {
    return -1;
  }

  if (a > b) {
    return 1;
  }

  return 0;
}

function joinWithAnd(items: ReadonlyArray<string>): string {
  if (items.length === 0) {
    return "";
  }

  if (items.length === 1) {
    return items[0]!;
  }

  if (items.length === 2) {
    return `${items[0]!} and ${items[1]!}`;
  }

  return `${items.slice(0, -1).join(", ")}, and ${items[items.length - 1]!}`;
}

function readTimestampMs(value: Date | string | null | undefined): number {
  if (!value) {
    return 0;
  }

  if (value instanceof Date) {
    const ms: number = value.getTime();
    return Number.isFinite(ms) ? ms : 0;
  }

  const parsed: number = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : 0;
}

function getBandForScore(score: number): ImpactPriorityBand {
  if (score >= 80) {
    return ImpactPriorityBand.Critical;
  }

  if (score >= 60) {
    return ImpactPriorityBand.High;
  }

  if (score >= 35) {
    return ImpactPriorityBand.Medium;
  }

  return ImpactPriorityBand.Low;
}

function inferSeverityFromScore(score: number): ImpactPrioritySeverity {
  if (score >= 90) {
    return ImpactPrioritySeverity.Critical;
  }

  if (score >= 70) {
    return ImpactPrioritySeverity.High;
  }

  if (score >= 40) {
    return ImpactPrioritySeverity.Medium;
  }

  if (score >= 15) {
    return ImpactPrioritySeverity.Low;
  }

  return ImpactPrioritySeverity.Info;
}

export default class ImpactPriorityScorer {
  /*
   * Resolve configured factor weights, sanitizing NaN, Infinity, and negative
   * values to 0.
   */
  public static resolveWeights(
    overrides?: Partial<ImpactPriorityWeights> | undefined,
  ): ImpactPriorityWeights {
    const resolved: ImpactPriorityWeights = {
      ...DEFAULT_IMPACT_PRIORITY_WEIGHTS,
    };

    if (!overrides) {
      return resolved;
    }

    for (const key of IMPACT_PRIORITY_FACTOR_KEYS) {
      const candidate: unknown = overrides[key];

      if (candidate === undefined) {
        continue;
      }

      if (typeof candidate === "number" && Number.isFinite(candidate)) {
        resolved[key] = Math.max(0, candidate);
      } else {
        resolved[key] = 0;
      }
    }

    return resolved;
  }

  /*
   * Normalize severity strings across AIInsightSeverity, IncidentSeverity,
   * AlertSeverity, and exception severity labels. Returns null when unknown.
   */
  public static normalizeSeverity(
    value: unknown,
  ): ImpactPrioritySeverity | null {
    if (typeof value !== "string") {
      return null;
    }

    const normalized: string = value.trim().toLowerCase();

    if (!normalized) {
      return null;
    }

    if (
      normalized === "critical" ||
      normalized === "sev0" ||
      normalized === "sev 0" ||
      normalized === "sev-0" ||
      normalized === "sev1" ||
      normalized === "sev 1" ||
      normalized === "sev-1" ||
      normalized === "p0" ||
      normalized === "p1" ||
      normalized === "emergency" ||
      normalized === "fatal" ||
      normalized === "blocker"
    ) {
      return ImpactPrioritySeverity.Critical;
    }

    if (
      normalized === "high" ||
      normalized === "major" ||
      normalized === "sev2" ||
      normalized === "sev 2" ||
      normalized === "sev-2" ||
      normalized === "p2" ||
      normalized === "urgent" ||
      normalized === "error"
    ) {
      return ImpactPrioritySeverity.High;
    }

    if (
      normalized === "medium" ||
      normalized === "moderate" ||
      normalized === "warning" ||
      normalized === "warn" ||
      normalized === "minor" ||
      normalized === "sev3" ||
      normalized === "sev 3" ||
      normalized === "sev-3" ||
      normalized === "p3"
    ) {
      return ImpactPrioritySeverity.Medium;
    }

    if (
      normalized === "low" ||
      normalized === "sev4" ||
      normalized === "sev 4" ||
      normalized === "sev-4" ||
      normalized === "p4" ||
      normalized === "trivial"
    ) {
      return ImpactPrioritySeverity.Low;
    }

    if (
      normalized === "info" ||
      normalized === "informational" ||
      normalized === "sev5" ||
      normalized === "sev 5" ||
      normalized === "sev-5" ||
      normalized === "p5"
    ) {
      return ImpactPrioritySeverity.Info;
    }

    return null;
  }

  /*
   * Normalize Service.serviceTier values (enum values or shorthand strings).
   */
  public static normalizeServiceTier(value: unknown): ServiceTier | null {
    if (typeof value !== "string") {
      return null;
    }

    const trimmed: string = value.trim();

    if (!trimmed) {
      return null;
    }

    for (const tier of Object.values(ServiceTier)) {
      if (tier === trimmed) {
        return tier;
      }
    }

    const lower: string = trimmed.toLowerCase();

    if (
      lower === "tier1" ||
      lower === "tier 1" ||
      lower === "tier-1" ||
      lower === "tier 1 (critical)" ||
      lower === "critical" ||
      lower === "t1"
    ) {
      return ServiceTier.Tier1;
    }

    if (
      lower === "tier2" ||
      lower === "tier 2" ||
      lower === "tier-2" ||
      lower === "tier 2 (high)" ||
      lower === "high" ||
      lower === "t2"
    ) {
      return ServiceTier.Tier2;
    }

    if (
      lower === "tier3" ||
      lower === "tier 3" ||
      lower === "tier-3" ||
      lower === "tier 3 (standard)" ||
      lower === "standard" ||
      lower === "t3"
    ) {
      return ServiceTier.Tier3;
    }

    if (
      lower === "tier4" ||
      lower === "tier 4" ||
      lower === "tier-4" ||
      lower === "tier 4 (low)" ||
      lower === "low" ||
      lower === "t4"
    ) {
      return ServiceTier.Tier4;
    }

    return null;
  }

  // Logarithmic curve (1,000+ unique users -> 100) boosted by share of active users when known.
  public static scoreAffectedUsers(
    affectedUsers: number,
    totalActiveUsers?: number | null | undefined,
  ): number {
    const safeUsers: number = Math.max(0, affectedUsers);
    const logScore: number =
      safeUsers === 0
        ? 0
        : clamp((100 * Math.log10(1 + safeUsers)) / Math.log10(1001), 0, 100);

    const safeTotal: number | null = readNonNegativeNumber(totalActiveUsers);

    if (safeTotal !== null && safeTotal > 0) {
      const share: number = clamp(safeUsers / safeTotal, 0, 1);
      // 25%+ of all active users reaches 100 even for smaller B2B deployments.
      const shareScore: number = clamp(share * 400, 0, 100);
      return roundTo(Math.max(logScore, shareScore), 2);
    }

    return roundTo(logScore, 2);
  }

  public static scoreSloBurn(slo: ImpactPrioritySloSignal): number | null {
    const burnRate: number | null = readNonNegativeNumber(slo.maxBurnRate);
    const remaining: number | null = readFiniteNumber(
      slo.minErrorBudgetRemainingPercent,
    );
    const affectedCount: number | null = readNonNegativeNumber(
      slo.affectedSloCount,
    );
    const isExhausted: boolean | null =
      typeof slo.isBudgetExhausted === "boolean" ? slo.isBudgetExhausted : null;
    const isAtRisk: boolean | null =
      typeof slo.isAtRisk === "boolean" ? slo.isAtRisk : null;

    if (
      burnRate === null &&
      remaining === null &&
      affectedCount === null &&
      isExhausted === null &&
      isAtRisk === null
    ) {
      return null;
    }

    // 14.4x burn rate (Google SRE 2%-in-1h critical threshold) reaches 100.
    const burnScore: number =
      burnRate === null || burnRate === 0
        ? 0
        : clamp((100 * Math.log2(1 + burnRate)) / Math.log2(15.4), 0, 100);

    const clampedRemaining: number | null =
      remaining === null ? null : clamp(remaining, 0, 100);
    const budgetScore: number =
      clampedRemaining === null
        ? 0
        : clamp(100 * Math.pow((100 - clampedRemaining) / 100, 1.5), 0, 100);

    const statusFloor: number = isExhausted ? 95 : isAtRisk ? 65 : 0;

    let baseScore: number = Math.max(burnScore, budgetScore, statusFloor);

    // When only affectedSloCount is supplied, score directly from the number of burning SLOs.
    if (
      baseScore === 0 &&
      burnRate === null &&
      clampedRemaining === null &&
      isExhausted === null &&
      isAtRisk === null &&
      affectedCount !== null &&
      affectedCount > 0
    ) {
      baseScore = clamp(45 + (Math.floor(affectedCount) - 1) * 15, 0, 100);
      return roundTo(baseScore, 2);
    }

    const multiSloBonus: number =
      baseScore > 0 && affectedCount !== null && affectedCount > 1
        ? Math.min(10, (Math.floor(affectedCount) - 1) * 5)
        : 0;

    return roundTo(clamp(baseScore + multiSloBonus, 0, 100), 2);
  }

  public static scoreServiceTier(tier: ServiceTier): number {
    switch (tier) {
      case ServiceTier.Tier1:
        return 100;
      case ServiceTier.Tier2:
        return 75;
      case ServiceTier.Tier3:
        return 45;
      case ServiceTier.Tier4:
      default:
        return 15;
    }
  }

  public static scoreBlastRadius(
    blastRadius: ImpactPriorityBlastRadiusSignal,
  ): number | null {
    const rawConnected: number | null = readNonNegativeNumber(
      blastRadius.connectedServiceCount,
    );
    const rawDependent: number | null = readNonNegativeNumber(
      blastRadius.dependentServiceCount,
    );

    if (rawConnected === null && rawDependent === null) {
      return null;
    }

    const connected: number = Math.max(
      Math.floor(rawConnected ?? 0),
      Math.floor(rawDependent ?? 0),
    );
    const dependent: number | null =
      rawDependent === null ? null : Math.floor(rawDependent);

    // 15+ connected services reaches 100; 8+ upstream dependents reaches 100.
    const connectedScore: number =
      connected === 0
        ? 0
        : clamp((100 * Math.log2(1 + connected)) / Math.log2(16), 0, 100);
    const dependentScore: number =
      dependent === null || dependent === 0
        ? 0
        : clamp((100 * Math.log2(1 + dependent)) / Math.log2(9), 0, 100);

    return roundTo(Math.max(connectedScore, dependentScore), 2);
  }

  public static scoreRumImpact(rum: ImpactPriorityRumSignal): number | null {
    const conversionDrop: number | null = readNonNegativeNumber(
      rum.conversionDropPercent,
    );
    const frustratedRate: number | null = readNonNegativeNumber(
      rum.frustratedSessionRatePercent,
    );
    const errorRate: number | null = readNonNegativeNumber(
      rum.errorSessionRatePercent,
    );
    const frustrationCount: number | null = readNonNegativeNumber(
      rum.frustrationCount,
    );

    if (
      conversionDrop === null &&
      frustratedRate === null &&
      errorRate === null &&
      frustrationCount === null
    ) {
      return null;
    }

    const candidates: Array<number> = [];

    if (conversionDrop !== null) {
      const clamped: number = clamp(conversionDrop, 0, 100);
      candidates.push(
        clamped === 0 ? 0 : clamp(100 * Math.sqrt(clamped / 30), 0, 100),
      );
    }

    if (frustratedRate !== null) {
      const clamped: number = clamp(frustratedRate, 0, 100);
      candidates.push(
        clamped === 0 ? 0 : clamp(100 * Math.sqrt(clamped / 50), 0, 100),
      );
    }

    if (errorRate !== null) {
      const clamped: number = clamp(errorRate, 0, 100);
      candidates.push(
        clamped === 0 ? 0 : clamp(100 * Math.sqrt(clamped / 50), 0, 100),
      );
    }

    if (frustrationCount !== null) {
      candidates.push(
        frustrationCount === 0
          ? 0
          : clamp(
              (100 * Math.log10(1 + frustrationCount)) / Math.log10(501),
              0,
              100,
            ),
      );
    }

    return roundTo(Math.max(...candidates), 2);
  }

  public static scoreCostDelta(cost: ImpactPriorityCostSignal): number | null {
    const rawDaily: number | null = readFiniteNumber(cost.dailyCostIncreaseUsd);
    const rawMonthly: number | null = readFiniteNumber(
      cost.monthlyCostIncreaseUsd,
    );
    const rawPercent: number | null = readFiniteNumber(
      cost.costIncreasePercent,
    );

    if (rawDaily === null && rawMonthly === null && rawPercent === null) {
      return null;
    }

    // Negative cost deltas (cost decreases/savings) represent 0 cost spike impact.
    const dailyUsd: number | null =
      rawDaily !== null
        ? Math.max(0, rawDaily)
        : rawMonthly !== null
          ? Math.max(0, rawMonthly) / 30
          : null;
    const pct: number | null =
      rawPercent !== null ? Math.max(0, rawPercent) : null;

    const dollarScore: number | null =
      dailyUsd === null
        ? null
        : dailyUsd === 0
          ? 0
          : clamp(
              (100 * Math.log10(1 + dailyUsd / 5)) / Math.log10(1 + 1000 / 5),
              0,
              100,
            );

    const percentScore: number | null =
      pct === null
        ? null
        : pct === 0
          ? 0
          : clamp(
              (100 * Math.log10(1 + pct / 25)) / Math.log10(1 + 300 / 25),
              0,
              100,
            );

    if (dollarScore !== null && percentScore !== null) {
      return roundTo(0.65 * dollarScore + 0.35 * percentScore, 2);
    }

    return roundTo(dollarScore ?? percentScore ?? 0, 2);
  }

  public static scoreSeverity(severity: ImpactPrioritySeverity): number {
    switch (severity) {
      case ImpactPrioritySeverity.Critical:
        return 100;
      case ImpactPrioritySeverity.High:
        return 80;
      case ImpactPrioritySeverity.Medium:
        return 50;
      case ImpactPrioritySeverity.Low:
        return 20;
      case ImpactPrioritySeverity.Info:
      default:
        return 10;
    }
  }

  /*
   * Compute the unified 0–100 impact priority score, factor breakdown,
   * plain-English explanations, and tie-breakers for a single entity.
   */
  public static score(
    input: ImpactPriorityInput,
    options?: ImpactPriorityScorerOptions | undefined,
  ): ImpactPriorityResult {
    const weights: ImpactPriorityWeights = this.resolveWeights(
      options?.weights,
    );
    const entityKind: ImpactPriorityEntityKind =
      input.entityKind ?? ImpactPriorityEntityKind.Insight;
    const signals: ImpactPrioritySignals = input.signals || {};

    const evaluations: Array<FactorEvaluation> = [
      this.evaluateAffectedUsers(signals),
      this.evaluateSloBurn(signals),
      this.evaluateServiceTier(signals),
      this.evaluateBlastRadius(signals),
      this.evaluateRumImpact(signals),
      this.evaluateCostDelta(signals),
      this.evaluateSeverity(signals),
    ];

    let totalAvailableWeight: number = 0;
    let availableFactorCount: number = 0;
    const missingFactors: Array<ImpactPriorityFactorKey> = [];

    for (const evaluation of evaluations) {
      if (evaluation.available) {
        availableFactorCount++;
        totalAvailableWeight += weights[evaluation.key];
      } else {
        missingFactors.push(evaluation.key);
      }
    }

    let rawTotal: number = 0;
    const factors: Array<ImpactPriorityFactorBreakdown> = evaluations.map(
      (evaluation: FactorEvaluation): ImpactPriorityFactorBreakdown => {
        const configuredWeight: number = weights[evaluation.key];
        const normalizedWeight: number =
          evaluation.available && totalAvailableWeight > 0
            ? configuredWeight / totalAvailableWeight
            : 0;
        const contribution: number =
          evaluation.available && evaluation.rawScore !== null
            ? evaluation.rawScore * normalizedWeight
            : 0;

        rawTotal += contribution;

        return {
          key: evaluation.key,
          label: FACTOR_LABELS[evaluation.key],
          available: evaluation.available,
          rawScore: evaluation.rawScore,
          configuredWeight,
          normalizedWeight: roundTo(normalizedWeight, 4),
          contribution: roundTo(contribution, 2),
          ...(evaluation.summary ? { summary: evaluation.summary } : {}),
        };
      },
    );

    const clampedTotal: number = clamp(rawTotal, 0, 100);
    const exactScore: number = roundTo(clampedTotal, 4);
    const score: number = roundTo(clampedTotal, 1);
    const band: ImpactPriorityBand = getBandForScore(score);

    const { explanation, explanationSentences } = this.buildExplanations({
      score,
      band,
      factors,
      evaluations,
      availableFactorCount,
    });

    const normalizedSeverity: ImpactPrioritySeverity | null =
      this.resolveSeverityForTieBreak(signals);
    const affectedUsers: number = readNonNegativeNumber(signals.affectedUsers)
      ? Math.floor(readNonNegativeNumber(signals.affectedUsers)!)
      : 0;
    const sloBurnRate: number =
      readNonNegativeNumber(signals.slo?.maxBurnRate) ?? 0;
    const occurrenceCount: number =
      readNonNegativeNumber(input.occurrenceCount) ?? 0;
    const detectedAtMs: number = readTimestampMs(input.detectedAt);
    const stableKey: string = (
      input.id ||
      input.fingerprint ||
      input.title ||
      ""
    )
      .trim()
      .toLowerCase();

    return {
      score,
      exactScore,
      band,
      entityKind,
      availableFactorCount,
      totalFactorCount: IMPACT_PRIORITY_FACTOR_KEYS.length,
      missingFactors,
      factors,
      explanation,
      explanationSentences,
      tieBreakers: {
        severityRank:
          normalizedSeverity !== null
            ? SEVERITY_TIE_RANK[normalizedSeverity]
            : 5,
        entityKindRank: ENTITY_KIND_TIE_RANK[entityKind],
        affectedUsers,
        sloBurnRate,
        occurrenceCount,
        detectedAtMs,
        stableKey,
      },
    };
  }

  /*
   * Deterministic total-order comparator (negative => a ranks before b).
   */
  public static compare(
    a: ImpactPriorityResult,
    b: ImpactPriorityResult,
  ): number {
    return (
      b.exactScore - a.exactScore ||
      a.tieBreakers.severityRank - b.tieBreakers.severityRank ||
      a.tieBreakers.entityKindRank - b.tieBreakers.entityKindRank ||
      b.tieBreakers.affectedUsers - a.tieBreakers.affectedUsers ||
      b.tieBreakers.sloBurnRate - a.tieBreakers.sloBurnRate ||
      b.tieBreakers.occurrenceCount - a.tieBreakers.occurrenceCount ||
      b.tieBreakers.detectedAtMs - a.tieBreakers.detectedAtMs ||
      compareAsciiStrings(a.tieBreakers.stableKey, b.tieBreakers.stableKey)
    );
  }

  /*
   * Score and sort any list of Exceptions, Insights, Alerts, or Incidents
   * highest-impact first. Never mutates the input array.
   */
  public static rank<T>(
    items: ReadonlyArray<T>,
    getInput: (item: T) => ImpactPriorityInput,
    options?: ImpactPriorityScorerOptions | undefined,
  ): Array<RankedImpactItem<T>> {
    const scored: Array<RankedImpactItem<T>> = items.map(
      (item: T): RankedImpactItem<T> => {
        return {
          item,
          priority: this.score(getInput(item), options),
        };
      },
    );

    scored.sort((a: RankedImpactItem<T>, b: RankedImpactItem<T>): number => {
      return this.compare(a.priority, b.priority);
    });

    return scored;
  }

  /*
   * Serialize a priority result + raw signals into the compact JSONB payload
   * stored inside AIInsight.evidence.impactPriority (no Postgres migration).
   */
  public static toEvidence(data: {
    result: ImpactPriorityResult;
    signals: ImpactPrioritySignals;
    scoredAt: Date;
  }): AIInsightImpactPriorityEvidence {
    const { result, signals, scoredAt } = data;
    const factors: Array<AIInsightImpactPriorityFactorEvidence> = result.factors
      .filter((factor: ImpactPriorityFactorBreakdown): boolean => {
        return factor.available;
      })
      .map(
        (
          factor: ImpactPriorityFactorBreakdown,
        ): AIInsightImpactPriorityFactorEvidence => {
          return {
            key: factor.key,
            label: factor.label,
            rawScore: factor.rawScore ?? 0,
            normalizedWeight: factor.normalizedWeight,
            contribution: factor.contribution,
            ...(factor.summary ? { summary: factor.summary } : {}),
          };
        },
      );

    const affectedUsers: number | null = readNonNegativeNumber(
      signals.affectedUsers,
    );
    const sloBurnRate: number | null = readNonNegativeNumber(
      signals.slo?.maxBurnRate,
    );
    const serviceTier: ServiceTier | null = this.normalizeServiceTier(
      signals.serviceTier,
    );
    const blastRadius: ImpactPriorityBlastRadiusSignal | null =
      this.normalizeBlastRadius(signals.blastRadius);
    const connectedServiceCount: number | null = readNonNegativeNumber(
      blastRadius?.connectedServiceCount,
    );
    const dependentServiceCount: number | null = readNonNegativeNumber(
      blastRadius?.dependentServiceCount,
    );
    const rumFrustratedSessionRatePercent: number | null =
      readNonNegativeNumber(signals.rum?.frustratedSessionRatePercent);
    const rumConversionDropPercent: number | null = readNonNegativeNumber(
      signals.rum?.conversionDropPercent,
    );
    const rawDailyCost: number | null = readFiniteNumber(
      signals.costDelta?.dailyCostIncreaseUsd,
    );
    const rawMonthlyCost: number | null = readFiniteNumber(
      signals.costDelta?.monthlyCostIncreaseUsd,
    );
    const dailyCostIncreaseUsd: number | null =
      rawDailyCost !== null
        ? Math.max(0, rawDailyCost)
        : rawMonthlyCost !== null
          ? Math.max(0, rawMonthlyCost) / 30
          : null;
    const rawCostPercent: number | null = readFiniteNumber(
      signals.costDelta?.costIncreasePercent,
    );
    const costIncreasePercent: number | null =
      rawCostPercent !== null ? Math.max(0, rawCostPercent) : null;

    return {
      score: result.score,
      band: result.band,
      explanation: result.explanation,
      explanationSentences: result.explanationSentences,
      availableFactorCount: result.availableFactorCount,
      totalFactorCount: result.totalFactorCount,
      factors,
      ...(affectedUsers !== null
        ? { affectedUsers: Math.floor(affectedUsers) }
        : {}),
      ...(sloBurnRate !== null ? { sloBurnRate: roundTo(sloBurnRate, 2) } : {}),
      ...(serviceTier ? { serviceTier } : {}),
      ...(connectedServiceCount !== null
        ? { connectedServiceCount: Math.floor(connectedServiceCount) }
        : {}),
      ...(dependentServiceCount !== null
        ? { dependentServiceCount: Math.floor(dependentServiceCount) }
        : {}),
      ...(rumFrustratedSessionRatePercent !== null
        ? {
            rumFrustratedSessionRatePercent: roundTo(
              clamp(rumFrustratedSessionRatePercent, 0, 100),
              2,
            ),
          }
        : {}),
      ...(rumConversionDropPercent !== null
        ? {
            rumConversionDropPercent: roundTo(
              clamp(rumConversionDropPercent, 0, 100),
              2,
            ),
          }
        : {}),
      ...(dailyCostIncreaseUsd !== null
        ? { dailyCostIncreaseUsd: roundTo(dailyCostIncreaseUsd, 2) }
        : {}),
      ...(costIncreasePercent !== null
        ? { costIncreasePercent: roundTo(costIncreasePercent, 2) }
        : {}),
      scoredAt: scoredAt.toISOString(),
    };
  }

  /*
   * Safely read a persisted impact priority score from AIInsight.evidence.
   */
  public static fromEvidence(
    evidence: AIInsightEvidence | undefined,
  ): AIInsightImpactPriorityEvidence | null {
    const persisted: AIInsightImpactPriorityEvidence | undefined =
      evidence?.impactPriority;

    if (
      !persisted ||
      typeof persisted.score !== "number" ||
      !Number.isFinite(persisted.score)
    ) {
      return null;
    }

    return persisted;
  }

  /*
   * Hydrate scoring signals from an AIInsight's own fields and any persisted
   * evidence.impactPriority snapshot so inbox ordering and re-ranking work
   * deterministically without re-querying ClickHouse.
   */
  public static extractSignalsFromInsight(
    insight: InsightPriorityLike,
  ): ImpactPrioritySignals {
    const persisted: AIInsightImpactPriorityEvidence | null = this.fromEvidence(
      insight.evidence,
    );
    const signals: ImpactPrioritySignals = {};

    if (insight.severity) {
      signals.severity = insight.severity;
    }

    if (!persisted) {
      return signals;
    }

    if (typeof persisted.affectedUsers === "number") {
      signals.affectedUsers = persisted.affectedUsers;
    }

    if (typeof persisted.sloBurnRate === "number") {
      signals.slo = { maxBurnRate: persisted.sloBurnRate };
    }

    if (persisted.serviceTier) {
      signals.serviceTier = persisted.serviceTier;
    }

    if (
      typeof persisted.connectedServiceCount === "number" ||
      typeof persisted.dependentServiceCount === "number"
    ) {
      signals.blastRadius = {
        connectedServiceCount: persisted.connectedServiceCount,
        dependentServiceCount: persisted.dependentServiceCount,
      };
    }

    if (
      typeof persisted.rumFrustratedSessionRatePercent === "number" ||
      typeof persisted.rumConversionDropPercent === "number"
    ) {
      signals.rum = {
        frustratedSessionRatePercent: persisted.rumFrustratedSessionRatePercent,
        conversionDropPercent: persisted.rumConversionDropPercent,
      };
    }

    if (
      typeof persisted.dailyCostIncreaseUsd === "number" ||
      typeof persisted.costIncreasePercent === "number"
    ) {
      signals.costDelta = {
        dailyCostIncreaseUsd: persisted.dailyCostIncreaseUsd,
        costIncreasePercent: persisted.costIncreasePercent,
      };
    }

    return signals;
  }

  /*
   * Pure deterministic AI Insights inbox ordering: orders insights by their
   * persisted/computed business & user impact priority, breaking ties cleanly.
   */
  public static sortInsightsForInbox<T extends InsightPriorityLike>(
    insights: ReadonlyArray<T>,
    options?: ImpactPriorityScorerOptions | undefined,
  ): Array<RankedImpactItem<T>> {
    return this.rank(
      insights,
      (insight: T): ImpactPriorityInput => {
        const persisted: AIInsightImpactPriorityEvidence | null =
          this.fromEvidence(insight.evidence);
        const signals: ImpactPrioritySignals =
          this.extractSignalsFromInsight(insight);

        /*
         * When persisted impactPriority already has a score and no custom
         * weights override it, keep full fidelity even if optional raw signal
         * fields (like SLO error budget remaining %) were folded into the score.
         */
        const input: ImpactPriorityInput = {
          entityKind: ImpactPriorityEntityKind.Insight,
          id: insight.id ? insight.id.toString() : undefined,
          fingerprint: insight.fingerprint,
          title: insight.title,
          occurrenceCount: insight.occurrenceCount,
          detectedAt: insight.lastSeenAt || insight.firstSeenAt,
          signals,
        };

        if (
          persisted &&
          !options?.weights &&
          persisted.availableFactorCount > 0 &&
          Object.keys(signals).length <= 1
        ) {
          return {
            ...input,
            signals: {
              ...signals,
              severityScore: clamp(persisted.score, 0, 100),
            },
          };
        }

        return input;
      },
      options,
    );
  }

  private static normalizeBlastRadius(
    value: ImpactPriorityBlastRadiusSignal | number | null | undefined,
  ): ImpactPriorityBlastRadiusSignal | null {
    if (value === null || value === undefined) {
      return null;
    }

    if (typeof value === "number") {
      return Number.isFinite(value) ? { connectedServiceCount: value } : null;
    }

    return value;
  }

  private static evaluateAffectedUsers(
    signals: ImpactPrioritySignals,
  ): FactorEvaluation {
    const users: number | null = readNonNegativeNumber(signals.affectedUsers);

    if (users === null) {
      return {
        key: ImpactPriorityFactorKey.AffectedUsers,
        available: false,
        rawScore: null,
      };
    }

    const wholeUsers: number = Math.floor(users);
    const totalActive: number | null = readNonNegativeNumber(
      signals.totalActiveUsers,
    );
    const rawScore: number = this.scoreAffectedUsers(wholeUsers, totalActive);

    if (totalActive !== null && totalActive > 0) {
      const wholeTotal: number = Math.floor(totalActive);
      const pct: number = clamp((wholeUsers / wholeTotal) * 100, 0, 100);
      const summary: string = `${formatInt(wholeUsers)} of ${formatInt(wholeTotal)} active ${plural(wholeTotal, "user", "users")} (${formatCompactNumber(pct)}%)`;
      return {
        key: ImpactPriorityFactorKey.AffectedUsers,
        available: true,
        rawScore,
        summary,
        sentence: `Affects ${summary}.`,
      };
    }

    const summary: string = `${formatInt(wholeUsers)} affected ${plural(wholeUsers, "user", "users")}`;

    return {
      key: ImpactPriorityFactorKey.AffectedUsers,
      available: true,
      rawScore,
      summary,
      sentence:
        wholeUsers === 0
          ? "No affected users observed."
          : `Affects ${formatInt(wholeUsers)} unique ${plural(wholeUsers, "user", "users")}.`,
    };
  }

  private static evaluateSloBurn(
    signals: ImpactPrioritySignals,
  ): FactorEvaluation {
    if (!signals.slo) {
      return {
        key: ImpactPriorityFactorKey.SloBurn,
        available: false,
        rawScore: null,
      };
    }

    const rawScore: number | null = this.scoreSloBurn(signals.slo);

    if (rawScore === null) {
      return {
        key: ImpactPriorityFactorKey.SloBurn,
        available: false,
        rawScore: null,
      };
    }

    const burnRate: number | null = readNonNegativeNumber(
      signals.slo.maxBurnRate,
    );
    const remaining: number | null = readFiniteNumber(
      signals.slo.minErrorBudgetRemainingPercent,
    );
    const affectedCount: number | null = readNonNegativeNumber(
      signals.slo.affectedSloCount,
    );
    const isExhausted: boolean = signals.slo.isBudgetExhausted === true;
    const isAtRisk: boolean = signals.slo.isAtRisk === true;

    const parts: Array<string> = [];

    if (isExhausted) {
      parts.push("SLO error budget exhausted");
    } else if (isAtRisk) {
      parts.push("SLO at risk");
    }

    if (burnRate !== null && burnRate > 0) {
      parts.push(`${formatCompactNumber(burnRate)}x SLO burn`);
    }

    if (remaining !== null) {
      parts.push(
        `${formatCompactNumber(clamp(remaining, 0, 100))}% error budget remaining`,
      );
    }

    if (affectedCount !== null && affectedCount > 0 && parts.length === 0) {
      const whole: number = Math.floor(affectedCount);
      parts.push(`${formatInt(whole)} ${plural(whole, "SLO", "SLOs")} burning`);
    }

    const summary: string =
      parts.length > 0 ? parts.join(", ") : "SLOs healthy (0x burn)";

    let sentence: string;

    if (rawScore === 0) {
      sentence = "Attached SLOs are healthy with no active error-budget burn.";
    } else if (isExhausted) {
      sentence =
        burnRate !== null && burnRate > 0
          ? `SLO error budget is exhausted while burning at ${formatCompactNumber(burnRate)}x.`
          : "SLO error budget is exhausted.";
    } else if (burnRate !== null && burnRate > 0 && remaining !== null) {
      sentence = `Burning SLO error budget at ${formatCompactNumber(burnRate)}x with ${formatCompactNumber(clamp(remaining, 0, 100))}% remaining.`;
    } else if (burnRate !== null && burnRate > 0) {
      sentence = `Burning SLO error budget at ${formatCompactNumber(burnRate)}x.`;
    } else if (remaining !== null) {
      sentence = `Only ${formatCompactNumber(clamp(remaining, 0, 100))}% of SLO error budget remains.`;
    } else {
      sentence = `Impacting SLO compliance (${summary}).`;
    }

    return {
      key: ImpactPriorityFactorKey.SloBurn,
      available: true,
      rawScore,
      summary,
      sentence,
    };
  }

  private static evaluateServiceTier(
    signals: ImpactPrioritySignals,
  ): FactorEvaluation {
    const tier: ServiceTier | null = this.normalizeServiceTier(
      signals.serviceTier,
    );

    if (!tier) {
      return {
        key: ImpactPriorityFactorKey.ServiceTier,
        available: false,
        rawScore: null,
      };
    }

    return {
      key: ImpactPriorityFactorKey.ServiceTier,
      available: true,
      rawScore: this.scoreServiceTier(tier),
      summary: `${tier} service`,
      sentence: `Impacts a ${tier} service.`,
    };
  }

  private static evaluateBlastRadius(
    signals: ImpactPrioritySignals,
  ): FactorEvaluation {
    const normalized: ImpactPriorityBlastRadiusSignal | null =
      this.normalizeBlastRadius(signals.blastRadius);

    if (!normalized) {
      return {
        key: ImpactPriorityFactorKey.BlastRadius,
        available: false,
        rawScore: null,
      };
    }

    const rawScore: number | null = this.scoreBlastRadius(normalized);

    if (rawScore === null) {
      return {
        key: ImpactPriorityFactorKey.BlastRadius,
        available: false,
        rawScore: null,
      };
    }

    const rawConnected: number | null = readNonNegativeNumber(
      normalized.connectedServiceCount,
    );
    const rawDependent: number | null = readNonNegativeNumber(
      normalized.dependentServiceCount,
    );
    const connected: number = Math.max(
      Math.floor(rawConnected ?? 0),
      Math.floor(rawDependent ?? 0),
    );
    const dependent: number | null =
      rawDependent === null ? null : Math.floor(rawDependent);

    let summary: string;

    if (connected === 0 && (dependent === null || dependent === 0)) {
      summary = "0 connected services";
    } else if (dependent !== null && dependent > 0) {
      summary =
        rawConnected !== null
          ? `${formatInt(connected)} connected ${plural(connected, "service", "services")} (${formatInt(dependent)} upstream ${plural(dependent, "caller", "callers")})`
          : `${formatInt(dependent)} upstream ${plural(dependent, "caller", "callers")}`;
    } else {
      summary = `${formatInt(connected)} connected ${plural(connected, "service", "services")}`;
    }

    const sentence: string =
      connected === 0 && (dependent === null || dependent === 0)
        ? "Isolated service with no connected Service Map neighbors."
        : `Service Map blast radius spans ${summary}.`;

    return {
      key: ImpactPriorityFactorKey.BlastRadius,
      available: true,
      rawScore,
      summary,
      sentence,
    };
  }

  private static evaluateRumImpact(
    signals: ImpactPrioritySignals,
  ): FactorEvaluation {
    if (!signals.rum) {
      return {
        key: ImpactPriorityFactorKey.RumImpact,
        available: false,
        rawScore: null,
      };
    }

    const rawScore: number | null = this.scoreRumImpact(signals.rum);

    if (rawScore === null) {
      return {
        key: ImpactPriorityFactorKey.RumImpact,
        available: false,
        rawScore: null,
      };
    }

    const conversionDrop: number | null = readNonNegativeNumber(
      signals.rum.conversionDropPercent,
    );
    const frustratedRate: number | null = readNonNegativeNumber(
      signals.rum.frustratedSessionRatePercent,
    );
    const errorRate: number | null = readNonNegativeNumber(
      signals.rum.errorSessionRatePercent,
    );
    const frustrationCount: number | null = readNonNegativeNumber(
      signals.rum.frustrationCount,
    );

    const parts: Array<string> = [];

    if (conversionDrop !== null && conversionDrop > 0) {
      parts.push(
        `${formatCompactNumber(clamp(conversionDrop, 0, 100))}% conversion drop`,
      );
    }

    if (frustratedRate !== null && frustratedRate > 0) {
      parts.push(
        `${formatCompactNumber(clamp(frustratedRate, 0, 100))}% frustrated sessions`,
      );
    }

    if (errorRate !== null && errorRate > 0) {
      parts.push(
        `${formatCompactNumber(clamp(errorRate, 0, 100))}% error sessions`,
      );
    }

    if (
      frustrationCount !== null &&
      frustrationCount > 0 &&
      frustratedRate === null
    ) {
      const whole: number = Math.floor(frustrationCount);
      parts.push(
        `${formatInt(whole)} RUM frustration ${plural(whole, "signal", "signals")}`,
      );
    }

    const summary: string =
      parts.length > 0 ? parts.join(", ") : "no RUM frustration detected";
    const sentence: string =
      parts.length > 0
        ? `RUM telemetry shows ${joinWithAnd(parts)}.`
        : "RUM telemetry shows no elevated frustration or conversion drop.";

    return {
      key: ImpactPriorityFactorKey.RumImpact,
      available: true,
      rawScore,
      summary,
      sentence,
    };
  }

  private static evaluateCostDelta(
    signals: ImpactPrioritySignals,
  ): FactorEvaluation {
    if (!signals.costDelta) {
      return {
        key: ImpactPriorityFactorKey.CostDelta,
        available: false,
        rawScore: null,
      };
    }

    const rawScore: number | null = this.scoreCostDelta(signals.costDelta);

    if (rawScore === null) {
      return {
        key: ImpactPriorityFactorKey.CostDelta,
        available: false,
        rawScore: null,
      };
    }

    const rawDaily: number | null = readFiniteNumber(
      signals.costDelta.dailyCostIncreaseUsd,
    );
    const rawMonthly: number | null = readFiniteNumber(
      signals.costDelta.monthlyCostIncreaseUsd,
    );
    const rawPercent: number | null = readFiniteNumber(
      signals.costDelta.costIncreasePercent,
    );

    const dailyUsd: number | null =
      rawDaily !== null
        ? Math.max(0, rawDaily)
        : rawMonthly !== null
          ? Math.max(0, rawMonthly) / 30
          : null;
    const pct: number | null =
      rawPercent !== null ? Math.max(0, rawPercent) : null;

    if (rawScore === 0) {
      return {
        key: ImpactPriorityFactorKey.CostDelta,
        available: true,
        rawScore: 0,
        summary: "no cloud cost increase",
        sentence: "No cloud spend increase detected.",
      };
    }

    const dollarPart: string | null =
      dailyUsd !== null && dailyUsd > 0
        ? `$${formatCompactNumber(dailyUsd)}/day`
        : null;
    const pctPart: string | null =
      pct !== null && pct > 0 ? `+${formatCompactNumber(pct)}%` : null;

    const summary: string =
      dollarPart && pctPart
        ? `+${dollarPart} cloud spend (${pctPart})`
        : dollarPart
          ? `+${dollarPart} cloud spend`
          : `${pctPart} cloud spend increase`;

    const sentence: string =
      dollarPart && pctPart
        ? `Cloud spend increased by ${dollarPart} (${pctPart} vs baseline).`
        : dollarPart
          ? `Cloud spend increased by ${dollarPart}.`
          : `Cloud spend increased by ${pctPart} vs baseline.`;

    return {
      key: ImpactPriorityFactorKey.CostDelta,
      available: true,
      rawScore,
      summary,
      sentence,
    };
  }

  private static evaluateSeverity(
    signals: ImpactPrioritySignals,
  ): FactorEvaluation {
    const directScore: number | null = readFiniteNumber(signals.severityScore);
    const normalized: ImpactPrioritySeverity | null = this.normalizeSeverity(
      signals.severity,
    );

    if (directScore === null && normalized === null) {
      return {
        key: ImpactPriorityFactorKey.Severity,
        available: false,
        rawScore: null,
      };
    }

    const rawScore: number =
      directScore !== null
        ? roundTo(clamp(directScore, 0, 100), 2)
        : this.scoreSeverity(normalized!);
    const label: ImpactPrioritySeverity =
      normalized ?? inferSeverityFromScore(rawScore);

    return {
      key: ImpactPriorityFactorKey.Severity,
      available: true,
      rawScore,
      summary: `${label} severity`,
      sentence: `Reported with ${label} severity.`,
    };
  }

  private static resolveSeverityForTieBreak(
    signals: ImpactPrioritySignals,
  ): ImpactPrioritySeverity | null {
    const normalized: ImpactPrioritySeverity | null = this.normalizeSeverity(
      signals.severity,
    );

    if (normalized !== null) {
      return normalized;
    }

    const directScore: number | null = readFiniteNumber(signals.severityScore);

    if (directScore !== null) {
      return inferSeverityFromScore(clamp(directScore, 0, 100));
    }

    return null;
  }

  private static buildExplanations(data: {
    score: number;
    band: ImpactPriorityBand;
    factors: Array<ImpactPriorityFactorBreakdown>;
    evaluations: Array<FactorEvaluation>;
    availableFactorCount: number;
  }): { explanation: string; explanationSentences: Array<string> } {
    const formattedScore: string = formatCompactNumber(data.score);

    if (data.availableFactorCount === 0) {
      const sentence: string = `${data.band} impact priority (${formattedScore}/100): no impact signals were available to score.`;
      return {
        explanation: sentence,
        explanationSentences: [sentence],
      };
    }

    const evaluationByKey: Map<ImpactPriorityFactorKey, FactorEvaluation> =
      new Map<ImpactPriorityFactorKey, FactorEvaluation>();

    for (const evaluation of data.evaluations) {
      evaluationByKey.set(evaluation.key, evaluation);
    }

    const contributing: Array<ImpactPriorityFactorBreakdown> = data.factors
      .filter((factor: ImpactPriorityFactorBreakdown): boolean => {
        return factor.available && factor.contribution > 0;
      })
      .sort(
        (
          a: ImpactPriorityFactorBreakdown,
          b: ImpactPriorityFactorBreakdown,
        ): number => {
          return (
            b.contribution - a.contribution ||
            (b.rawScore ?? 0) - (a.rawScore ?? 0) ||
            compareAsciiStrings(a.key, b.key)
          );
        },
      );

    const topDrivers: Array<string> = contributing
      .slice(0, 3)
      .map((factor: ImpactPriorityFactorBreakdown): string => {
        return factor.summary || factor.label;
      });

    const leadSentence: string =
      topDrivers.length > 0
        ? `${data.band} impact priority (${formattedScore}/100): driven by ${joinWithAnd(topDrivers)}.`
        : `${data.band} impact priority (${formattedScore}/100): evaluated ${data.availableFactorCount} ${plural(data.availableFactorCount, "signal", "signals")} with minimal active impact.`;

    const detailSentences: Array<string> = [];
    const orderedForDetails: Array<ImpactPriorityFactorBreakdown> =
      contributing.length > 0
        ? contributing
        : data.factors.filter(
            (factor: ImpactPriorityFactorBreakdown): boolean => {
              return factor.available;
            },
          );

    for (const factor of orderedForDetails) {
      const sentence: string | undefined = evaluationByKey.get(
        factor.key,
      )?.sentence;

      if (sentence) {
        detailSentences.push(sentence);
      }
    }

    return {
      explanation: leadSentence,
      explanationSentences: [leadSentence, ...detailSentences],
    };
  }
}
