import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import AIInsight from "../../../../../Models/DatabaseModels/AIInsight";
import CloudAccount from "../../../../../Models/DatabaseModels/CloudAccount";
import InventoryItem from "../../../../../Models/DatabaseModels/InventoryItem";
import InventoryItemRelationship from "../../../../../Models/DatabaseModels/InventoryItemRelationship";
import Monitor from "../../../../../Models/DatabaseModels/Monitor";
import Project from "../../../../../Models/DatabaseModels/Project";
import RumApplication from "../../../../../Models/DatabaseModels/RumApplication";
import Service from "../../../../../Models/DatabaseModels/Service";
import ServiceLevelObjective from "../../../../../Models/DatabaseModels/ServiceLevelObjective";
import { AIInsightHighlights } from "../../../../../Types/AI/AIInsightHighlights";
import AIInsightSeverity from "../../../../../Types/AI/AIInsightSeverity";
import AIInsightStatus from "../../../../../Types/AI/AIInsightStatus";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import { TelemetryAiLane } from "../../../../../Types/AI/TelemetryAi";
import { CloudCostState } from "../../../../../Types/Cloud/CloudCost";
import ObjectID from "../../../../../Types/ObjectID";
import ServiceTier from "../../../../../Types/Service/ServiceTier";
import SloStatus from "../../../../../Types/ServiceLevelObjective/SloStatus";
import EntityRelationshipType from "../../../../../Types/Telemetry/EntityRelationshipType";
import {
  ImpactPriorityBand,
  ImpactPriorityEntityKind,
  ImpactPriorityInput,
  RankedImpactItem,
} from "../../../../../Utils/AI/ImpactPriorityScorer";
import AIInsightService from "../../../../../Server/Services/AIInsightService";
import CloudAccountService from "../../../../../Server/Services/CloudAccountService";
import InventoryItemRelationshipService from "../../../../../Server/Services/InventoryItemRelationshipService";
import InventoryItemService from "../../../../../Server/Services/InventoryItemService";
import MonitorService from "../../../../../Server/Services/MonitorService";
import RumApplicationService from "../../../../../Server/Services/RumApplicationService";
import RumProductAnalyticsSessionService from "../../../../../Server/Services/RumProductAnalyticsSessionService";
import ServiceLevelObjectiveService from "../../../../../Server/Services/ServiceLevelObjectiveService";
import ServiceService from "../../../../../Server/Services/ServiceService";
import CreateBy from "../../../../../Server/Types/Database/CreateBy";
import FixRunBudget, {
  FixRunBudgetAllocation,
  FixRunBudgetDecision,
} from "../../../../../Server/Utils/AI/CodeFix/FixRunBudget";
import InsightDetectors from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/Index";
import InsightFixRouting from "../../../../../Server/Utils/AI/SRE/Insights/FixRouting";
import InsightHighlightsBuilder, {
  InsightHighlightsRow,
} from "../../../../../Server/Utils/AI/SRE/Insights/InsightHighlightsBuilder";
import InsightPriorityRanker, {
  RankedInsightCandidate,
} from "../../../../../Server/Utils/AI/SRE/Insights/InsightPriorityRanker";
import InsightScanner from "../../../../../Server/Utils/AI/SRE/Insights/InsightScanner";
import InsightStore, {
  MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN,
} from "../../../../../Server/Utils/AI/SRE/Insights/InsightStore";
import InsightTriage from "../../../../../Server/Utils/AI/SRE/Insights/Triage";
import {
  InsightCandidate,
  InsightDetector,
  InsightScanContext,
} from "../../../../../Server/Utils/AI/SRE/Insights/Types";
import ProfileInsightFix, {
  ProfileInsightFixSkip,
} from "../../../../../Server/Utils/AI/TelemetryAi/ProfileInsightFix";
import TelemetryAiRouting, {
  TelemetryAiSweepResult,
} from "../../../../../Server/Utils/AI/TelemetryAi/TelemetryAiRouting";
import TelemetryAiRules, {
  TelemetryAiRuleService,
} from "../../../../../Server/Utils/AI/TelemetryAi/TelemetryAiRules";
import ExceptionListStatsReader from "../../../../../Server/Utils/Telemetry/ExceptionListStatsReader";
import ConnectedServices, {
  ServiceBlastRadius,
} from "../../../../../Server/Utils/Topology/ConnectedServices";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const NOW: Date = new Date("2026-12-07T14:00:00.000Z");

const CHECKOUT_SERVICE_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222201",
);
const WORKER_SERVICE_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222202",
);
const BILLING_SERVICE_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222203",
);

const CHECKOUT_EXC_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333301",
);
const WORKER_EXC_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333302",
);

function makeCandidate(
  overrides: Partial<InsightCandidate> = {},
): InsightCandidate {
  return {
    insightType: AIInsightType.NewException,
    fingerprint: "new-exception:default",
    title: "New exception",
    detailMarkdown: "Detail",
    severity: AIInsightSeverity.Medium,
    evidence: { exception: { recentOccurrenceCount: 10 } },
    ...overrides,
  };
}

function mockEmptyEnrichment(): void {
  jest.spyOn(ServiceService, "findBy").mockResolvedValue([]);
  jest.spyOn(ServiceLevelObjectiveService, "findBy").mockResolvedValue([]);
  jest.spyOn(MonitorService, "findBy").mockResolvedValue([]);
  jest
    .spyOn(ConnectedServices, "readBlastRadiusByServiceId")
    .mockResolvedValue(new Map());
  jest.spyOn(ExceptionListStatsReader, "read").mockResolvedValue({
    items: [],
    bucketSizeInSeconds: 3600,
    startTime: NOW.toISOString(),
    endTime: NOW.toISOString(),
  });
  jest.spyOn(RumApplicationService, "findBy").mockResolvedValue([]);
  jest.spyOn(CloudAccountService, "findBy").mockResolvedValue([]);
}

describe("InsightPriorityRanker.rankCandidates — multi-signal enrichment", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("combines ServiceTier, direct + monitor SLO burn, Service Map blast radius, affected + hidden users, RUM frustration/conversion drop, and FinOps cost delta", async () => {
    const checkoutSvc: Service = new Service();
    checkoutSvc.id = CHECKOUT_SERVICE_ID;
    checkoutSvc.name = "checkout";
    checkoutSvc.serviceTier = ServiceTier.Tier1;

    const workerSvc: Service = new Service();
    workerSvc.id = WORKER_SERVICE_ID;
    workerSvc.name = "internal-worker";
    workerSvc.serviceTier = ServiceTier.Tier4;

    const serviceFindBy: SpyInstance<typeof ServiceService.findBy> = jest
      .spyOn(ServiceService, "findBy")
      .mockResolvedValue([checkoutSvc, workerSvc]);

    const directSlo: ServiceLevelObjective = new ServiceLevelObjective();
    directSlo.id = ObjectID.generate();
    directSlo.currentBurnRate = 12;
    directSlo.errorBudgetRemainingPercentage = 10;
    directSlo.sloStatus = SloStatus.AtRisk;
    directSlo.services = [checkoutSvc];

    const unmeasuredSlo: ServiceLevelObjective = new ServiceLevelObjective();
    unmeasuredSlo.id = ObjectID.generate();
    unmeasuredSlo.currentBurnRate = 0;
    unmeasuredSlo.sloStatus = SloStatus.Waiting;
    unmeasuredSlo.services = [workerSvc];

    const checkoutMonitor: Monitor = new Monitor();
    checkoutMonitor.id = ObjectID.generate();
    checkoutMonitor.services = [checkoutSvc];

    const monitorSlo: ServiceLevelObjective = new ServiceLevelObjective();
    monitorSlo.id = ObjectID.generate();
    monitorSlo.currentBurnRate = 14.4;
    monitorSlo.errorBudgetRemainingPercentage = 4;
    monitorSlo.sloStatus = SloStatus.BudgetExhausted;
    monitorSlo.monitors = [checkoutMonitor];

    jest.spyOn(MonitorService, "findBy").mockResolvedValue([checkoutMonitor]);
    jest
      .spyOn(ServiceLevelObjectiveService, "findBy")
      .mockResolvedValueOnce([directSlo, unmeasuredSlo])
      .mockResolvedValueOnce([monitorSlo]);

    jest
      .spyOn(ConnectedServices, "readBlastRadiusByServiceId")
      .mockResolvedValue(
        new Map<string, ServiceBlastRadius>([
          [
            CHECKOUT_SERVICE_ID.toString().toLowerCase(),
            { connectedServiceCount: 7, dependentServiceCount: 5 },
          ],
          [
            WORKER_SERVICE_ID.toString().toLowerCase(),
            { connectedServiceCount: 0, dependentServiceCount: 0 },
          ],
        ]),
      );

    jest.spyOn(ExceptionListStatsReader, "read").mockResolvedValue({
      items: [
        {
          telemetryExceptionId: CHECKOUT_EXC_ID.toString(),
          affectedUsers: 300,
          hiddenUsers: 120,
          hiddenUserOccurrences: 0,
          trend: [],
        },
        {
          telemetryExceptionId: WORKER_EXC_ID.toString(),
          affectedUsers: 0,
          hiddenUsers: 0,
          hiddenUserOccurrences: 0,
          trend: [],
        },
      ],
      bucketSizeInSeconds: 3600,
      startTime: NOW.toISOString(),
      endTime: NOW.toISOString(),
    });

    const rumApp: RumApplication = new RumApplication();
    rumApp.id = ObjectID.generate();
    rumApp.name = "Checkout Web";
    rumApp.appIdentifier = "checkout";

    jest.spyOn(RumApplicationService, "findBy").mockResolvedValue([rumApp]);
    jest
      .spyOn(RumProductAnalyticsSessionService, "executeQuery")
      .mockResolvedValue({
        json: async () => {
          return {
            data: [
              {
                rumApplicationId: rumApp.id!.toString(),
                recentSessions: "200",
                recentFrustratedSessions: "60",
                recentErrorSessions: "40",
                recentEngagedSessions: "80",
                recentFrustrationSum: "145",
                baselineSessions: "200",
                baselineEngagedSessions: "120",
              },
            ],
          };
        },
      } as never);

    const cloudAccount: CloudAccount = new CloudAccount();
    cloudAccount.id = ObjectID.generate();
    cloudAccount.costSummary = {
      state: CloudCostState.Reading,
      currency: "USD",
      monthToDate: 5000,
      lastMonth: 3000,
      monthFullDays: 4500,
      lastMonthToDate: 2000,
      projectedMonth: 10000,
      last30Days: 6000,
      topServices: [],
      anomalies: [
        {
          day: "2026-12-06",
          service: "checkout",
          amount: 900,
          usual: 300,
        },
      ],
      readAt: NOW.toISOString(),
    };
    jest.spyOn(CloudAccountService, "findBy").mockResolvedValue([cloudAccount]);

    const internalCandidate: InsightCandidate = makeCandidate({
      fingerprint: "new-exception:worker",
      title: "High severity internal cron exception",
      severity: AIInsightSeverity.High,
      serviceName: "internal-worker",
      telemetryServiceId: WORKER_SERVICE_ID,
      telemetryExceptionId: WORKER_EXC_ID,
      evidence: { exception: { recentOccurrenceCount: 500 } },
    });

    const checkoutCandidate: InsightCandidate = makeCandidate({
      fingerprint: "new-exception:checkout",
      title: "Checkout payment failure",
      severity: AIInsightSeverity.Medium,
      serviceName: "checkout",
      telemetryServiceId: CHECKOUT_SERVICE_ID,
      telemetryExceptionId: CHECKOUT_EXC_ID,
      evidence: { exception: { recentOccurrenceCount: 40 } },
    });

    const ranked: Array<RankedInsightCandidate> =
      await InsightPriorityRanker.rankCandidates({
        projectId: PROJECT_ID,
        candidates: [internalCandidate, checkoutCandidate],
        now: NOW,
      });

    // Strict tenant scoping verified.
    expect(serviceFindBy).toHaveBeenCalledWith(
      expect.objectContaining({
        query: expect.objectContaining({ projectId: PROJECT_ID }),
      }),
    );

    // Original candidate objects are NEVER mutated.
    expect(internalCandidate.evidence.impactPriority).toBeUndefined();
    expect(checkoutCandidate.evidence.impactPriority).toBeUndefined();

    // Checkout ranks FIRST despite lower detector severity & fewer raw occurrences.
    expect(ranked[0]!.candidate.fingerprint).toBe("new-exception:checkout");
    expect(ranked[1]!.candidate.fingerprint).toBe("new-exception:worker");

    // All 7 factors enriched for checkout (including hashed hiddenUsers -> 300 + 120 = 420).
    expect(ranked[0]!.signals.affectedUsers).toBe(420);
    expect(ranked[0]!.signals.slo?.maxBurnRate).toBe(14.4);
    expect(ranked[0]!.signals.slo?.isBudgetExhausted).toBe(true);
    expect(ranked[0]!.signals.serviceTier).toBe(ServiceTier.Tier1);
    expect(ranked[0]!.signals.blastRadius).toEqual({
      connectedServiceCount: 7,
      dependentServiceCount: 5,
    });
    expect(ranked[0]!.signals.rum?.frustratedSessionRatePercent).toBeCloseTo(
      30,
      1,
    );
    expect(ranked[0]!.signals.rum?.conversionDropPercent).toBeCloseTo(33.33, 1);
    expect(ranked[0]!.signals.costDelta?.dailyCostIncreaseUsd).toBe(600);
    expect(ranked[0]!.signals.costDelta?.costIncreasePercent).toBe(200);
    expect(ranked[0]!.priority.score).toBeGreaterThan(85);
    expect(ranked[0]!.priority.band).toBe(ImpactPriorityBand.Critical);

    // Waiting SLO on worker was ignored (not treated as measured 0).
    expect(ranked[1]!.signals.slo).toBeUndefined();
    expect(ranked[1]!.priority.score).toBeLessThan(35);

    // Compact JSONB impactPriority attached cleanly onto evidence.
    expect(ranked[0]!.candidate.evidence.impactPriority).toMatchObject({
      score: ranked[0]!.priority.score,
      band: ImpactPriorityBand.Critical,
      affectedUsers: 420,
      sloBurnRate: 14.4,
      serviceTier: ServiceTier.Tier1,
      connectedServiceCount: 7,
      dependentServiceCount: 5,
      dailyCostIncreaseUsd: 600,
      scoredAt: NOW.toISOString(),
    });
  });

  test("projects without RUM, SLOs, FinOps, Service Map, or userId tagging are never penalized and skip unnecessary ClickHouse reads", async () => {
    mockEmptyEnrichment();
    const rumQuerySpy: SpyInstance<
      typeof RumProductAnalyticsSessionService.executeQuery
    > = jest.spyOn(RumProductAnalyticsSessionService, "executeQuery");

    // All exceptions return 0 users (project does not tag userId).
    jest.spyOn(ExceptionListStatsReader, "read").mockResolvedValue({
      items: [
        {
          telemetryExceptionId: CHECKOUT_EXC_ID.toString(),
          affectedUsers: 0,
          hiddenUsers: 0,
          hiddenUserOccurrences: 0,
          trend: [],
        },
      ],
      bucketSizeInSeconds: 3600,
      startTime: NOW.toISOString(),
      endTime: NOW.toISOString(),
    });

    const candidate: InsightCandidate = makeCandidate({
      fingerprint: "new-exception:solo",
      severity: AIInsightSeverity.High,
      telemetryServiceId: CHECKOUT_SERVICE_ID,
      telemetryExceptionId: CHECKOUT_EXC_ID,
    });

    const ranked: Array<RankedInsightCandidate> =
      await InsightPriorityRanker.rankCandidates({
        projectId: PROJECT_ID,
        candidates: [candidate],
        now: NOW,
      });

    // Zero RUM ClickHouse queries issued because no RumApplication existed.
    expect(rumQuerySpy).not.toHaveBeenCalled();
    // affectedUsers omitted when project does not instrument userId -> High severity keeps full 80/100 score.
    expect(ranked[0]!.signals.affectedUsers).toBeUndefined();
    expect(ranked[0]!.priority.score).toBe(80);
    expect(ranked[0]!.priority.availableFactorCount).toBe(1);
  });

  test("uses currency-invariant percent delta only for non-USD cloud accounts without cloud USD conversion", async () => {
    mockEmptyEnrichment();

    const jpyAccount: CloudAccount = new CloudAccount();
    jpyAccount.id = ObjectID.generate();
    jpyAccount.costSummary = {
      state: CloudCostState.Reading,
      currency: "JPY",
      monthToDate: 150000,
      lastMonth: 100000,
      monthFullDays: 140000,
      lastMonthToDate: 90000,
      projectedMonth: 300000,
      last30Days: 150000,
      topServices: [],
      anomalies: [
        {
          day: "2026-12-06",
          service: "billing",
          amount: 15000,
          usual: 5000,
        },
      ],
      readAt: NOW.toISOString(),
    };
    jest.spyOn(CloudAccountService, "findBy").mockResolvedValue([jpyAccount]);

    const candidate: InsightCandidate = makeCandidate({
      fingerprint: "metric-drift:billing",
      serviceName: "billing",
      severity: AIInsightSeverity.Medium,
    });

    const ranked: Array<RankedInsightCandidate> =
      await InsightPriorityRanker.rankCandidates({
        projectId: PROJECT_ID,
        candidates: [candidate],
        now: NOW,
      });

    // Does NOT treat 10,000 JPY as $10,000 USD; uses +200% currency-invariant delta instead.
    expect(ranked[0]!.signals.costDelta?.dailyCostIncreaseUsd).toBeUndefined();
    expect(ranked[0]!.signals.costDelta?.costIncreasePercent).toBe(200);
  });

  test("fail-safe fallback: every external store failing still scores and ranks deterministically without throwing", async () => {
    jest
      .spyOn(ServiceService, "findBy")
      .mockRejectedValue(new Error("postgres down"));
    jest
      .spyOn(ServiceLevelObjectiveService, "findBy")
      .mockRejectedValue(new Error("slo table timeout"));
    jest
      .spyOn(MonitorService, "findBy")
      .mockRejectedValue(new Error("monitor query failed"));
    jest
      .spyOn(ConnectedServices, "readBlastRadiusByServiceId")
      .mockRejectedValue(new Error("inventory unavailable"));
    jest
      .spyOn(ExceptionListStatsReader, "read")
      .mockRejectedValue(new Error("clickhouse unavailable"));
    jest
      .spyOn(RumApplicationService, "findBy")
      .mockRejectedValue(new Error("rum read failed"));
    jest
      .spyOn(CloudAccountService, "findBy")
      .mockRejectedValue(new Error("finops read failed"));

    const low: InsightCandidate = makeCandidate({
      fingerprint: "a-low",
      severity: AIInsightSeverity.Low,
      serviceName: "svc-a",
      telemetryServiceId: WORKER_SERVICE_ID,
      telemetryExceptionId: WORKER_EXC_ID,
    });
    const high: InsightCandidate = makeCandidate({
      fingerprint: "b-high",
      severity: AIInsightSeverity.High,
      serviceName: "svc-b",
      telemetryServiceId: CHECKOUT_SERVICE_ID,
      telemetryExceptionId: CHECKOUT_EXC_ID,
    });

    const ranked: Array<RankedInsightCandidate> =
      await InsightPriorityRanker.rankCandidates({
        projectId: PROJECT_ID,
        candidates: [low, high],
        now: NOW,
      });

    expect(
      ranked.map((r: RankedInsightCandidate) => {
        return r.candidate.fingerprint;
      }),
    ).toEqual(["b-high", "a-low"]);
    expect(ranked[0]!.priority.score).toBe(80);
    expect(ranked[1]!.priority.score).toBe(20);
  });
});

describe("InsightScanner — impact-prioritized capping and fix-budget ordering", () => {
  beforeEach(() => {
    mockEmptyEnrichment();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("ranks candidates before InsightStore's 10-insight cap so late-registered high-impact findings survive and low-impact internal errors are dropped", async () => {
    const project: Project = {
      id: PROJECT_ID,
      enableAiInsights: true,
      enableInsightFixTasks: false,
      enableAi: true,
    } as unknown as Project;

    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    jest.spyOn(AIInsightService, "findOneBy").mockResolvedValue(null);
    const createdFingerprints: Array<string> = [];
    jest
      .spyOn(AIInsightService, "create")
      .mockImplementation((createBy: CreateBy<AIInsight>) => {
        const model: AIInsight = createBy.data;
        createdFingerprints.push(model.fingerprint || "");
        model.id = ObjectID.generate();
        return Promise.resolve(model);
      });
    jest.spyOn(AIInsightService, "updateOneById").mockResolvedValue(1);
    jest.spyOn(InsightTriage, "enqueueInsightTriage").mockResolvedValue({});

    const checkoutSvc: Service = new Service();
    checkoutSvc.id = CHECKOUT_SERVICE_ID;
    checkoutSvc.name = "checkout";
    checkoutSvc.serviceTier = ServiceTier.Tier1;

    const workerSvc: Service = new Service();
    workerSvc.id = WORKER_SERVICE_ID;
    workerSvc.name = "internal-worker";
    workerSvc.serviceTier = ServiceTier.Tier4;

    jest
      .spyOn(ServiceService, "findBy")
      .mockResolvedValue([checkoutSvc, workerSvc]);

    const checkoutSlo: ServiceLevelObjective = new ServiceLevelObjective();
    checkoutSlo.id = ObjectID.generate();
    checkoutSlo.currentBurnRate = 14.4;
    checkoutSlo.errorBudgetRemainingPercentage = 2;
    checkoutSlo.sloStatus = SloStatus.BudgetExhausted;
    checkoutSlo.services = [checkoutSvc];

    jest
      .spyOn(ServiceLevelObjectiveService, "findBy")
      .mockResolvedValue([checkoutSlo]);

    // First detector emits 12 low-impact Tier 4 internal findings (would fill the cap of 10 in registration order).
    const lowImpactCandidates: Array<InsightCandidate> = Array.from(
      { length: 12 },
      (_v: unknown, idx: number): InsightCandidate => {
        return makeCandidate({
          insightType: AIInsightType.NewException,
          fingerprint: `new-exception:internal-${String(idx).padStart(2, "0")}`,
          title: `Internal worker error ${idx}`,
          severity: AIInsightSeverity.Low,
          serviceName: "internal-worker",
          telemetryServiceId: WORKER_SERVICE_ID,
        });
      },
    );

    // Last detector emits 3 critical Tier 1 customer-blocking findings (registered AFTER the 12 low-impact ones).
    const highImpactCandidates: Array<InsightCandidate> = Array.from(
      { length: 3 },
      (_v: unknown, idx: number): InsightCandidate => {
        return makeCandidate({
          insightType: AIInsightType.DeployRegression,
          fingerprint: `deploy-regression:checkout-${idx}`,
          title: `Checkout regression ${idx}`,
          severity: AIInsightSeverity.High,
          serviceName: "checkout",
          telemetryServiceId: CHECKOUT_SERVICE_ID,
        });
      },
    );

    const detectors: Array<InsightDetector> = [
      {
        insightType: AIInsightType.NewException,
        detect: async (_ctx: InsightScanContext) => {
          return lowImpactCandidates;
        },
      },
      {
        insightType: AIInsightType.DeployRegression,
        detect: async (_ctx: InsightScanContext) => {
          return highImpactCandidates;
        },
      },
    ];

    jest.spyOn(InsightDetectors, "getAllDetectors").mockReturnValue(detectors);

    const upsertSpy: SpyInstance<typeof InsightStore.upsertCandidates> =
      jest.spyOn(InsightStore, "upsertCandidates");

    await InsightScanner.scanProjectForInsights(project);

    expect(upsertSpy).toHaveBeenCalledTimes(1);
    expect(createdFingerprints).toHaveLength(
      MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN,
    );
    // All 3 late-registered Tier 1 checkout regressions are FIRST and survive the cap!
    expect(createdFingerprints.slice(0, 3)).toEqual([
      "deploy-regression:checkout-0",
      "deploy-regression:checkout-1",
      "deploy-regression:checkout-2",
    ]);
  });

  test("resweepUnroutedCodeFaults allocates scarce FixRunBudget slots to the highest-impact code fault first", async () => {
    const project: Project = {
      id: PROJECT_ID,
      enableAiInsights: true,
      enableInsightFixTasks: true,
      enableAi: true,
    } as unknown as Project;

    const lowImpactInsight: AIInsight = new AIInsight();
    lowImpactInsight.id = ObjectID.generate();
    lowImpactInsight.projectId = PROJECT_ID;
    lowImpactInsight.insightType = AIInsightType.NewException;
    lowImpactInsight.severity = AIInsightSeverity.Low;
    lowImpactInsight.title = "Internal batch warning";
    lowImpactInsight.telemetryServiceId = WORKER_SERVICE_ID;
    lowImpactInsight.evidence = {
      impactPriority: {
        score: 20,
        band: ImpactPriorityBand.Low,
        explanation: "Low impact",
        availableFactorCount: 2,
        totalFactorCount: 7,
        factors: [],
        serviceTier: ServiceTier.Tier4,
        affectedUsers: 0,
        scoredAt: NOW.toISOString(),
      },
    };

    const highImpactInsight: AIInsight = new AIInsight();
    highImpactInsight.id = ObjectID.generate();
    highImpactInsight.projectId = PROJECT_ID;
    highImpactInsight.insightType = AIInsightType.NewException;
    highImpactInsight.severity = AIInsightSeverity.High;
    highImpactInsight.title = "Checkout crash affecting 500 users";
    highImpactInsight.telemetryServiceId = CHECKOUT_SERVICE_ID;
    highImpactInsight.evidence = {
      impactPriority: {
        score: 94,
        band: ImpactPriorityBand.Critical,
        explanation: "Critical impact",
        availableFactorCount: 3,
        totalFactorCount: 7,
        factors: [],
        serviceTier: ServiceTier.Tier1,
        affectedUsers: 500,
        sloBurnRate: 14.4,
        scoredAt: NOW.toISOString(),
      },
    };

    // Return low-impact FIRST from DB to prove ranking reorders before routing fixes.
    jest
      .spyOn(AIInsightService, "findBy")
      .mockResolvedValueOnce([]) // stranded Detected
      .mockResolvedValueOnce([]) // untriaged
      .mockResolvedValueOnce([lowImpactInsight, highImpactInsight]); // unrouted code faults

    jest.spyOn(InsightDetectors, "getAllDetectors").mockReturnValue([]);
    jest.spyOn(AIInsightService, "updateOneBy").mockResolvedValue(1);

    let budgetRemaining: number = 1;
    const routedIds: Array<string> = [];
    const fixedIds: Array<string> = [];

    jest
      .spyOn(InsightFixRouting, "routeInsightFix")
      .mockImplementation(async ({ insight }: { insight: AIInsight }) => {
        routedIds.push(insight.id!.toString());

        if (budgetRemaining > 0) {
          budgetRemaining--;
          fixedIds.push(insight.id!.toString());
          return { fixAiRunId: ObjectID.generate() };
        }

        return {};
      });

    await InsightScanner.scanProjectForInsights(project);

    expect(routedIds).toEqual([
      highImpactInsight.id!.toString(),
      lowImpactInsight.id!.toString(),
    ]);
    // The single remaining daily fix slot went to the Tier 1 customer-blocking insight!
    expect(fixedIds).toEqual([highImpactInsight.id!.toString()]);
  });
});

describe("TelemetryAiRouting.sweepLane — impact-prioritized daily fix budget allocation", () => {
  beforeEach(() => {
    mockEmptyEnrichment();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("grants scarce daily automatic fix slots to the highest-impact problem first when lastSeenAt ties", async () => {
    const project: Project = new Project();
    project.id = PROJECT_ID;
    project.enableAi = true;
    project.enableProfileInsights = true;
    project.enableAutomaticProfileRemediation = true;

    const sharedLastSeen: Date = new Date(NOW.getTime() - 60 * 1000);
    const firstSeen: Date = new Date(NOW.getTime() - 3 * 60 * 60 * 1000);

    const lowImpact: AIInsight = new AIInsight();
    lowImpact.id = ObjectID.generate();
    lowImpact.projectId = PROJECT_ID;
    lowImpact.insightType = AIInsightType.ProfileHotspot;
    lowImpact.status = AIInsightStatus.ActionRequired;
    lowImpact.severity = AIInsightSeverity.High;
    lowImpact.title = "Internal batch serializer";
    lowImpact.telemetryServiceId = WORKER_SERVICE_ID;
    lowImpact.firstSeenAt = firstSeen;
    lowImpact.lastSeenAt = sharedLastSeen;

    const mediumImpact: AIInsight = new AIInsight();
    mediumImpact.id = ObjectID.generate();
    mediumImpact.projectId = PROJECT_ID;
    mediumImpact.insightType = AIInsightType.ProfileHotspot;
    mediumImpact.status = AIInsightStatus.ActionRequired;
    mediumImpact.severity = AIInsightSeverity.Medium;
    mediumImpact.title = "Billing invoice generator";
    mediumImpact.telemetryServiceId = BILLING_SERVICE_ID;
    mediumImpact.firstSeenAt = firstSeen;
    mediumImpact.lastSeenAt = sharedLastSeen;

    const highImpact: AIInsight = new AIInsight();
    highImpact.id = ObjectID.generate();
    highImpact.projectId = PROJECT_ID;
    highImpact.insightType = AIInsightType.ProfileHotspot;
    highImpact.status = AIInsightStatus.ActionRequired;
    highImpact.severity = AIInsightSeverity.Medium;
    highImpact.title = "Checkout order parser";
    highImpact.telemetryServiceId = CHECKOUT_SERVICE_ID;
    highImpact.firstSeenAt = firstSeen;
    highImpact.lastSeenAt = sharedLastSeen;

    // DB returns them with lowImpact FIRST (tied lastSeenAt).
    jest
      .spyOn(AIInsightService, "findBy")
      .mockResolvedValue([lowImpact, mediumImpact, highImpact]);
    jest.spyOn(TelemetryAiRules, "readRules").mockResolvedValue([]);

    const preloadedServices: Map<string, TelemetryAiRuleService> = new Map<
      string,
      TelemetryAiRuleService
    >([
      [
        WORKER_SERVICE_ID.toString().toLowerCase(),
        {
          id: WORKER_SERVICE_ID.toString().toLowerCase(),
          name: "internal-worker",
          labelIds: [],
          serviceTier: ServiceTier.Tier4,
        },
      ],
      [
        BILLING_SERVICE_ID.toString().toLowerCase(),
        {
          id: BILLING_SERVICE_ID.toString().toLowerCase(),
          name: "billing",
          labelIds: [],
          serviceTier: ServiceTier.Tier2,
        },
      ],
      [
        CHECKOUT_SERVICE_ID.toString().toLowerCase(),
        {
          id: CHECKOUT_SERVICE_ID.toString().toLowerCase(),
          name: "checkout",
          labelIds: [],
          serviceTier: ServiceTier.Tier1,
        },
      ],
    ]);
    jest
      .spyOn(TelemetryAiRules, "readServices")
      .mockResolvedValue(preloadedServices);

    const checkoutSlo: ServiceLevelObjective = new ServiceLevelObjective();
    checkoutSlo.id = ObjectID.generate();
    checkoutSlo.currentBurnRate = 14.4;
    checkoutSlo.sloStatus = SloStatus.BudgetExhausted;
    const checkoutRef: Service = new Service();
    checkoutRef.id = CHECKOUT_SERVICE_ID;
    checkoutSlo.services = [checkoutRef];

    jest
      .spyOn(ServiceLevelObjectiveService, "findBy")
      .mockResolvedValue([checkoutSlo]);
    jest
      .spyOn(ConnectedServices, "readBlastRadiusByServiceId")
      .mockResolvedValue(
        new Map<string, ServiceBlastRadius>([
          [
            CHECKOUT_SERVICE_ID.toString().toLowerCase(),
            { connectedServiceCount: 6, dependentServiceCount: 4 },
          ],
          [
            BILLING_SERVICE_ID.toString().toLowerCase(),
            { connectedServiceCount: 2, dependentServiceCount: 1 },
          ],
          [
            WORKER_SERVICE_ID.toString().toLowerCase(),
            { connectedServiceCount: 0, dependentServiceCount: 0 },
          ],
        ]),
      );

    jest
      .spyOn(InsightTriage, "enqueueInsightTriage")
      .mockResolvedValue({ triageAiRunId: ObjectID.generate() });
    jest.spyOn(AIInsightService, "updateOneBy").mockResolvedValue(1);

    // Only 1 daily automatic fix slot left today.
    let dailySlotsLeft: number = 1;
    const fixAttemptOrder: Array<string> = [];
    const fixesOpenedFor: Array<string> = [];

    jest
      .spyOn(ProfileInsightFix, "start")
      .mockImplementation(async ({ insight }: { insight: AIInsight }) => {
        fixAttemptOrder.push(insight.id!.toString());

        if (dailySlotsLeft > 0) {
          dailySlotsLeft--;
          fixesOpenedFor.push(insight.id!.toString());
          return { taskId: ObjectID.generate() };
        }

        return { skip: ProfileInsightFixSkip.DailyLimit };
      });

    const result: TelemetryAiSweepResult = await TelemetryAiRouting.sweepLane({
      project,
      lane: TelemetryAiLane.Profile,
      now: NOW,
    });

    expect(result.fixesStarted).toBe(1);
    expect(fixAttemptOrder).toEqual([
      highImpact.id!.toString(),
      mediumImpact.id!.toString(),
      lowImpact.id!.toString(),
    ]);
    expect(fixesOpenedFor).toEqual([highImpact.id!.toString()]);
  });
});

describe("FixRunBudget.selectByImpactPriority", () => {
  interface CandidateFix {
    id: string;
    severity: AIInsightSeverity;
    users: number;
    tier: ServiceTier;
  }

  const items: Array<CandidateFix> = [
    {
      id: "low-internal",
      severity: AIInsightSeverity.High,
      users: 0,
      tier: ServiceTier.Tier4,
    },
    {
      id: "critical-checkout",
      severity: AIInsightSeverity.High,
      users: 800,
      tier: ServiceTier.Tier1,
    },
    {
      id: "high-billing",
      severity: AIInsightSeverity.Medium,
      users: 150,
      tier: ServiceTier.Tier2,
    },
  ];

  const toInput: (item: CandidateFix) => ImpactPriorityInput = (
    item: CandidateFix,
  ): ImpactPriorityInput => {
    return {
      entityKind: ImpactPriorityEntityKind.Exception,
      id: item.id,
      signals: {
        severity: item.severity,
        affectedUsers: item.users,
        serviceTier: item.tier,
      },
    };
  };

  test("selects top remaining slots by impact priority and defers lower-impact items", () => {
    const decision: FixRunBudgetDecision = FixRunBudget.evaluate({
      configuredLimit: 3,
      runsToday: 1,
    });

    const allocation: FixRunBudgetAllocation<CandidateFix> =
      FixRunBudget.selectByImpactPriority({
        decision,
        items,
        getInput: toInput,
      });

    expect(allocation.remainingSlots).toBe(2);
    expect(
      allocation.selected.map(
        (entry: RankedImpactItem<CandidateFix>): string => {
          return entry.item.id;
        },
      ),
    ).toEqual(["critical-checkout", "high-billing"]);
    expect(
      allocation.deferred.map(
        (entry: RankedImpactItem<CandidateFix>): string => {
          return entry.item.id;
        },
      ),
    ).toEqual(["low-internal"]);
  });

  test("paused or exhausted budget selects nothing; unlimited budget selects all in impact order", () => {
    const paused: FixRunBudgetAllocation<CandidateFix> =
      FixRunBudget.selectByImpactPriority({
        decision: FixRunBudget.evaluate({ configuredLimit: 0, runsToday: 0 }),
        items,
        getInput: toInput,
      });
    expect(paused.remainingSlots).toBe(0);
    expect(paused.selected).toEqual([]);
    expect(paused.deferred).toHaveLength(3);

    const unlimited: FixRunBudgetAllocation<CandidateFix> =
      FixRunBudget.selectByImpactPriority({
        decision: FixRunBudget.evaluate({
          configuredLimit: null,
          runsToday: 50,
        }),
        items,
        getInput: toInput,
      });
    expect(unlimited.remainingSlots).toBeNull();
    expect(
      unlimited.selected.map(
        (entry: RankedImpactItem<CandidateFix>): string => {
          return entry.item.id;
        },
      ),
    ).toEqual(["critical-checkout", "high-billing", "low-internal"]);
    expect(unlimited.deferred).toEqual([]);
  });
});

describe("ConnectedServices.readBlastRadiusByServiceId", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("counts distinct connected project Services and upstream callers while ignoring non-Service dependencies", async () => {
    const gatewayId: string = "44444444-4444-4444-8444-444444444401";
    const mobileBffId: string = "44444444-4444-4444-8444-444444444402";
    const checkoutId: string = CHECKOUT_SERVICE_ID.toString().toLowerCase();
    const paymentsId: string = BILLING_SERVICE_ID.toString().toLowerCase();

    const makeItem: (entityKey: string, resourceId: string) => InventoryItem = (
      entityKey: string,
      resourceId: string,
    ): InventoryItem => {
      const item: InventoryItem = new InventoryItem();
      item.entityKey = entityKey;
      item.resourceId = new ObjectID(resourceId);
      return item;
    };

    const makeEdge: (from: string, to: string) => InventoryItemRelationship = (
      from: string,
      to: string,
    ): InventoryItemRelationship => {
      const rel: InventoryItemRelationship = new InventoryItemRelationship();
      rel.relationshipType = EntityRelationshipType.DependsOn;
      rel.fromEntityKey = from;
      rel.toEntityKey = to;
      return rel;
    };

    jest
      .spyOn(InventoryItemService, "findBy")
      .mockResolvedValueOnce([
        makeItem("svc:checkout", checkoutId),
        makeItem("svc:worker", WORKER_SERVICE_ID.toString()),
      ])
      .mockResolvedValueOnce([
        makeItem("svc:gateway", gatewayId),
        makeItem("svc:mobile-bff", mobileBffId),
        makeItem("svc:payments", paymentsId),
        // Note: "db:postgres" is NOT returned because query pins resourceType: "Service".
      ]);

    jest
      .spyOn(InventoryItemRelationshipService, "findBy")
      .mockResolvedValueOnce([
        // Outgoing calls from checkout: payments (Service) + postgres (non-Service, ignored) + self (ignored).
        makeEdge("svc:checkout", "svc:payments"),
        makeEdge("svc:checkout", "db:postgres"),
        makeEdge("svc:checkout", "svc:checkout"),
      ])
      .mockResolvedValueOnce([
        // Incoming callers depending on checkout: gateway + mobile-bff (+ duplicate gateway edge).
        makeEdge("svc:gateway", "svc:checkout"),
        makeEdge("svc:gateway", "svc:checkout"),
        makeEdge("svc:mobile-bff", "svc:checkout"),
      ]);

    const blastRadius: Map<string, ServiceBlastRadius> =
      await ConnectedServices.readBlastRadiusByServiceId({
        projectId: PROJECT_ID,
        serviceIds: [checkoutId, WORKER_SERVICE_ID.toString()],
      });

    expect(blastRadius.get(checkoutId)).toEqual({
      connectedServiceCount: 3, // gateway, mobile-bff, payments
      dependentServiceCount: 2, // gateway, mobile-bff
    });
    expect(blastRadius.get(WORKER_SERVICE_ID.toString().toLowerCase())).toEqual(
      {
        connectedServiceCount: 0,
        dependentServiceCount: 0,
      },
    );
  });

  test("returns an empty map when no Service Map relationships exist so projects without topology are not penalized", async () => {
    const item: InventoryItem = new InventoryItem();
    item.entityKey = "svc:checkout";
    item.resourceId = CHECKOUT_SERVICE_ID;

    jest.spyOn(InventoryItemService, "findBy").mockResolvedValue([item]);
    jest
      .spyOn(InventoryItemRelationshipService, "findBy")
      .mockResolvedValue([]);

    const blastRadius: Map<string, ServiceBlastRadius> =
      await ConnectedServices.readBlastRadiusByServiceId({
        projectId: PROJECT_ID,
        serviceIds: [CHECKOUT_SERVICE_ID.toString()],
      });

    expect(blastRadius.size).toBe(0);
  });
});

describe("InsightHighlightsBuilder — impact-priority inbox ordering", () => {
  test("leads with the highest impactScore even when severity is Medium vs internal High, while keeping legacy ordering when impactScore is absent", () => {
    const internalHigh: InsightHighlightsRow = {
      id: "internal-high",
      title: "Internal batch warning",
      insightType: AIInsightType.NewException,
      severity: AIInsightSeverity.High,
      impactScore: 22,
      impactExplanation: "Low impact priority (22/100)",
      lastSeenAt: NOW,
    };
    const customerMedium: InsightHighlightsRow = {
      id: "customer-medium",
      title: "Checkout latency spike",
      insightType: AIInsightType.TraceLatencyRegression,
      severity: AIInsightSeverity.Medium,
      impactScore: 89.5,
      impactExplanation:
        "Critical impact priority (89.5/100): driven by 500 affected users and 14.4x SLO burn.",
      lastSeenAt: new Date(NOW.getTime() - 60_000),
    };

    const highlights: AIInsightHighlights = InsightHighlightsBuilder.build({
      now: NOW,
      rows: [internalHigh, customerMedium],
      isPartial: false,
    });

    expect(highlights.topFinding?.id).toBe("customer-medium");
    expect(highlights.topFinding?.impactScore).toBe(89.5);
    expect(highlights.topFinding?.impactExplanation).toContain("89.5/100");
    expect(
      InsightHighlightsBuilder.rankRows([internalHigh, customerMedium]).map(
        (row: InsightHighlightsRow) => {
          return row.id;
        },
      ),
    ).toEqual(["customer-medium", "internal-high"]);
  });
});
