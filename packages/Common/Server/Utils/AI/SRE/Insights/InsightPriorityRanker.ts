import AIInsight from "../../../../../Models/DatabaseModels/AIInsight";
import CloudAccount from "../../../../../Models/DatabaseModels/CloudAccount";
import Monitor from "../../../../../Models/DatabaseModels/Monitor";
import RumApplication from "../../../../../Models/DatabaseModels/RumApplication";
import Service from "../../../../../Models/DatabaseModels/Service";
import ServiceLevelObjective from "../../../../../Models/DatabaseModels/ServiceLevelObjective";
import AnalyticsTableName from "../../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../../../Types/AnalyticsDatabase/TableColumnType";
import Includes from "../../../../../Types/BaseDatabase/Includes";
import {
  CloudAccountCostSummary,
  CloudCostAnomaly,
  fromCloudCostDay,
  getCloudAccountCostSummaryInCurrency,
  readCloudAccountCostSummary,
} from "../../../../../Types/Cloud/CloudCost";
import { CLOUD_COST_USD } from "../../../../../Types/Cloud/CloudCostBasis";
import OneUptimeDate from "../../../../../Types/Date";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import ServiceTier from "../../../../../Types/Service/ServiceTier";
import SloStatus, {
  SLO_UNMEASURED_STATUSES,
} from "../../../../../Types/ServiceLevelObjective/SloStatus";
import {
  ExceptionListStats,
  MAX_EXCEPTION_LIST_STATS_IDS,
} from "../../../../../Types/Telemetry/ExceptionListStats";
import ImpactPriorityScorer, {
  ImpactPriorityCostSignal,
  ImpactPriorityEntityKind,
  ImpactPriorityInput,
  ImpactPriorityResult,
  ImpactPriorityRumSignal,
  ImpactPrioritySignals,
  ImpactPrioritySloSignal,
  ImpactPriorityWeights,
} from "../../../../../Utils/AI/ImpactPriorityScorer";
import {
  DbJSONResponse,
  Results,
} from "../../../../Services/AnalyticsDatabaseService";
import CloudAccountService from "../../../../Services/CloudAccountService";
import MonitorService from "../../../../Services/MonitorService";
import RumApplicationService from "../../../../Services/RumApplicationService";
import RumProductAnalyticsSessionService from "../../../../Services/RumProductAnalyticsSessionService";
import ServiceLevelObjectiveService from "../../../../Services/ServiceLevelObjectiveService";
import ServiceService from "../../../../Services/ServiceService";
import QueryHelper from "../../../../Types/Database/QueryHelper";
import {
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
} from "../../../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../../../AnalyticsDatabase/Statement";
import logger from "../../../Logger";
import CaptureSpan from "../../../Telemetry/CaptureSpan";
import ExceptionListStatsReader from "../../../Telemetry/ExceptionListStatsReader";
import ConnectedServices, {
  ServiceBlastRadius,
} from "../../../Topology/ConnectedServices";
import { TelemetryAiRuleService } from "../../TelemetryAi/TelemetryAiRules";
import { InsightCandidate } from "./Types";

/*
 * SERVER IMPACT PRIORITY ENRICHER & RANKER FOR AI INSIGHTS.
 *
 * Gathers live business and user impact signals for a batch of insight
 * candidates (or persisted AIInsight rows) using bounded, batched,
 * tenant-scoped reads with fail-safe fallbacks:
 *
 *   1. Service tier (Service.serviceTier)
 *   2. SLO burn rate & remaining error budget (ServiceLevelObjective — both
 *      direct Request SLOs and Monitor SLOs attached to the service's monitors)
 *   3. Service Map blast radius (ConnectedServices.readBlastRadiusByServiceId)
 *   4. Unique affected users (ExceptionListStatsReader)
 *   5. RUM frustration & conversion drop (RumApplication + RumProductAnalyticsSessionV1)
 *   6. FinOps cloud cost anomalies (CloudAccount.costSummary)
 *
 * Every signal reader is isolated in try/catch and skipped completely when
 * no relevant IDs/names exist or the project does not use that pillar, so:
 *   - One unavailable dependency never fails the scan or routing sweep;
 *   - Projects without RUM, SLOs, Service Map, user tagging, or FinOps incur
 *     minimal queries and are NEVER penalized by ImpactPriorityScorer.
 */

export const MAX_SERVICES_ENRICHED: number = 200;
export const MAX_MONITORS_ENRICHED: number = 200;
export const MAX_SLOS_ENRICHED: number = 200;
export const MAX_RUM_APPS_ENRICHED: number = 200;
export const MAX_CLOUD_ACCOUNTS_ENRICHED: number = 100;

export const AFFECTED_USERS_LOOKBACK_HOURS: number = 24;
export const RUM_RECENT_WINDOW_HOURS: number = 24;
export const RUM_MIN_RECENT_SESSIONS_FOR_CONVERSION_DROP: number = 10;
export const RUM_MIN_BASELINE_SESSIONS_FOR_CONVERSION_DROP: number = 20;
export const COST_ANOMALY_LOOKBACK_DAYS: number = 14;

export interface RankedInsightCandidate {
  candidate: InsightCandidate;
  priority: ImpactPriorityResult;
  signals: ImpactPrioritySignals;
}

export interface RankedAIInsight {
  insight: AIInsight;
  priority: ImpactPriorityResult;
  signals: ImpactPrioritySignals;
}

export interface EnrichedProjectImpactSignals {
  serviceTierById: Map<string, ServiceTier>;
  serviceIdByName: Map<string, string>;
  serviceNameById: Map<string, string>;
  sloByServiceId: Map<string, ImpactPrioritySloSignal>;
  blastRadiusByServiceId: Map<string, ServiceBlastRadius>;
  affectedUsersByExceptionId: Map<string, number>;
  rumByServiceName: Map<string, ImpactPriorityRumSignal>;
  costByServiceName: Map<string, ImpactPriorityCostSignal>;
}

function normalizeId(value: ObjectID | string | null | undefined): string {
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

function readFiniteNumber(value: unknown): number | undefined {
  if (typeof value === "number" && Number.isFinite(value)) {
    return value;
  }

  if (typeof value === "string" && value.trim()) {
    const parsed: number = Number(value);
    return Number.isFinite(parsed) ? parsed : undefined;
  }

  return undefined;
}

function readNonNegativeCount(value: unknown): number {
  const parsed: number | undefined = readFiniteNumber(value);
  return parsed !== undefined && parsed > 0 ? Math.floor(parsed) : 0;
}

export default class InsightPriorityRanker {
  /*
   * Extract the normalized telemetry service ID from a candidate or insight.
   */
  public static getServiceId(item: {
    telemetryServiceId?: ObjectID | undefined;
    evidence?: InsightCandidate["evidence"] | undefined;
  }): string {
    return normalizeId(
      item.telemetryServiceId ||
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

  /*
   * Extract the normalized service name from a candidate or insight.
   */
  public static getServiceName(item: {
    serviceName?: string | undefined;
    evidence?: InsightCandidate["evidence"] | undefined;
  }): string {
    return normalizeName(
      item.serviceName ||
        item.evidence?.logSpike?.topServices?.[0]?.serviceName ||
        item.evidence?.llmBadAnswer?.serviceName ||
        item.evidence?.llmToolLoop?.serviceName ||
        item.evidence?.llmCostRegression?.serviceName,
    );
  }

  /*
   * Extract a deterministic tie-break occurrence count from candidate evidence.
   */
  public static getCandidateOccurrenceCount(
    candidate: InsightCandidate,
  ): number {
    const evidence: InsightCandidate["evidence"] = candidate.evidence;

    return (
      readNonNegativeCount(evidence?.exception?.recentOccurrenceCount) ||
      readNonNegativeCount(evidence?.exception?.totalOccurrenceCount) ||
      readNonNegativeCount(evidence?.logSpike?.recentErrorCount) ||
      readNonNegativeCount(evidence?.trace?.failedSpanCount) ||
      readNonNegativeCount(evidence?.trace?.spanCount) ||
      readNonNegativeCount(evidence?.log?.errorLogCount) ||
      readNonNegativeCount(evidence?.log?.patternCount) ||
      readNonNegativeCount(evidence?.exceptionStackTrace?.occurrenceCount) ||
      readNonNegativeCount(evidence?.deployRegression?.after?.errorSpanCount) ||
      readNonNegativeCount(evidence?.profile?.functionSampleCount) ||
      readNonNegativeCount(evidence?.llmBadAnswer?.recentBadAnswerCount) ||
      readNonNegativeCount(evidence?.llmToolLoop?.totalLoopToolCalls) ||
      readNonNegativeCount(evidence?.llmToolLoop?.affectedConversationCount) ||
      readNonNegativeCount(evidence?.llmCostRegression?.recentCallCount) ||
      readNonNegativeCount(
        evidence?.rumFrustration?.recentFrustrationEventCount,
      ) ||
      readNonNegativeCount(evidence?.rumWebVitals?.recentSampleCount) ||
      readNonNegativeCount(evidence?.productFunnel?.recentEnteredCount) ||
      0
    );
  }

  /*
   * Enrich, score, and rank scan candidates highest-impact first.
   * When attachEvidence !== false (default), returns shallow-cloned candidates
   * with evidence.impactPriority populated (never mutating caller inputs).
   */
  @CaptureSpan()
  public static async rankCandidates(data: {
    projectId: ObjectID;
    candidates: Array<InsightCandidate>;
    now: Date;
    weights?: Partial<ImpactPriorityWeights> | undefined;
    attachEvidence?: boolean | undefined;
  }): Promise<Array<RankedInsightCandidate>> {
    if (data.candidates.length === 0) {
      return [];
    }

    const serviceIds: Set<string> = new Set<string>();
    const serviceNames: Set<string> = new Set<string>();
    const exceptionIds: Set<string> = new Set<string>();

    for (const candidate of data.candidates) {
      const serviceId: string = this.getServiceId(candidate);
      const serviceName: string = this.getServiceName(candidate);
      const exceptionId: string = normalizeId(candidate.telemetryExceptionId);

      if (serviceId) {
        serviceIds.add(serviceId);
      }

      if (serviceName) {
        serviceNames.add(serviceName);
      }

      if (exceptionId) {
        exceptionIds.add(exceptionId);
      }
    }

    const enriched: EnrichedProjectImpactSignals =
      await this.readProjectSignals({
        projectId: data.projectId,
        serviceIds: Array.from(serviceIds),
        serviceNames: Array.from(serviceNames),
        exceptionIds: Array.from(exceptionIds),
        now: data.now,
      });

    const attachEvidence: boolean = data.attachEvidence !== false;

    const scored: Array<RankedInsightCandidate> = data.candidates.map(
      (candidate: InsightCandidate): RankedInsightCandidate => {
        const signals: ImpactPrioritySignals = this.buildSignalsForCandidate({
          candidate,
          enriched,
        });
        const input: ImpactPriorityInput = {
          entityKind: ImpactPriorityEntityKind.Insight,
          fingerprint: candidate.fingerprint,
          title: candidate.title,
          occurrenceCount: this.getCandidateOccurrenceCount(candidate),
          detectedAt: data.now,
          signals,
        };
        const priority: ImpactPriorityResult = ImpactPriorityScorer.score(
          input,
          data.weights ? { weights: data.weights } : undefined,
        );

        const enrichedCandidate: InsightCandidate = attachEvidence
          ? {
              ...candidate,
              evidence: {
                ...candidate.evidence,
                impactPriority: ImpactPriorityScorer.toEvidence({
                  result: priority,
                  signals,
                  scoredAt: data.now,
                }),
              },
            }
          : candidate;

        return {
          candidate: enrichedCandidate,
          priority,
          signals,
        };
      },
    );

    scored.sort(
      (a: RankedInsightCandidate, b: RankedInsightCandidate): number => {
        return ImpactPriorityScorer.compare(a.priority, b.priority);
      },
    );

    return scored;
  }

  /*
   * Convenience wrapper for InsightScanner: returns ranked InsightCandidate[]
   * with evidence.impactPriority attached. Never throws — falls back to the
   * input order on unexpected errors.
   */
  @CaptureSpan()
  public static async rankCandidatesForScan(data: {
    projectId: ObjectID;
    candidates: Array<InsightCandidate>;
    now: Date;
    weights?: Partial<ImpactPriorityWeights> | undefined;
  }): Promise<Array<InsightCandidate>> {
    try {
      const ranked: Array<RankedInsightCandidate> = await this.rankCandidates({
        ...data,
        attachEvidence: true,
      });

      return ranked.map((entry: RankedInsightCandidate): InsightCandidate => {
        return entry.candidate;
      });
    } catch (error) {
      logger.error(
        `AI Insights: priority ranking failed for project ${data.projectId.toString()} — falling back to detector order: ${error}`,
      );
      return data.candidates;
    }
  }

  /*
   * Enrich, score, and rank persisted AIInsight rows highest-impact first.
   * Reuses any signals already persisted in insight.evidence.impactPriority
   * and overlays live project signals (service tier, SLO burn, blast radius,
   * affected users, RUM, cost delta). Never mutates caller arrays.
   */
  @CaptureSpan()
  public static async rankInsights(data: {
    projectId: ObjectID;
    insights: Array<AIInsight>;
    now: Date;
    weights?: Partial<ImpactPriorityWeights> | undefined;
    preloadedServices?: Map<string, TelemetryAiRuleService> | undefined;
    enrichLiveSignals?: boolean | undefined;
  }): Promise<Array<RankedAIInsight>> {
    if (data.insights.length === 0) {
      return [];
    }

    const shouldEnrich: boolean = data.enrichLiveSignals !== false;
    let enriched: EnrichedProjectImpactSignals = this.emptySignals();

    if (shouldEnrich) {
      const serviceIds: Set<string> = new Set<string>();
      const serviceNames: Set<string> = new Set<string>();
      const exceptionIds: Set<string> = new Set<string>();

      for (const insight of data.insights) {
        const serviceId: string = this.getServiceId(insight);
        const serviceName: string = this.getServiceName(insight);
        const exceptionId: string = normalizeId(insight.telemetryExceptionId);

        if (serviceId) {
          serviceIds.add(serviceId);
        }

        if (serviceName) {
          serviceNames.add(serviceName);
        }

        if (exceptionId) {
          exceptionIds.add(exceptionId);
        }
      }

      enriched = await this.readProjectSignals({
        projectId: data.projectId,
        serviceIds: Array.from(serviceIds),
        serviceNames: Array.from(serviceNames),
        exceptionIds: Array.from(exceptionIds),
        now: data.now,
        preloadedServices: data.preloadedServices,
      });
    } else if (data.preloadedServices) {
      this.applyPreloadedServices(enriched, data.preloadedServices);
    }

    const scored: Array<RankedAIInsight> = data.insights.map(
      (insight: AIInsight): RankedAIInsight => {
        const signals: ImpactPrioritySignals = this.buildSignalsForInsight({
          insight,
          enriched,
        });
        const input: ImpactPriorityInput = {
          entityKind: ImpactPriorityEntityKind.Insight,
          id: insight.id?.toString(),
          fingerprint: insight.fingerprint,
          title: insight.title,
          occurrenceCount: insight.occurrenceCount,
          detectedAt: insight.lastSeenAt || insight.firstSeenAt,
          signals,
        };
        const priority: ImpactPriorityResult = ImpactPriorityScorer.score(
          input,
          data.weights ? { weights: data.weights } : undefined,
        );

        return {
          insight,
          priority,
          signals,
        };
      },
    );

    scored.sort((a: RankedAIInsight, b: RankedAIInsight): number => {
      return ImpactPriorityScorer.compare(a.priority, b.priority);
    });

    return scored;
  }

  /*
   * Convenience wrapper for TelemetryAiRouting and InsightScanner resweeps:
   * returns AIInsight[] ordered highest-impact first. Never throws.
   */
  @CaptureSpan()
  public static async rankInsightsForRouting(data: {
    projectId: ObjectID;
    insights: Array<AIInsight>;
    now: Date;
    weights?: Partial<ImpactPriorityWeights> | undefined;
    preloadedServices?: Map<string, TelemetryAiRuleService> | undefined;
  }): Promise<Array<AIInsight>> {
    if (data.insights.length <= 1) {
      return data.insights;
    }

    try {
      const ranked: Array<RankedAIInsight> = await this.rankInsights(data);

      return ranked.map((entry: RankedAIInsight): AIInsight => {
        return entry.insight;
      });
    } catch (error) {
      logger.error(
        `AI Insights: routing priority ranking failed for project ${data.projectId.toString()} — preserving input order: ${error}`,
      );
      return data.insights;
    }
  }

  /*
   * Gather all available project impact signals in bounded, parallel batches.
   * Every individual reader catches and logs its own errors so one failing
   * store never blocks the others.
   */
  @CaptureSpan()
  public static async readProjectSignals(data: {
    projectId: ObjectID;
    serviceIds: Array<string>;
    serviceNames: Array<string>;
    exceptionIds: Array<string>;
    now: Date;
    preloadedServices?: Map<string, TelemetryAiRuleService> | undefined;
  }): Promise<EnrichedProjectImpactSignals> {
    const signals: EnrichedProjectImpactSignals = this.emptySignals();

    if (data.preloadedServices) {
      this.applyPreloadedServices(signals, data.preloadedServices);
    }

    const requestedServiceIds: Array<string> = Array.from(
      new Set(data.serviceIds.map(normalizeId).filter(Boolean)),
    ).slice(0, MAX_SERVICES_ENRICHED);
    const requestedServiceNames: Array<string> = Array.from(
      new Set(data.serviceNames.map(normalizeName).filter(Boolean)),
    ).slice(0, MAX_SERVICES_ENRICHED);
    const requestedExceptionIds: Array<string> = Array.from(
      new Set(data.exceptionIds.map(normalizeId).filter(Boolean)),
    ).slice(0, MAX_EXCEPTION_LIST_STATS_IDS);

    if (
      requestedServiceIds.length === 0 &&
      requestedServiceNames.length === 0 &&
      requestedExceptionIds.length === 0
    ) {
      return signals;
    }

    // Step 1: Resolve services first so name-only findings gain their serviceId and vice versa.
    await this.readServiceMetadata({
      projectId: data.projectId,
      serviceIds: requestedServiceIds,
      serviceNames: requestedServiceNames,
      preloadedServices: data.preloadedServices,
      target: signals,
    });

    const allServiceIds: Array<string> = Array.from(
      new Set<string>([
        ...requestedServiceIds,
        ...Array.from(signals.serviceIdByName.values()),
      ]),
    ).slice(0, MAX_SERVICES_ENRICHED);

    const allServiceNames: Array<string> = Array.from(
      new Set<string>([
        ...requestedServiceNames,
        ...Array.from(signals.serviceNameById.values()),
      ]),
    ).slice(0, MAX_SERVICES_ENRICHED);

    // Step 2: Gather SLO, Service Map, Affected Users, RUM, and FinOps signals in parallel.
    const [
      sloByServiceId,
      blastRadiusByServiceId,
      affectedUsersByExceptionId,
      rumByServiceName,
      costByServiceName,
    ]: [
      Map<string, ImpactPrioritySloSignal>,
      Map<string, ServiceBlastRadius>,
      Map<string, number>,
      Map<string, ImpactPriorityRumSignal>,
      Map<string, ImpactPriorityCostSignal>,
    ] = await Promise.all([
      this.readSloSignalsByService({
        projectId: data.projectId,
        serviceIds: allServiceIds,
      }),
      this.readBlastRadiusByService({
        projectId: data.projectId,
        serviceIds: allServiceIds,
      }),
      this.readAffectedUsersByException({
        projectId: data.projectId,
        exceptionIds: requestedExceptionIds,
        now: data.now,
      }),
      this.readRumImpactByService({
        projectId: data.projectId,
        serviceNames: allServiceNames,
        now: data.now,
      }),
      this.readCostDeltaByService({
        projectId: data.projectId,
        serviceNames: allServiceNames,
        now: data.now,
      }),
    ]);

    signals.sloByServiceId = sloByServiceId;
    signals.blastRadiusByServiceId = blastRadiusByServiceId;
    signals.affectedUsersByExceptionId = affectedUsersByExceptionId;
    signals.rumByServiceName = rumByServiceName;
    signals.costByServiceName = costByServiceName;

    return signals;
  }

  private static emptySignals(): EnrichedProjectImpactSignals {
    return {
      serviceTierById: new Map<string, ServiceTier>(),
      serviceIdByName: new Map<string, string>(),
      serviceNameById: new Map<string, string>(),
      sloByServiceId: new Map<string, ImpactPrioritySloSignal>(),
      blastRadiusByServiceId: new Map<string, ServiceBlastRadius>(),
      affectedUsersByExceptionId: new Map<string, number>(),
      rumByServiceName: new Map<string, ImpactPriorityRumSignal>(),
      costByServiceName: new Map<string, ImpactPriorityCostSignal>(),
    };
  }

  private static applyPreloadedServices(
    target: EnrichedProjectImpactSignals,
    preloaded: Map<string, TelemetryAiRuleService>,
  ): void {
    for (const [rawId, service] of preloaded) {
      const id: string = normalizeId(rawId || service.id);

      if (!id) {
        continue;
      }

      const name: string = normalizeName(service.name);

      if (name) {
        target.serviceNameById.set(id, name);
        target.serviceIdByName.set(name, id);
      }

      if (service.serviceTier) {
        target.serviceTierById.set(id, service.serviceTier);
      }
    }
  }

  private static buildSignalsForCandidate(data: {
    candidate: InsightCandidate;
    enriched: EnrichedProjectImpactSignals;
  }): ImpactPrioritySignals {
    const { candidate, enriched } = data;
    const rawServiceId: string = this.getServiceId(candidate);
    const rawServiceName: string = this.getServiceName(candidate);
    const serviceId: string =
      rawServiceId || enriched.serviceIdByName.get(rawServiceName) || "";
    const serviceName: string =
      rawServiceName || enriched.serviceNameById.get(serviceId) || "";
    const exceptionId: string = normalizeId(candidate.telemetryExceptionId);

    const signals: ImpactPrioritySignals = {
      severity: candidate.severity,
    };

    if (exceptionId && enriched.affectedUsersByExceptionId.has(exceptionId)) {
      signals.affectedUsers =
        enriched.affectedUsersByExceptionId.get(exceptionId);
    }

    if (serviceId) {
      const tier: ServiceTier | undefined =
        enriched.serviceTierById.get(serviceId);
      const slo: ImpactPrioritySloSignal | undefined =
        enriched.sloByServiceId.get(serviceId);
      const blastRadius: ServiceBlastRadius | undefined =
        enriched.blastRadiusByServiceId.get(serviceId);

      if (tier) {
        signals.serviceTier = tier;
      }

      if (slo) {
        signals.slo = slo;
      }

      if (blastRadius) {
        signals.blastRadius = blastRadius;
      }
    }

    if (serviceName) {
      const rum: ImpactPriorityRumSignal | undefined =
        enriched.rumByServiceName.get(serviceName);
      const cost: ImpactPriorityCostSignal | undefined =
        enriched.costByServiceName.get(serviceName);

      if (rum) {
        signals.rum = rum;
      }

      if (cost) {
        signals.costDelta = cost;
      }
    }

    if (
      !signals.costDelta &&
      candidate.evidence?.llmCostRegression &&
      ((candidate.evidence.llmCostRegression.estimatedDailyCostIncreaseUsd ??
        0) > 0 ||
        (candidate.evidence.llmCostRegression.costIncreasePercent ?? 0) > 0)
    ) {
      signals.costDelta = {
        dailyCostIncreaseUsd:
          candidate.evidence.llmCostRegression.estimatedDailyCostIncreaseUsd,
        costIncreasePercent:
          candidate.evidence.llmCostRegression.costIncreasePercent,
      };
    }

    if (!signals.rum) {
      const directRum: ImpactPriorityRumSignal | undefined =
        this.extractDirectRumSignalFromEvidence(candidate.evidence);
      if (directRum) {
        signals.rum = directRum;
      }
    }

    return signals;
  }

  private static extractDirectRumSignalFromEvidence(
    evidence: InsightCandidate["evidence"] | undefined,
  ): ImpactPriorityRumSignal | undefined {
    if (
      evidence?.rumFrustration &&
      evidence.rumFrustration.recentSessionCount > 0
    ) {
      const frustratedRatePercent: number =
        (evidence.rumFrustration.recentFrustratedSessionCount /
          evidence.rumFrustration.recentSessionCount) *
        100;
      return {
        frustratedSessionRatePercent: frustratedRatePercent,
      };
    }

    if (
      evidence?.productFunnel &&
      evidence.productFunnel.percentagePointDrop > 0
    ) {
      return {
        conversionDropPercent: evidence.productFunnel.percentagePointDrop,
      };
    }

    return undefined;
  }

  private static buildSignalsForInsight(data: {
    insight: AIInsight;
    enriched: EnrichedProjectImpactSignals;
  }): ImpactPrioritySignals {
    const { insight, enriched } = data;
    const base: ImpactPrioritySignals =
      ImpactPriorityScorer.extractSignalsFromInsight(insight);

    const rawServiceId: string = this.getServiceId(insight);
    const rawServiceName: string = this.getServiceName(insight);
    const serviceId: string =
      rawServiceId || enriched.serviceIdByName.get(rawServiceName) || "";
    const serviceName: string =
      rawServiceName || enriched.serviceNameById.get(serviceId) || "";
    const exceptionId: string = normalizeId(insight.telemetryExceptionId);

    if (exceptionId && enriched.affectedUsersByExceptionId.has(exceptionId)) {
      base.affectedUsers = enriched.affectedUsersByExceptionId.get(exceptionId);
    }

    if (serviceId) {
      const tier: ServiceTier | undefined =
        enriched.serviceTierById.get(serviceId);
      const slo: ImpactPrioritySloSignal | undefined =
        enriched.sloByServiceId.get(serviceId);
      const blastRadius: ServiceBlastRadius | undefined =
        enriched.blastRadiusByServiceId.get(serviceId);

      if (tier) {
        base.serviceTier = tier;
      }

      if (slo) {
        base.slo = slo;
      }

      if (blastRadius) {
        base.blastRadius = blastRadius;
      }
    }

    if (serviceName) {
      const rum: ImpactPriorityRumSignal | undefined =
        enriched.rumByServiceName.get(serviceName);
      const cost: ImpactPriorityCostSignal | undefined =
        enriched.costByServiceName.get(serviceName);

      if (rum) {
        base.rum = rum;
      }

      if (cost) {
        base.costDelta = cost;
      }
    }

    return base;
  }

  private static async readServiceMetadata(data: {
    projectId: ObjectID;
    serviceIds: Array<string>;
    serviceNames: Array<string>;
    preloadedServices?: Map<string, TelemetryAiRuleService> | undefined;
    target: EnrichedProjectImpactSignals;
  }): Promise<void> {
    const missingIds: Array<string> = data.serviceIds.filter(
      (id: string): boolean => {
        return !data.preloadedServices?.has(id);
      },
    );
    const missingNames: Array<string> = data.serviceNames.filter(
      (name: string): boolean => {
        return !data.target.serviceIdByName.has(name);
      },
    );

    if (missingIds.length === 0 && missingNames.length === 0) {
      return;
    }

    try {
      const queries: Array<Promise<Array<Service>>> = [];

      if (missingIds.length > 0) {
        queries.push(
          ServiceService.findBy({
            query: {
              projectId: data.projectId,
              _id: QueryHelper.any(
                missingIds.map((id: string): ObjectID => {
                  return new ObjectID(id);
                }),
              ),
            },
            select: { _id: true, name: true, serviceTier: true },
            limit: MAX_SERVICES_ENRICHED,
            skip: 0,
            props: { isRoot: true },
          }),
        );
      }

      if (missingNames.length > 0) {
        queries.push(
          ServiceService.findBy({
            query: {
              projectId: data.projectId,
            },
            select: { _id: true, name: true, serviceTier: true },
            limit: MAX_SERVICES_ENRICHED,
            skip: 0,
            props: { isRoot: true },
          }),
        );
      }

      const batches: Array<Array<Service>> = await Promise.all(queries);

      for (const rows of batches) {
        for (const row of rows) {
          const id: string = normalizeId(row.id || row._id);

          if (!id) {
            continue;
          }

          const name: string = normalizeName(row.name);

          if (name) {
            data.target.serviceNameById.set(id, name);
            data.target.serviceIdByName.set(name, id);
          }

          if (row.serviceTier) {
            data.target.serviceTierById.set(id, row.serviceTier);
          }
        }
      }
    } catch (error) {
      logger.debug(
        `AI Insights: could not read Service metadata for impact priority in project ${data.projectId.toString()}: ${error}`,
      );
    }
  }

  private static async readSloSignalsByService(data: {
    projectId: ObjectID;
    serviceIds: Array<string>;
  }): Promise<Map<string, ImpactPrioritySloSignal>> {
    const result: Map<string, ImpactPrioritySloSignal> = new Map<
      string,
      ImpactPrioritySloSignal
    >();

    if (data.serviceIds.length === 0) {
      return result;
    }

    const serviceObjectIds: Array<ObjectID> = data.serviceIds.map(
      (id: string): ObjectID => {
        return new ObjectID(id);
      },
    );
    const requestedSet: Set<string> = new Set<string>(data.serviceIds);

    try {
      const [directSlos, monitors]: [
        Array<ServiceLevelObjective>,
        Array<Monitor>,
      ] = await Promise.all([
        ServiceLevelObjectiveService.findBy({
          query: {
            projectId: data.projectId,
            isEnabled: true,
            isArchived: false,
            services: QueryHelper.inRelationArray(serviceObjectIds),
          } as never,
          select: {
            _id: true,
            currentBurnRate: true,
            errorBudgetRemainingPercentage: true,
            sloStatus: true,
            services: { _id: true },
          } as never,
          limit: MAX_SLOS_ENRICHED,
          skip: 0,
          props: { isRoot: true },
        }),
        MonitorService.findBy({
          query: {
            projectId: data.projectId,
            services: QueryHelper.inRelationArray(serviceObjectIds),
          } as never,
          select: {
            _id: true,
            services: { _id: true },
          } as never,
          limit: MAX_MONITORS_ENRICHED,
          skip: 0,
          props: { isRoot: true },
        }),
      ]);

      const serviceIdsByMonitorId: Map<string, Set<string>> = new Map<
        string,
        Set<string>
      >();
      const monitorIds: Array<ObjectID> = [];

      for (const monitor of monitors) {
        const monitorId: string = normalizeId(monitor.id || monitor._id);

        if (!monitorId) {
          continue;
        }

        const matchedServices: Set<string> = new Set<string>();

        for (const service of monitor.services || []) {
          const serviceId: string = normalizeId(service.id || service._id);

          if (serviceId && requestedSet.has(serviceId)) {
            matchedServices.add(serviceId);
          }
        }

        if (matchedServices.size > 0) {
          serviceIdsByMonitorId.set(monitorId, matchedServices);
          monitorIds.push(new ObjectID(monitorId));
        }
      }

      const monitorSlos: Array<ServiceLevelObjective> =
        monitorIds.length > 0
          ? await ServiceLevelObjectiveService.findBy({
              query: {
                projectId: data.projectId,
                isEnabled: true,
                isArchived: false,
                monitors: QueryHelper.inRelationArray(monitorIds),
              } as never,
              select: {
                _id: true,
                currentBurnRate: true,
                errorBudgetRemainingPercentage: true,
                sloStatus: true,
                monitors: { _id: true },
              } as never,
              limit: MAX_SLOS_ENRICHED,
              skip: 0,
              props: { isRoot: true },
            })
          : [];

      interface SloAccumulator {
        seenSloIds: Set<string>;
        maxBurnRate?: number | undefined;
        minRemaining?: number | undefined;
        affectedCount: number;
        isBudgetExhausted: boolean;
        isAtRisk: boolean;
      }

      const accumulators: Map<string, SloAccumulator> = new Map<
        string,
        SloAccumulator
      >();

      const recordSloForService: (
        serviceId: string,
        slo: ServiceLevelObjective,
      ) => void = (serviceId: string, slo: ServiceLevelObjective): void => {
        if (
          slo.sloStatus &&
          SLO_UNMEASURED_STATUSES.includes(slo.sloStatus as SloStatus)
        ) {
          return;
        }

        const burnRate: number | undefined = readFiniteNumber(
          slo.currentBurnRate,
        );
        const remaining: number | undefined = readFiniteNumber(
          slo.errorBudgetRemainingPercentage,
        );
        const isExhausted: boolean =
          slo.sloStatus === SloStatus.BudgetExhausted;
        const isAtRisk: boolean = slo.sloStatus === SloStatus.AtRisk;
        const isHealthy: boolean = slo.sloStatus === SloStatus.Healthy;

        if (
          burnRate === undefined &&
          remaining === undefined &&
          !isExhausted &&
          !isAtRisk &&
          !isHealthy
        ) {
          return;
        }

        const sloId: string = normalizeId(slo.id || slo._id);
        let acc: SloAccumulator | undefined = accumulators.get(serviceId);

        if (!acc) {
          acc = {
            seenSloIds: new Set<string>(),
            affectedCount: 0,
            isBudgetExhausted: false,
            isAtRisk: false,
          };
          accumulators.set(serviceId, acc);
        }

        if (sloId) {
          if (acc.seenSloIds.has(sloId)) {
            return;
          }
          acc.seenSloIds.add(sloId);
        }

        if (burnRate !== undefined) {
          const safeBurn: number = Math.max(0, burnRate);
          acc.maxBurnRate =
            acc.maxBurnRate === undefined
              ? safeBurn
              : Math.max(acc.maxBurnRate, safeBurn);
        }

        if (remaining !== undefined) {
          const safeRemaining: number = Math.min(100, Math.max(0, remaining));
          acc.minRemaining =
            acc.minRemaining === undefined
              ? safeRemaining
              : Math.min(acc.minRemaining, safeRemaining);
        }

        if (isExhausted) {
          acc.isBudgetExhausted = true;
        }

        if (isAtRisk) {
          acc.isAtRisk = true;
        }

        if (
          isExhausted ||
          isAtRisk ||
          (burnRate !== undefined && burnRate > 1)
        ) {
          acc.affectedCount++;
        }
      };

      for (const slo of directSlos) {
        for (const service of slo.services || []) {
          const serviceId: string = normalizeId(service.id || service._id);

          if (serviceId && requestedSet.has(serviceId)) {
            recordSloForService(serviceId, slo);
          }
        }
      }

      for (const slo of monitorSlos) {
        for (const monitor of slo.monitors || []) {
          const monitorId: string = normalizeId(monitor.id || monitor._id);
          const linkedServices: Set<string> | undefined =
            serviceIdsByMonitorId.get(monitorId);

          if (!linkedServices) {
            continue;
          }

          for (const serviceId of linkedServices) {
            recordSloForService(serviceId, slo);
          }
        }
      }

      for (const [serviceId, acc] of accumulators) {
        result.set(serviceId, {
          ...(acc.maxBurnRate !== undefined
            ? { maxBurnRate: acc.maxBurnRate }
            : {}),
          ...(acc.minRemaining !== undefined
            ? { minErrorBudgetRemainingPercent: acc.minRemaining }
            : {}),
          affectedSloCount: acc.affectedCount,
          isBudgetExhausted: acc.isBudgetExhausted,
          isAtRisk: acc.isAtRisk,
        });
      }
    } catch (error) {
      logger.debug(
        `AI Insights: could not read SLO signals for impact priority in project ${data.projectId.toString()}: ${error}`,
      );
    }

    return result;
  }

  private static async readBlastRadiusByService(data: {
    projectId: ObjectID;
    serviceIds: Array<string>;
  }): Promise<Map<string, ServiceBlastRadius>> {
    if (data.serviceIds.length === 0) {
      return new Map<string, ServiceBlastRadius>();
    }

    try {
      return await ConnectedServices.readBlastRadiusByServiceId({
        projectId: data.projectId,
        serviceIds: data.serviceIds,
      });
    } catch (error) {
      logger.debug(
        `AI Insights: could not read Service Map blast radius for impact priority in project ${data.projectId.toString()}: ${error}`,
      );
      return new Map<string, ServiceBlastRadius>();
    }
  }

  private static async readAffectedUsersByException(data: {
    projectId: ObjectID;
    exceptionIds: Array<string>;
    now: Date;
  }): Promise<Map<string, number>> {
    const result: Map<string, number> = new Map<string, number>();

    if (data.exceptionIds.length === 0) {
      return result;
    }

    try {
      const stats: ExceptionListStats = await ExceptionListStatsReader.read({
        telemetryExceptionIds: data.exceptionIds
          .slice(0, MAX_EXCEPTION_LIST_STATS_IDS)
          .map((id: string): ObjectID => {
            return new ObjectID(id);
          }),
        startTime: OneUptimeDate.addRemoveHours(
          data.now,
          -1 * AFFECTED_USERS_LOOKBACK_HOURS,
        ),
        endTime: data.now,
        props: {
          isRoot: true,
          tenantId: data.projectId,
        },
      });

      let hasAnyPositiveUserCount: boolean = false;
      const counts: Map<string, number> = new Map<string, number>();

      for (const item of stats.items) {
        if (item.affectedUsers === null) {
          continue;
        }

        const totalUsers: number = Math.max(
          0,
          Math.floor(item.affectedUsers) + Math.floor(item.hiddenUsers || 0),
        );
        const key: string = normalizeId(item.telemetryExceptionId);

        if (!key) {
          continue;
        }

        counts.set(key, totalUsers);

        if (totalUsers > 0) {
          hasAnyPositiveUserCount = true;
        }
      }

      /*
       * Missing-signal neutrality: if none of the project's exceptions carry a
       * userId, omit affectedUsers rather than treating every exception as 0
       * users so projects without user-ID tagging are never penalized.
       */
      if (!hasAnyPositiveUserCount) {
        return result;
      }

      return counts;
    } catch (error) {
      logger.debug(
        `AI Insights: could not read affected users for impact priority in project ${data.projectId.toString()}: ${error}`,
      );
      return result;
    }
  }

  private static async readRumImpactByService(data: {
    projectId: ObjectID;
    serviceNames: Array<string>;
    now: Date;
  }): Promise<Map<string, ImpactPriorityRumSignal>> {
    const result: Map<string, ImpactPriorityRumSignal> = new Map<
      string,
      ImpactPriorityRumSignal
    >();

    if (data.serviceNames.length === 0) {
      return result;
    }

    const wantedNames: Set<string> = new Set<string>(data.serviceNames);

    try {
      const apps: Array<RumApplication> = await RumApplicationService.findBy({
        query: {
          projectId: data.projectId,
        },
        select: {
          _id: true,
          name: true,
          appIdentifier: true,
        },
        limit: MAX_RUM_APPS_ENRICHED,
        skip: 0,
        props: { isRoot: true },
      });

      const serviceNamesByAppId: Map<string, Set<string>> = new Map<
        string,
        Set<string>
      >();
      const matchedAppIds: Array<ObjectID> = [];

      for (const app of apps) {
        const appId: string = normalizeId(app.id || app._id);

        if (!appId) {
          continue;
        }

        const candidates: Array<string> = [
          normalizeName(app.appIdentifier),
          normalizeName(app.name),
        ].filter(Boolean);

        const matched: Array<string> = candidates.filter(
          (name: string): boolean => {
            return wantedNames.has(name);
          },
        );

        if (matched.length === 0) {
          continue;
        }

        serviceNamesByAppId.set(appId, new Set<string>(matched));
        matchedAppIds.push(new ObjectID(appId));
      }

      if (matchedAppIds.length === 0) {
        return result;
      }

      const recentStart: Date = OneUptimeDate.addRemoveHours(
        data.now,
        -1 * RUM_RECENT_WINDOW_HOURS,
      );
      const baselineStart: Date = OneUptimeDate.addRemoveHours(
        recentStart,
        -1 * RUM_RECENT_WINDOW_HOURS,
      );

      const statement: Statement = SQL`SELECT rumApplicationId AS rumApplicationId, countIf(sessionStart >= ${{
        type: TableColumnType.DateTime64,
        value: recentStart,
      }}) AS recentSessions, countIf(sessionStart >= ${{
        type: TableColumnType.DateTime64,
        value: recentStart,
      }} AND frustrationCount > 0) AS recentFrustratedSessions, countIf(sessionStart >= ${{
        type: TableColumnType.DateTime64,
        value: recentStart,
      }} AND errorCount > 0) AS recentErrorSessions, countIf(sessionStart >= ${{
        type: TableColumnType.DateTime64,
        value: recentStart,
      }} AND pageCount > 1) AS recentEngagedSessions, sumIf(frustrationCount, sessionStart >= ${{
        type: TableColumnType.DateTime64,
        value: recentStart,
      }}) AS recentFrustrationSum, countIf(sessionStart < ${{
        type: TableColumnType.DateTime64,
        value: recentStart,
      }}) AS baselineSessions, countIf(sessionStart < ${{
        type: TableColumnType.DateTime64,
        value: recentStart,
      }} AND pageCount > 1) AS baselineEngagedSessions FROM (SELECT rumApplicationId, sessionId, startTime AS sessionStart, max(frustrationCount) AS frustrationCount, max(errorCount) AS errorCount, max(pageCount) AS pageCount FROM ${AnalyticsTableName.RumProductAnalyticsSession} WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND rumApplicationId IN (${{
        type: TableColumnType.ObjectID,
        value: new Includes(matchedAppIds),
      }}) AND startTime >= ${{
        type: TableColumnType.DateTime64,
        value: baselineStart,
      }} AND startTime <= ${{
        type: TableColumnType.DateTime64,
        value: data.now,
      }} GROUP BY rumApplicationId, sessionId, startTime) GROUP BY rumApplicationId`;

      statement.append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));

      const queryResult: Results =
        await RumProductAnalyticsSessionService.executeQuery(statement);
      const response: DbJSONResponse = await queryResult.json<JSONObject>();

      for (const row of (response.data || []) as Array<JSONObject>) {
        const appId: string = normalizeId(row["rumApplicationId"] as string);
        const mappedServices: Set<string> | undefined =
          serviceNamesByAppId.get(appId);

        if (!mappedServices) {
          continue;
        }

        const recentSessions: number = readNonNegativeCount(
          row["recentSessions"],
        );

        if (recentSessions === 0) {
          continue;
        }

        const recentFrustratedSessions: number = readNonNegativeCount(
          row["recentFrustratedSessions"],
        );
        const recentErrorSessions: number = readNonNegativeCount(
          row["recentErrorSessions"],
        );
        const recentEngagedSessions: number = readNonNegativeCount(
          row["recentEngagedSessions"],
        );
        const recentFrustrationSum: number = readNonNegativeCount(
          row["recentFrustrationSum"],
        );
        const baselineSessions: number = readNonNegativeCount(
          row["baselineSessions"],
        );
        const baselineEngagedSessions: number = readNonNegativeCount(
          row["baselineEngagedSessions"],
        );

        let conversionDropPercent: number | undefined = undefined;

        if (
          baselineSessions >= RUM_MIN_BASELINE_SESSIONS_FOR_CONVERSION_DROP &&
          recentSessions >= RUM_MIN_RECENT_SESSIONS_FOR_CONVERSION_DROP &&
          baselineEngagedSessions > 0
        ) {
          const baselineRate: number =
            baselineEngagedSessions / baselineSessions;
          const recentRate: number = recentEngagedSessions / recentSessions;

          if (baselineRate > recentRate) {
            conversionDropPercent =
              ((baselineRate - recentRate) / baselineRate) * 100;
          }
        }

        const rumSignal: ImpactPriorityRumSignal = {
          frustratedSessionRatePercent:
            (recentFrustratedSessions / recentSessions) * 100,
          errorSessionRatePercent: (recentErrorSessions / recentSessions) * 100,
          frustrationCount: recentFrustrationSum,
          ...(conversionDropPercent !== undefined
            ? { conversionDropPercent }
            : {}),
        };

        for (const serviceName of mappedServices) {
          result.set(serviceName, rumSignal);
        }
      }
    } catch (error) {
      logger.debug(
        `AI Insights: could not read RUM impact signals for project ${data.projectId.toString()}: ${error}`,
      );
    }

    return result;
  }

  private static async readCostDeltaByService(data: {
    projectId: ObjectID;
    serviceNames: Array<string>;
    now: Date;
  }): Promise<Map<string, ImpactPriorityCostSignal>> {
    const result: Map<string, ImpactPriorityCostSignal> = new Map<
      string,
      ImpactPriorityCostSignal
    >();

    if (data.serviceNames.length === 0) {
      return result;
    }

    const wantedNames: Set<string> = new Set<string>(data.serviceNames);
    const oldestAllowedMs: number = OneUptimeDate.addRemoveDurationInDays(
      data.now,
      -1 * COST_ANOMALY_LOOKBACK_DAYS,
    ).getTime();

    try {
      const accounts: Array<CloudAccount> = await CloudAccountService.findBy({
        query: {
          projectId: data.projectId,
        },
        select: {
          _id: true,
          costSummary: true,
        },
        limit: MAX_CLOUD_ACCOUNTS_ENRICHED,
        skip: 0,
        props: { isRoot: true },
      });

      for (const account of accounts) {
        const parsed: CloudAccountCostSummary | null =
          readCloudAccountCostSummary(account.costSummary);

        if (!parsed) {
          continue;
        }

        const usdSummary: CloudAccountCostSummary | null =
          getCloudAccountCostSummaryInCurrency(parsed, CLOUD_COST_USD);
        const hasUsdFigures: boolean = usdSummary !== null;
        const anomalies: Array<CloudCostAnomaly> =
          usdSummary?.anomalies || parsed.anomalies || [];

        for (const anomaly of anomalies) {
          const serviceKey: string = normalizeName(anomaly.service);

          if (!serviceKey || !wantedNames.has(serviceKey)) {
            continue;
          }

          const anomalyDate: Date = fromCloudCostDay(anomaly.day);

          if (
            Number.isNaN(anomalyDate.getTime()) ||
            anomalyDate.getTime() < oldestAllowedMs
          ) {
            continue;
          }

          const delta: number = anomaly.amount - anomaly.usual;

          if (!Number.isFinite(delta) || delta <= 0) {
            continue;
          }

          const dailyUsdDelta: number | undefined = hasUsdFigures
            ? delta
            : undefined;
          const pct: number | undefined =
            anomaly.usual > 0 ? (delta / anomaly.usual) * 100 : undefined;

          if (dailyUsdDelta === undefined && pct === undefined) {
            continue;
          }

          const existing: ImpactPriorityCostSignal | undefined =
            result.get(serviceKey);

          const nextDailyUsd: number | undefined =
            dailyUsdDelta !== undefined ||
            existing?.dailyCostIncreaseUsd !== undefined
              ? Math.max(
                  dailyUsdDelta ?? 0,
                  existing?.dailyCostIncreaseUsd ?? 0,
                )
              : undefined;
          const nextPct: number | undefined =
            pct !== undefined || existing?.costIncreasePercent !== undefined
              ? Math.max(pct ?? 0, existing?.costIncreasePercent ?? 0)
              : undefined;

          result.set(serviceKey, {
            ...(nextDailyUsd !== undefined
              ? { dailyCostIncreaseUsd: nextDailyUsd }
              : {}),
            ...(nextPct !== undefined ? { costIncreasePercent: nextPct } : {}),
          });
        }
      }
    } catch (error) {
      logger.debug(
        `AI Insights: could not read FinOps cost delta signals for project ${data.projectId.toString()}: ${error}`,
      );
    }

    return result;
  }
}
