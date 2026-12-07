import AIInsightEvidence, {
  AIInsightCorrelatedFindingSummary,
  AIInsightCorrelationEvidence,
} from "../../Types/AI/AIInsightEvidence";
import AIInsightSeverity from "../../Types/AI/AIInsightSeverity";
import AIInsightType from "../../Types/AI/AIInsightType";

/*
 * DETERMINISTIC MULTI-DETECTOR INSIGHT CORRELATOR (#13195).
 *
 * A single bad deploy or service outage can trigger 7+ separate AIInsight
 * cards (DeployRegression, NewException, ExceptionSpike, ErrorLogSpike,
 * TraceLatencyRegression, TraceFailingOperation, LogErrorPattern), fragmenting
 * triage, cluttering the inbox, and risking redundant fix PRs for the same
 * underlying fault.
 *
 * InsightCorrelator deterministically clusters co-occurring InsightCandidates
 * and existing open AIInsights into unified InsightEpisodes when they:
 *   1. Share the same service (telemetryServiceId, or serviceName fallback)
 *      OR share a 1-hop connected Service Map edge (via ConnectedServices), AND
 *   2. Have no conflicting release/commit metadata (distinct releases stay
 *      separate episodes), AND
 *   3. Overlap within a configurable deploy/time window (default 30 min)
 *      OR share the same commitSha / releaseVersion.
 *
 * Key design guarantees:
 *   - Pure & deterministic: zero I/O, zero LLM calls, zero locale-dependent
 *     sorting, 100% invariant to input ordering.
 *   - Anchor-first clustering: inputs are sorted by the primary root-finding
 *     hierarchy first so the highest-signal root finding anchors each episode,
 *     preventing transitive multi-hop or unbounded time-window chaining.
 *   - Single coordinated fix dispatch: secondary siblings are stamped with
 *     isPrimary: false, primaryFingerprint, episodeKey, and
 *     suppressDuplicateFixDispatch: true so only ONE fix PR / coordinated
 *     triage is dispatched per correlated episode.
 */

export const DEFAULT_CORRELATION_WINDOW_MINUTES: number = 30;
export const MAX_CORRELATED_SUMMARIES: number = 10;
export const MAX_CORRELATED_SERVICES: number = 10;
export const MAX_CORRELATED_TITLE_LENGTH: number = 160;
export const MAX_UNIFIED_SUMMARY_LENGTH: number = 1000;

/*
 * Deterministic primary root-finding hierarchy (lower rank wins):
 *   DeployRegression > NewException / ExceptionSpike > TraceFailingOperation
 *   > TraceLatencyRegression > ErrorLogSpike / LogErrorPattern
 *   > MetricDrift / ProfileHotspot > others.
 */
export const INSIGHT_TYPE_PRIMARY_RANK: Readonly<
  Record<AIInsightType, number>
> = {
  [AIInsightType.DeployRegression]: 0,
  [AIInsightType.FeatureFlagRegression]: 0,
  [AIInsightType.NewException]: 1,
  [AIInsightType.ExceptionSpike]: 1,
  [AIInsightType.TraceFailingOperation]: 2,
  [AIInsightType.TraceLatencyRegression]: 3,
  [AIInsightType.ErrorLogSpike]: 4,
  [AIInsightType.LogErrorPattern]: 4,
  [AIInsightType.MetricDrift]: 5,
  [AIInsightType.ProfileHotspot]: 5,
  [AIInsightType.TraceSlowOperation]: 6,
  [AIInsightType.DataDrift]: 6,
  [AIInsightType.TraceMissingTracing]: 6,
  [AIInsightType.ExceptionMissingStackTrace]: 6,
  [AIInsightType.LogMissingLogging]: 6,
  [AIInsightType.LogNoisyPattern]: 6,
  [AIInsightType.MetricHighCardinality]: 6,
  [AIInsightType.MetricHistogramBuckets]: 6,
  [AIInsightType.MetricMissingMetrics]: 6,
  [AIInsightType.MetricMissingRequestMetrics]: 6,
  [AIInsightType.LlmBadAnswerSpike]: 2,
  [AIInsightType.LlmToolLoop]: 3,
  [AIInsightType.LlmCostRegression]: 4,
  [AIInsightType.RumFrustrationSpike]: 4,
  [AIInsightType.RumWebVitalsRegression]: 5,
  [AIInsightType.ProductFunnelDrop]: 4,
};

const UNKNOWN_TYPE_PRIMARY_RANK: number = 6;

const SEVERITY_RANK: Readonly<Record<AIInsightSeverity, number>> = {
  [AIInsightSeverity.High]: 0,
  [AIInsightSeverity.Medium]: 1,
  [AIInsightSeverity.Low]: 2,
};

const UNKNOWN_SEVERITY_RANK: number = 3;
const MIN_COMMIT_SHA_PREFIX_LENGTH: number = 7;
const MAX_DEPLOY_DETECTION_SPAN_MS: number = 90 * 60 * 1000;

export type InsightCorrelatorSource = "candidate" | "openInsight";

export type ServiceAdjacencyMap =
  | ReadonlyMap<string, ReadonlySet<string> | ReadonlyArray<string>>
  | Readonly<Record<string, ReadonlySet<string> | ReadonlyArray<string>>>;

export interface CorrelatableInsightInput {
  fingerprint: string;
  insightType: AIInsightType;
  title: string;
  severity: AIInsightSeverity;
  source?: InsightCorrelatorSource | undefined;
  insightId?: { toString(): string } | string | null | undefined;
  telemetryServiceId?: { toString(): string } | string | null | undefined;
  serviceName?: string | undefined;
  evidence?: AIInsightEvidence | undefined;
  impactPriorityScore?: number | null | undefined;
  commitSha?: string | undefined;
  releaseVersion?: string | undefined;
  detectedAt?: Date | string | null | undefined;
  firstSeenAt?: Date | string | null | undefined;
  lastSeenAt?: Date | string | null | undefined;
  hasFixDispatched?: boolean | undefined;
  fixAiRunId?: { toString(): string } | string | null | undefined;
}

export interface InsightCorrelatorOptions {
  // 1-hop Service Map adjacency (serviceId -> neighbour serviceIds).
  connectedServices?: ServiceAdjacencyMap | undefined;
  // Deploy/time overlap window in minutes. Defaults to DEFAULT_CORRELATION_WINDOW_MINUTES (30).
  windowMinutes?: number | undefined;
  // Reference clock used when an input lacks an explicit timestamp, and stamped as correlatedAt.
  now?: Date | undefined;
  // Bounded caps for unified evidence summaries.
  maxSummaries?: number | undefined;
  maxServices?: number | undefined;
  maxTitleLength?: number | undefined;
  maxUnifiedSummaryLength?: number | undefined;
}

export interface InsightEpisodeMember {
  fingerprint: string;
  insightType: AIInsightType;
  title: string;
  severity: AIInsightSeverity;
  source: InsightCorrelatorSource;
  insightId?: string | undefined;
  serviceId?: string | undefined;
  serviceName?: string | undefined;
  impactPriorityScore?: number | undefined;
  commitSha?: string | undefined;
  releaseVersion?: string | undefined;
  hasFixDispatched: boolean;
  fixAiRunId?: string | undefined;
  isPrimary: boolean;
  suppressDuplicateFixDispatch: boolean;
  correlation: AIInsightCorrelationEvidence;
}

export interface InsightEpisode {
  episodeKey: string;
  primary: InsightEpisodeMember;
  siblings: Array<InsightEpisodeMember>;
  members: Array<InsightEpisodeMember>;
  isCorrelated: boolean;
  correlatedCount: number;
  correlatedTypes: Array<AIInsightType>;
  correlatedServices: Array<string>;
  correlatedSummaries: Array<AIInsightCorrelatedFindingSummary>;
  unifiedSummary: string;
  truncatedSiblingCount: number;
  commitSha?: string | undefined;
  releaseVersion?: string | undefined;
  hasActiveFix: boolean;
  existingFixAiRunId?: string | undefined;
  windowStartAt?: string | undefined;
  windowEndAt?: string | undefined;
}

export interface InsightCorrelationResult {
  // Every episode (correlated multi-finding episodes and standalone singletons), in deterministic priority order.
  episodes: Array<InsightEpisode>;
  // Multi-finding episodes only (correlatedCount >= 2).
  correlatedEpisodes: Array<InsightEpisode>;
  // Lookup from fingerprint to its member entry across all episodes.
  memberByFingerprint: Map<string, InsightEpisodeMember>;
  // Lookup from fingerprint to AIInsightCorrelationEvidence ONLY for correlated episodes (correlatedCount >= 2).
  correlationByFingerprint: Map<string, AIInsightCorrelationEvidence>;
}

interface NormalizedInsightNode {
  fingerprint: string;
  insightType: AIInsightType;
  title: string;
  severity: AIInsightSeverity;
  source: InsightCorrelatorSource;
  insightId?: string | undefined;
  serviceId: string;
  serviceName: string;
  displayServiceName: string;
  impactPriorityScore?: number | undefined;
  commitSha?: string | undefined;
  releaseVersion?: string | undefined;
  windowStartMs?: number | undefined;
  windowEndMs?: number | undefined;
  hasFixDispatched: boolean;
  fixAiRunId?: string | undefined;
  existingEpisodeKey?: string | undefined;
}

interface WorkingEpisode {
  anchor: NormalizedInsightNode;
  members: Array<NormalizedInsightNode>;
  commitSha?: string | undefined;
  releaseVersion?: string | undefined;
  windowStartMs?: number | undefined;
  windowEndMs?: number | undefined;
}

interface EpisodeMatchScore {
  episodeIndex: number;
  sharesRelease: boolean;
  sameService: boolean;
  gapMs: number;
}

function normalizeId(
  value: { toString(): string } | string | null | undefined,
): string {
  if (!value) {
    return "";
  }

  return value.toString().trim().toLowerCase();
}

function normalizeName(value: string | null | undefined): string {
  if (!value) {
    return "";
  }

  return value.trim().toLowerCase();
}

function normalizeCommitSha(
  value: string | null | undefined,
): string | undefined {
  if (!value) {
    return undefined;
  }

  const normalized: string = value.trim().toLowerCase();
  return normalized || undefined;
}

function normalizeReleaseVersion(
  value: string | null | undefined,
): string | undefined {
  if (!value) {
    return undefined;
  }

  const normalized: string = value.trim().toLowerCase();
  return normalized || undefined;
}

function sanitizeInlineText(value: string): string {
  return value
    .replace(/[\r\n\t]+/g, " ")
    .replace(/\s{2,}/g, " ")
    .trim();
}

function truncateText(value: string, maxLength: number): string {
  const safeMax: number = Math.max(1, Math.floor(maxLength));

  if (value.length <= safeMax) {
    return value;
  }

  if (safeMax <= 1) {
    return value.slice(0, safeMax);
  }

  return `${value.slice(0, safeMax - 1).trimEnd()}…`;
}

function compareAscii(a: string, b: string): number {
  if (a < b) {
    return -1;
  }

  if (a > b) {
    return 1;
  }

  return 0;
}

function readFiniteNumber(value: unknown): number | undefined {
  if (typeof value === "number" && Number.isFinite(value)) {
    return value;
  }

  return undefined;
}

function parseTimestampMs(
  value: Date | string | null | undefined,
): number | undefined {
  if (!value) {
    return undefined;
  }

  if (value instanceof Date) {
    const ms: number = value.getTime();
    return Number.isFinite(ms) ? ms : undefined;
  }

  if (typeof value === "string" && value.trim()) {
    const ms: number = Date.parse(value);
    return Number.isFinite(ms) ? ms : undefined;
  }

  return undefined;
}

/*
 * Browser-safe deterministic 64-bit hex digest built from two independent
 * 32-bit FNV-1a passes over UTF-16 code units. Used for stable, URL-safe
 * episode keys without requiring Node's crypto module.
 */
function hashHex64(input: string): string {
  let h1: number = 0x811c9dc5;
  let h2: number = 0x9e3779b9;

  for (let i: number = 0; i < input.length; i++) {
    const code: number = input.charCodeAt(i);
    h1 ^= code;
    h1 = Math.imul(h1, 0x01000193) >>> 0;

    h2 ^= code + i;
    h2 = Math.imul(h2, 0x85ebca6b) >>> 0;
  }

  // Final avalanche mix.
  h1 ^= h1 >>> 16;
  h1 = Math.imul(h1, 0x7feb352d) >>> 0;
  h1 ^= h1 >>> 15;

  h2 ^= h2 >>> 16;
  h2 = Math.imul(h2, 0x846ca68b) >>> 0;
  h2 ^= h2 >>> 15;

  return `${h1.toString(16).padStart(8, "0")}${h2.toString(16).padStart(8, "0")}`;
}

function commitShasMatch(a: string, b: string): boolean {
  if (a === b) {
    return true;
  }

  if (
    a.length >= MIN_COMMIT_SHA_PREFIX_LENGTH &&
    b.length >= MIN_COMMIT_SHA_PREFIX_LENGTH
  ) {
    return a.startsWith(b) || b.startsWith(a);
  }

  return false;
}

function normalizeAdjacencyMap(
  raw: ServiceAdjacencyMap | undefined,
): Map<string, Set<string>> {
  const adjacency: Map<string, Set<string>> = new Map<string, Set<string>>();

  if (!raw) {
    return adjacency;
  }

  const addUndirectedEdge: (a: string, b: string) => void = (
    a: string,
    b: string,
  ): void => {
    if (!a || !b || a === b) {
      return;
    }

    let setA: Set<string> | undefined = adjacency.get(a);

    if (!setA) {
      setA = new Set<string>();
      adjacency.set(a, setA);
    }

    setA.add(b);

    let setB: Set<string> | undefined = adjacency.get(b);

    if (!setB) {
      setB = new Set<string>();
      adjacency.set(b, setB);
    }

    setB.add(a);
  };

  const entries: Array<
    [string, ReadonlySet<string> | ReadonlyArray<string> | undefined]
  > =
    raw instanceof Map
      ? Array.from(raw.entries())
      : Object.entries(
          raw as Record<string, ReadonlySet<string> | ReadonlyArray<string>>,
        );

  for (const [rawFrom, neighbours] of entries) {
    const fromId: string = normalizeId(rawFrom);

    if (!fromId || !neighbours) {
      continue;
    }

    for (const rawTo of neighbours) {
      const toId: string = normalizeId(rawTo);
      addUndirectedEdge(fromId, toId);
    }
  }

  return adjacency;
}

function isOneHopAdjacent(
  adjacency: ReadonlyMap<string, ReadonlySet<string>>,
  serviceIdA: string,
  serviceIdB: string,
): boolean {
  if (!serviceIdA || !serviceIdB || serviceIdA === serviceIdB) {
    return false;
  }

  return Boolean(
    adjacency.get(serviceIdA)?.has(serviceIdB) ||
      adjacency.get(serviceIdB)?.has(serviceIdA),
  );
}

function computeIntervalGapMs(
  a: { windowStartMs?: number | undefined; windowEndMs?: number | undefined },
  b: { windowStartMs?: number | undefined; windowEndMs?: number | undefined },
): number | undefined {
  if (
    a.windowStartMs === undefined ||
    a.windowEndMs === undefined ||
    b.windowStartMs === undefined ||
    b.windowEndMs === undefined
  ) {
    return undefined;
  }

  return Math.max(
    0,
    a.windowStartMs - b.windowEndMs,
    b.windowStartMs - a.windowEndMs,
  );
}

function resolvePositiveCap(
  value: number | undefined,
  fallback: number,
): number {
  if (value !== undefined && Number.isFinite(value) && value >= 1) {
    return Math.floor(value);
  }

  return fallback;
}

function resolveWindowMinutes(value: number | undefined): number {
  if (value !== undefined && Number.isFinite(value) && value >= 0) {
    return value;
  }

  return DEFAULT_CORRELATION_WINDOW_MINUTES;
}

export default class InsightCorrelator {
  public static getPrimaryTypeRank(
    insightType: AIInsightType | string | undefined,
  ): number {
    if (!insightType) {
      return UNKNOWN_TYPE_PRIMARY_RANK;
    }

    const rank: number | undefined =
      INSIGHT_TYPE_PRIMARY_RANK[insightType as AIInsightType];

    return rank !== undefined ? rank : UNKNOWN_TYPE_PRIMARY_RANK;
  }

  public static getSeverityRank(
    severity: AIInsightSeverity | string | undefined,
  ): number {
    if (!severity) {
      return UNKNOWN_SEVERITY_RANK;
    }

    const rank: number | undefined =
      SEVERITY_RANK[severity as AIInsightSeverity];

    return rank !== undefined ? rank : UNKNOWN_SEVERITY_RANK;
  }

  /*
   * Deterministic primary root-finding comparator (negative means `a` wins).
   * Order:
   *   1. Primary insightType hierarchy
   *   2. Highest impactPriorityScore
   *   3. Highest severity (High > Medium > Low)
   *   4. Deterministic ASCII fingerprint order
   */
  public static comparePrimaryPriority(
    a: {
      insightType: AIInsightType | string | undefined;
      impactPriorityScore?: number | null | undefined;
      severity: AIInsightSeverity | string | undefined;
      fingerprint: string;
    },
    b: {
      insightType: AIInsightType | string | undefined;
      impactPriorityScore?: number | null | undefined;
      severity: AIInsightSeverity | string | undefined;
      fingerprint: string;
    },
  ): number {
    const typeDelta: number =
      this.getPrimaryTypeRank(a.insightType) -
      this.getPrimaryTypeRank(b.insightType);

    if (typeDelta !== 0) {
      return typeDelta;
    }

    const scoreA: number = readFiniteNumber(a.impactPriorityScore) ?? -1;
    const scoreB: number = readFiniteNumber(b.impactPriorityScore) ?? -1;

    if (scoreA !== scoreB) {
      return scoreB - scoreA;
    }

    const severityDelta: number =
      this.getSeverityRank(a.severity) - this.getSeverityRank(b.severity);

    if (severityDelta !== 0) {
      return severityDelta;
    }

    return compareAscii(a.fingerprint, b.fingerprint);
  }

  // True when correlation metadata marks this finding as a secondary sibling whose duplicate auto-fix should be suppressed.
  public static isDuplicateFixSuppressed(
    evidence: AIInsightEvidence | undefined,
  ): boolean {
    return evidence?.correlation?.suppressDuplicateFixDispatch === true;
  }

  public static extractServiceId(item: {
    telemetryServiceId?: { toString(): string } | string | null | undefined;
    evidence?: AIInsightEvidence | undefined;
  }): string {
    return normalizeId(
      item.telemetryServiceId ||
        item.evidence?.featureFlagRegression?.serviceId ||
        item.evidence?.profile?.serviceId ||
        item.evidence?.trace?.serviceId ||
        item.evidence?.exception?.serviceId ||
        item.evidence?.exceptionStackTrace?.serviceId ||
        item.evidence?.log?.serviceId ||
        item.evidence?.metric?.serviceId ||
        item.evidence?.metricDrift?.primaryEntityId ||
        item.evidence?.llmBadAnswer?.serviceId ||
        item.evidence?.llmToolLoop?.serviceId ||
        item.evidence?.llmCostRegression?.serviceId,
    );
  }

  public static extractServiceName(item: {
    serviceName?: string | undefined;
    evidence?: AIInsightEvidence | undefined;
  }): string {
    return normalizeName(
      item.serviceName ||
        item.evidence?.logSpike?.topServices?.[0]?.serviceName ||
        item.evidence?.llmBadAnswer?.serviceName ||
        item.evidence?.llmToolLoop?.serviceName ||
        item.evidence?.llmCostRegression?.serviceName,
    );
  }

  public static extractDisplayServiceName(item: {
    serviceName?: string | undefined;
    evidence?: AIInsightEvidence | undefined;
  }): string {
    return sanitizeInlineText(
      item.serviceName ||
        item.evidence?.logSpike?.topServices?.[0]?.serviceName ||
        item.evidence?.llmBadAnswer?.serviceName ||
        item.evidence?.llmToolLoop?.serviceName ||
        item.evidence?.llmCostRegression?.serviceName ||
        "",
    );
  }

  public static extractCommitSha(item: {
    commitSha?: string | undefined;
    evidence?: AIInsightEvidence | undefined;
  }): string | undefined {
    return normalizeCommitSha(
      item.commitSha ||
        item.evidence?.deployRegression?.response?.commitSha ||
        item.evidence?.deployRegression?.commitSha ||
        item.evidence?.llmCostRegression?.deployCommitSha,
    );
  }

  public static extractReleaseVersion(item: {
    releaseVersion?: string | undefined;
    evidence?: AIInsightEvidence | undefined;
  }): string | undefined {
    return normalizeReleaseVersion(
      item.releaseVersion ||
        item.evidence?.deployRegression?.version ||
        item.evidence?.llmCostRegression?.deployVersion,
    );
  }

  public static extractImpactPriorityScore(item: {
    impactPriorityScore?: number | null | undefined;
    evidence?: AIInsightEvidence | undefined;
  }): number | undefined {
    return (
      readFiniteNumber(item.impactPriorityScore) ??
      readFiniteNumber(item.evidence?.impactPriority?.score)
    );
  }

  /*
   * Deterministically cluster co-occurring candidates and open insights into
   * InsightEpisodes. Never mutates inputs.
   */
  public static correlate(
    inputs: ReadonlyArray<CorrelatableInsightInput>,
    options: InsightCorrelatorOptions = {},
  ): InsightCorrelationResult {
    const emptyResult: InsightCorrelationResult = {
      episodes: [],
      correlatedEpisodes: [],
      memberByFingerprint: new Map<string, InsightEpisodeMember>(),
      correlationByFingerprint: new Map<string, AIInsightCorrelationEvidence>(),
    };

    if (inputs.length === 0) {
      return emptyResult;
    }

    const windowMinutes: number = resolveWindowMinutes(options.windowMinutes);
    const windowMs: number = windowMinutes * 60 * 1000;
    const maxSummaries: number = resolvePositiveCap(
      options.maxSummaries,
      MAX_CORRELATED_SUMMARIES,
    );
    const maxServices: number = resolvePositiveCap(
      options.maxServices,
      MAX_CORRELATED_SERVICES,
    );
    const maxTitleLength: number = resolvePositiveCap(
      options.maxTitleLength,
      MAX_CORRELATED_TITLE_LENGTH,
    );
    const maxUnifiedSummaryLength: number = resolvePositiveCap(
      options.maxUnifiedSummaryLength,
      MAX_UNIFIED_SUMMARY_LENGTH,
    );
    const adjacency: Map<string, Set<string>> = normalizeAdjacencyMap(
      options.connectedServices,
    );
    const defaultTimestampMs: number | undefined = options.now
      ? parseTimestampMs(options.now)
      : undefined;
    const correlatedAtIso: string | undefined = options.now
      ? options.now.toISOString()
      : undefined;

    // Step 1: Normalize and deduplicate by fingerprint (merging fresh candidate + open insight cleanly).
    const nodes: Array<NormalizedInsightNode> = this.normalizeAndDeduplicate({
      inputs,
      windowMs,
      defaultTimestampMs,
    });

    // Step 2: Unambiguously fill missing serviceIds when another item maps the same serviceName to a single serviceId.
    this.resolveUnambiguousServiceIds(nodes);

    // Step 3: Sort in canonical primary-priority order so clustering is 100% invariant to input ordering.
    nodes.sort((a: NormalizedInsightNode, b: NormalizedInsightNode): number => {
      return this.comparePrimaryPriority(a, b);
    });

    // Step 4: Anchor-first deterministic clustering.
    const workingEpisodes: Array<WorkingEpisode> = [];

    for (const node of nodes) {
      let bestMatch: EpisodeMatchScore | null = null;

      for (let i: number = 0; i < workingEpisodes.length; i++) {
        const ep: WorkingEpisode = workingEpisodes[i]!;
        const match: EpisodeMatchScore | null = this.evaluateEpisodeMatch({
          node,
          episode: ep,
          episodeIndex: i,
          adjacency,
          windowMs,
        });

        if (!match) {
          continue;
        }

        if (!bestMatch || this.isBetterMatch(match, bestMatch)) {
          bestMatch = match;
        }
      }

      if (bestMatch) {
        const target: WorkingEpisode = workingEpisodes[bestMatch.episodeIndex]!;
        target.members.push(node);

        if (!target.commitSha && node.commitSha) {
          target.commitSha = node.commitSha;
        }

        if (!target.releaseVersion && node.releaseVersion) {
          target.releaseVersion = node.releaseVersion;
        }

        if (node.windowStartMs !== undefined) {
          target.windowStartMs =
            target.windowStartMs === undefined
              ? node.windowStartMs
              : Math.min(target.windowStartMs, node.windowStartMs);
        }

        if (node.windowEndMs !== undefined) {
          target.windowEndMs =
            target.windowEndMs === undefined
              ? node.windowEndMs
              : Math.max(target.windowEndMs, node.windowEndMs);
        }
      } else {
        workingEpisodes.push({
          anchor: node,
          members: [node],
          commitSha: node.commitSha,
          releaseVersion: node.releaseVersion,
          windowStartMs: node.windowStartMs,
          windowEndMs: node.windowEndMs,
        });
      }
    }

    // Step 5: Materialize InsightEpisodes, deterministic episodeKeys, and bounded unified evidence summaries.
    const usedEpisodeKeys: Set<string> = new Set<string>();
    const episodes: Array<InsightEpisode> = [];
    const correlatedEpisodes: Array<InsightEpisode> = [];
    const memberByFingerprint: Map<string, InsightEpisodeMember> = new Map<
      string,
      InsightEpisodeMember
    >();
    const correlationByFingerprint: Map<string, AIInsightCorrelationEvidence> =
      new Map<string, AIInsightCorrelationEvidence>();

    for (const working of workingEpisodes) {
      const episode: InsightEpisode = this.buildEpisode({
        working,
        usedEpisodeKeys,
        maxSummaries,
        maxServices,
        maxTitleLength,
        maxUnifiedSummaryLength,
        correlatedAtIso,
      });

      episodes.push(episode);

      if (episode.isCorrelated) {
        correlatedEpisodes.push(episode);
      }

      for (const member of episode.members) {
        memberByFingerprint.set(member.fingerprint, member);

        if (episode.isCorrelated) {
          correlationByFingerprint.set(member.fingerprint, member.correlation);
        }
      }
    }

    return {
      episodes,
      correlatedEpisodes,
      memberByFingerprint,
      correlationByFingerprint,
    };
  }

  private static normalizeAndDeduplicate(data: {
    inputs: ReadonlyArray<CorrelatableInsightInput>;
    windowMs: number;
    defaultTimestampMs: number | undefined;
  }): Array<NormalizedInsightNode> {
    const byFingerprint: Map<string, NormalizedInsightNode> = new Map<
      string,
      NormalizedInsightNode
    >();

    for (const input of data.inputs) {
      const fingerprint: string = (input.fingerprint || "").trim();

      if (!fingerprint) {
        continue;
      }

      const normalized: NormalizedInsightNode = this.normalizeNode({
        input,
        fingerprint,
        windowMs: data.windowMs,
        defaultTimestampMs: data.defaultTimestampMs,
      });

      const existing: NormalizedInsightNode | undefined =
        byFingerprint.get(fingerprint);

      if (!existing) {
        byFingerprint.set(fingerprint, normalized);
      } else {
        byFingerprint.set(
          fingerprint,
          this.mergeDuplicateFingerprintNodes(existing, normalized),
        );
      }
    }

    return Array.from(byFingerprint.values());
  }

  private static normalizeNode(data: {
    input: CorrelatableInsightInput;
    fingerprint: string;
    windowMs: number;
    defaultTimestampMs: number | undefined;
  }): NormalizedInsightNode {
    const { input, fingerprint, windowMs, defaultTimestampMs } = data;
    const source: InsightCorrelatorSource = input.source || "candidate";
    const serviceId: string = this.extractServiceId(input);
    const serviceName: string = this.extractServiceName(input);
    const displayServiceName: string = this.extractDisplayServiceName(input);
    const impactPriorityScore: number | undefined =
      this.extractImpactPriorityScore(input);
    const commitSha: string | undefined = this.extractCommitSha(input);
    const releaseVersion: string | undefined =
      this.extractReleaseVersion(input);
    const fixAiRunId: string | undefined = input.fixAiRunId
      ? input.fixAiRunId.toString().trim() || undefined
      : undefined;
    const hasFixDispatched: boolean = Boolean(
      input.hasFixDispatched || fixAiRunId,
    );
    const insightId: string | undefined = input.insightId
      ? input.insightId.toString().trim() || undefined
      : undefined;
    const existingCorrelation: AIInsightCorrelationEvidence | undefined =
      input.evidence?.correlation;
    const existingEpisodeKey: string | undefined =
      existingCorrelation?.isPrimary === true &&
      existingCorrelation.primaryFingerprint === fingerprint
        ? existingCorrelation.episodeKey?.trim() || undefined
        : undefined;

    const observedMs: number | undefined =
      parseTimestampMs(input.detectedAt) ??
      parseTimestampMs(input.lastSeenAt) ??
      parseTimestampMs(input.firstSeenAt) ??
      defaultTimestampMs;

    const deployChangeMs: number | undefined = parseTimestampMs(
      input.evidence?.deployRegression?.changeTime,
    );

    let windowStartMs: number | undefined = observedMs;
    let windowEndMs: number | undefined = observedMs;

    if (deployChangeMs !== undefined) {
      if (observedMs === undefined) {
        windowStartMs = deployChangeMs;
        windowEndMs = deployChangeMs;
      } else {
        const spanCapMs: number = Math.max(
          windowMs * 2,
          MAX_DEPLOY_DETECTION_SPAN_MS,
        );

        if (
          deployChangeMs <= observedMs &&
          observedMs - deployChangeMs <= spanCapMs
        ) {
          windowStartMs = deployChangeMs;
          windowEndMs = observedMs;
        } else {
          windowStartMs = deployChangeMs;
          windowEndMs = deployChangeMs;
        }
      }
    }

    return {
      fingerprint,
      insightType: input.insightType,
      title: sanitizeInlineText(input.title || input.insightType),
      severity: input.severity,
      source,
      insightId,
      serviceId,
      serviceName,
      displayServiceName,
      impactPriorityScore,
      commitSha,
      releaseVersion,
      windowStartMs,
      windowEndMs,
      hasFixDispatched,
      fixAiRunId,
      existingEpisodeKey,
    };
  }

  /*
   * Merge two entries with the identical fingerprint (e.g. a fresh candidate
   * refreshing an already-open AIInsight). Fresh candidate telemetry wins on
   * live fields while persisted insight provenance (insightId, fixAiRunId,
   * existingEpisodeKey) is preserved. Order-independent for same-source dupes.
   */
  private static mergeDuplicateFingerprintNodes(
    a: NormalizedInsightNode,
    b: NormalizedInsightNode,
  ): NormalizedInsightNode {
    let preferred: NormalizedInsightNode;
    let fallback: NormalizedInsightNode;

    if (a.source !== b.source) {
      preferred = a.source === "candidate" ? a : b;
      fallback = a.source === "candidate" ? b : a;
    } else if (this.comparePrimaryPriority(a, b) <= 0) {
      preferred = a;
      fallback = b;
    } else {
      preferred = b;
      fallback = a;
    }

    const windowStartMs: number | undefined =
      preferred.windowStartMs !== undefined &&
      fallback.windowStartMs !== undefined
        ? Math.min(preferred.windowStartMs, fallback.windowStartMs)
        : preferred.windowStartMs ?? fallback.windowStartMs;

    const windowEndMs: number | undefined =
      preferred.windowEndMs !== undefined && fallback.windowEndMs !== undefined
        ? Math.max(preferred.windowEndMs, fallback.windowEndMs)
        : preferred.windowEndMs ?? fallback.windowEndMs;

    return {
      fingerprint: preferred.fingerprint,
      insightType: preferred.insightType,
      title: preferred.title || fallback.title,
      severity: preferred.severity,
      source: preferred.source,
      insightId: preferred.insightId || fallback.insightId,
      serviceId: preferred.serviceId || fallback.serviceId,
      serviceName: preferred.serviceName || fallback.serviceName,
      displayServiceName:
        preferred.displayServiceName || fallback.displayServiceName,
      impactPriorityScore:
        preferred.impactPriorityScore ?? fallback.impactPriorityScore,
      commitSha: preferred.commitSha || fallback.commitSha,
      releaseVersion: preferred.releaseVersion || fallback.releaseVersion,
      windowStartMs,
      windowEndMs,
      hasFixDispatched: preferred.hasFixDispatched || fallback.hasFixDispatched,
      fixAiRunId: preferred.fixAiRunId || fallback.fixAiRunId,
      existingEpisodeKey:
        fallback.existingEpisodeKey || preferred.existingEpisodeKey,
    };
  }

  private static resolveUnambiguousServiceIds(
    nodes: Array<NormalizedInsightNode>,
  ): void {
    const serviceIdsByName: Map<string, Set<string>> = new Map<
      string,
      Set<string>
    >();

    for (const node of nodes) {
      if (node.serviceName && node.serviceId) {
        let ids: Set<string> | undefined = serviceIdsByName.get(
          node.serviceName,
        );

        if (!ids) {
          ids = new Set<string>();
          serviceIdsByName.set(node.serviceName, ids);
        }

        ids.add(node.serviceId);
      }
    }

    for (const node of nodes) {
      if (!node.serviceId && node.serviceName) {
        const ids: Set<string> | undefined = serviceIdsByName.get(
          node.serviceName,
        );

        if (ids && ids.size === 1) {
          node.serviceId = Array.from(ids)[0]!;
        }
      }
    }
  }

  private static evaluateEpisodeMatch(data: {
    node: NormalizedInsightNode;
    episode: WorkingEpisode;
    episodeIndex: number;
    adjacency: ReadonlyMap<string, ReadonlySet<string>>;
    windowMs: number;
  }): EpisodeMatchScore | null {
    const { node, episode, episodeIndex, adjacency, windowMs } = data;
    const anchor: NormalizedInsightNode = episode.anchor;

    // 1. Service proximity (same service OR 1-hop connected edge).
    let sameService: boolean = false;

    if (node.serviceId && anchor.serviceId) {
      sameService = node.serviceId === anchor.serviceId;
    } else if (node.serviceName && anchor.serviceName) {
      sameService = node.serviceName === anchor.serviceName;
    }

    const oneHopConnected: boolean =
      !sameService &&
      Boolean(node.serviceId && anchor.serviceId) &&
      isOneHopAdjacent(adjacency, node.serviceId, anchor.serviceId);

    if (!sameService && !oneHopConnected) {
      return null;
    }

    // 2. Release/commit compatibility — distinct releases never collapse into the same episode.
    const hasCommitConflict: boolean = Boolean(
      node.commitSha &&
        episode.commitSha &&
        !commitShasMatch(node.commitSha, episode.commitSha),
    );
    const hasVersionConflict: boolean = Boolean(
      node.releaseVersion &&
        episode.releaseVersion &&
        node.releaseVersion !== episode.releaseVersion,
    );

    if (hasCommitConflict || hasVersionConflict) {
      return null;
    }

    // 3. Shared commit/release OR overlapping deploy/time window.
    const sharesCommit: boolean = Boolean(
      node.commitSha &&
        episode.commitSha &&
        commitShasMatch(node.commitSha, episode.commitSha),
    );
    const sharesVersion: boolean = Boolean(
      node.releaseVersion &&
        episode.releaseVersion &&
        node.releaseVersion === episode.releaseVersion,
    );
    const sharesRelease: boolean = sharesCommit || sharesVersion;

    const gapMs: number | undefined = computeIntervalGapMs(node, anchor);
    const overlapsWindow: boolean = gapMs !== undefined && gapMs <= windowMs;

    if (!sharesRelease && !overlapsWindow) {
      return null;
    }

    return {
      episodeIndex,
      sharesRelease,
      sameService,
      gapMs: gapMs ?? Number.POSITIVE_INFINITY,
    };
  }

  private static isBetterMatch(
    candidate: EpisodeMatchScore,
    current: EpisodeMatchScore,
  ): boolean {
    if (candidate.sharesRelease !== current.sharesRelease) {
      return candidate.sharesRelease;
    }

    if (candidate.sameService !== current.sameService) {
      return candidate.sameService;
    }

    if (candidate.gapMs !== current.gapMs) {
      return candidate.gapMs < current.gapMs;
    }

    return candidate.episodeIndex < current.episodeIndex;
  }

  private static buildEpisode(data: {
    working: WorkingEpisode;
    usedEpisodeKeys: Set<string>;
    maxSummaries: number;
    maxServices: number;
    maxTitleLength: number;
    maxUnifiedSummaryLength: number;
    correlatedAtIso: string | undefined;
  }): InsightEpisode {
    const {
      working,
      usedEpisodeKeys,
      maxSummaries,
      maxServices,
      maxTitleLength,
      maxUnifiedSummaryLength,
      correlatedAtIso,
    } = data;

    const primaryNode: NormalizedInsightNode = working.members[0]!;
    const episodeKey: string = this.buildEpisodeKey({
      working,
      primaryNode,
      usedEpisodeKeys,
    });
    const isCorrelated: boolean = working.members.length >= 2;

    // Distinct types in primary-priority order.
    const correlatedTypes: Array<AIInsightType> = [];
    const seenTypes: Set<AIInsightType> = new Set<AIInsightType>();

    for (const member of working.members) {
      if (!seenTypes.has(member.insightType)) {
        seenTypes.add(member.insightType);
        correlatedTypes.push(member.insightType);
      }
    }

    // Distinct affected service labels in member priority order (capped).
    const correlatedServices: Array<string> = [];
    const seenServices: Set<string> = new Set<string>();

    for (const member of working.members) {
      const label: string = member.displayServiceName || member.serviceId;

      if (!label) {
        continue;
      }

      const normKey: string = label.toLowerCase();

      if (!seenServices.has(normKey)) {
        seenServices.add(normKey);

        if (correlatedServices.length < maxServices) {
          correlatedServices.push(label);
        }
      }
    }

    // Bounded member summaries (primary first, then siblings in priority order).
    const correlatedSummaries: Array<AIInsightCorrelatedFindingSummary> =
      working.members
        .slice(0, maxSummaries)
        .map(
          (
            member: NormalizedInsightNode,
            idx: number,
          ): AIInsightCorrelatedFindingSummary => {
            const summary: AIInsightCorrelatedFindingSummary = {
              fingerprint: member.fingerprint,
              insightType: member.insightType,
              title: truncateText(member.title, maxTitleLength),
              severity: member.severity,
              isPrimary: idx === 0,
            };

            if (member.serviceId) {
              summary.serviceId = member.serviceId;
            }

            if (member.displayServiceName) {
              summary.serviceName = member.displayServiceName;
            }

            return summary;
          },
        );

    const truncatedSiblingCount: number = Math.max(
      0,
      working.members.length - correlatedSummaries.length,
    );

    const unifiedSummary: string = this.buildUnifiedSummary({
      totalCount: working.members.length,
      primarySummary: correlatedSummaries[0]!,
      siblingSummaries: correlatedSummaries.slice(1),
      correlatedServices,
      truncatedSiblingCount,
      maxLength: maxUnifiedSummaryLength,
    });

    const activeFixMember: NormalizedInsightNode | undefined =
      working.members.find((member: NormalizedInsightNode): boolean => {
        return member.hasFixDispatched;
      });
    const hasActiveFix: boolean = Boolean(activeFixMember);
    const existingFixAiRunId: string | undefined = activeFixMember?.fixAiRunId;

    const members: Array<InsightEpisodeMember> = working.members.map(
      (member: NormalizedInsightNode, idx: number): InsightEpisodeMember => {
        const isPrimary: boolean = idx === 0;
        const otherMemberHasActiveFix: boolean = working.members.some(
          (other: NormalizedInsightNode): boolean => {
            return (
              other.fingerprint !== member.fingerprint && other.hasFixDispatched
            );
          },
        );
        const suppressDuplicateFixDispatch: boolean =
          !isPrimary || otherMemberHasActiveFix;

        const correlation: AIInsightCorrelationEvidence = {
          episodeKey,
          isPrimary,
          primaryFingerprint: primaryNode.fingerprint,
          correlatedCount: working.members.length,
          correlatedTypes: [...correlatedTypes],
          correlatedSummaries: correlatedSummaries.map(
            (
              entry: AIInsightCorrelatedFindingSummary,
            ): AIInsightCorrelatedFindingSummary => {
              return { ...entry };
            },
          ),
          unifiedSummary,
          suppressDuplicateFixDispatch,
        };

        if (correlatedServices.length > 0) {
          correlation.correlatedServices = [...correlatedServices];
        }

        if (working.commitSha) {
          correlation.commitSha = working.commitSha;
        }

        if (working.releaseVersion) {
          correlation.releaseVersion = working.releaseVersion;
        }

        if (truncatedSiblingCount > 0) {
          correlation.truncatedSiblingCount = truncatedSiblingCount;
        }

        if (correlatedAtIso) {
          correlation.correlatedAt = correlatedAtIso;
        }

        const episodeMember: InsightEpisodeMember = {
          fingerprint: member.fingerprint,
          insightType: member.insightType,
          title: member.title,
          severity: member.severity,
          source: member.source,
          hasFixDispatched: member.hasFixDispatched,
          isPrimary,
          suppressDuplicateFixDispatch,
          correlation,
        };

        if (member.insightId) {
          episodeMember.insightId = member.insightId;
        }

        if (member.serviceId) {
          episodeMember.serviceId = member.serviceId;
        }

        if (member.displayServiceName) {
          episodeMember.serviceName = member.displayServiceName;
        }

        if (member.impactPriorityScore !== undefined) {
          episodeMember.impactPriorityScore = member.impactPriorityScore;
        }

        if (member.commitSha) {
          episodeMember.commitSha = member.commitSha;
        }

        if (member.releaseVersion) {
          episodeMember.releaseVersion = member.releaseVersion;
        }

        if (member.fixAiRunId) {
          episodeMember.fixAiRunId = member.fixAiRunId;
        }

        return episodeMember;
      },
    );

    const episode: InsightEpisode = {
      episodeKey,
      primary: members[0]!,
      siblings: members.slice(1),
      members,
      isCorrelated,
      correlatedCount: members.length,
      correlatedTypes,
      correlatedServices,
      correlatedSummaries,
      unifiedSummary,
      truncatedSiblingCount,
      hasActiveFix,
    };

    if (working.commitSha) {
      episode.commitSha = working.commitSha;
    }

    if (working.releaseVersion) {
      episode.releaseVersion = working.releaseVersion;
    }

    if (existingFixAiRunId) {
      episode.existingFixAiRunId = existingFixAiRunId;
    }

    if (working.windowStartMs !== undefined) {
      episode.windowStartAt = new Date(working.windowStartMs).toISOString();
    }

    if (working.windowEndMs !== undefined) {
      episode.windowEndAt = new Date(working.windowEndMs).toISOString();
    }

    return episode;
  }

  private static buildEpisodeKey(data: {
    working: WorkingEpisode;
    primaryNode: NormalizedInsightNode;
    usedEpisodeKeys: Set<string>;
  }): string {
    const { working, primaryNode, usedEpisodeKeys } = data;

    if (
      primaryNode.existingEpisodeKey &&
      !usedEpisodeKeys.has(primaryNode.existingEpisodeKey)
    ) {
      usedEpisodeKeys.add(primaryNode.existingEpisodeKey);
      return primaryNode.existingEpisodeKey;
    }

    const scopeService: string =
      primaryNode.serviceId || primaryNode.serviceName || "global";
    const releaseTag: string =
      working.commitSha || working.releaseVersion || "";
    const baseSeed: string = `${scopeService}|${primaryNode.fingerprint}|${releaseTag}`;
    let key: string = `ep-${hashHex64(baseSeed)}`;

    if (usedEpisodeKeys.has(key)) {
      const disambiguator: string =
        working.windowStartMs !== undefined
          ? String(working.windowStartMs)
          : String(usedEpisodeKeys.size);
      key = `ep-${hashHex64(`${baseSeed}|${disambiguator}`)}`;
    }

    usedEpisodeKeys.add(key);
    return key;
  }

  private static buildUnifiedSummary(data: {
    totalCount: number;
    primarySummary: AIInsightCorrelatedFindingSummary;
    siblingSummaries: Array<AIInsightCorrelatedFindingSummary>;
    correlatedServices: Array<string>;
    truncatedSiblingCount: number;
    maxLength: number;
  }): string {
    const {
      totalCount,
      primarySummary,
      siblingSummaries,
      correlatedServices,
      truncatedSiblingCount,
      maxLength,
    } = data;

    const servicesPart: string =
      correlatedServices.length > 0
        ? ` across ${correlatedServices.join(", ")}`
        : "";

    if (totalCount <= 1) {
      return truncateText(
        `Standalone finding${servicesPart}: ${primarySummary.insightType} — ${primarySummary.title}.`,
        maxLength,
      );
    }

    const primaryService: string =
      primarySummary.serviceName || primarySummary.serviceId || "";

    const siblingDescriptions: Array<string> = siblingSummaries.map(
      (sibling: AIInsightCorrelatedFindingSummary): string => {
        const siblingService: string =
          sibling.serviceName || sibling.serviceId || "";
        const serviceNote: string =
          siblingService && siblingService !== primaryService
            ? ` on ${siblingService}`
            : "";

        return `${sibling.insightType}${serviceNote} (${sibling.title})`;
      },
    );

    const overflowNote: string =
      truncatedSiblingCount > 0 ? ` (+${truncatedSiblingCount} more)` : "";

    const raw: string = `Correlated episode (${totalCount} findings${servicesPart}): primary ${primarySummary.insightType} — ${primarySummary.title}; correlated with ${siblingDescriptions.join("; ")}${overflowNote}.`;

    return truncateText(raw, maxLength);
  }
}
