import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import AIInsight from "../../../../../Models/DatabaseModels/AIInsight";
import AIRun from "../../../../../Models/DatabaseModels/AIRun";
import Project from "../../../../../Models/DatabaseModels/Project";
import AIInsightSeverity from "../../../../../Types/AI/AIInsightSeverity";
import AIInsightEvidence, {
  AIInsightCorrelationEvidence,
} from "../../../../../Types/AI/AIInsightEvidence";
import AIInsightStatus from "../../../../../Types/AI/AIInsightStatus";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import {
  PerformanceFinding,
  PerformanceFindingType,
} from "../../../../../Types/AI/CodeFixTaskContext";
import ExceptionAIClassification from "../../../../../Types/AI/ExceptionAIClassification";
import { TelemetryAiLane } from "../../../../../Types/AI/TelemetryAi";
import OneUptimeDate from "../../../../../Types/Date";
import ObjectID from "../../../../../Types/ObjectID";
import { JSONObject } from "../../../../../Types/JSON";
import AIInsightService from "../../../../../Server/Services/AIInsightService";
import AIRunService from "../../../../../Server/Services/AIRunService";
import CloudAccountService from "../../../../../Server/Services/CloudAccountService";
import MonitorService from "../../../../../Server/Services/MonitorService";
import ProjectService from "../../../../../Server/Services/ProjectService";
import RumApplicationService from "../../../../../Server/Services/RumApplicationService";
import ServiceLevelObjectiveService from "../../../../../Server/Services/ServiceLevelObjectiveService";
import ServiceService from "../../../../../Server/Services/ServiceService";
import TelemetryExceptionService from "../../../../../Server/Services/TelemetryExceptionService";
import CreateBy from "../../../../../Server/Types/Database/CreateBy";
import FindBy from "../../../../../Server/Types/Database/FindBy";
import FindOneBy from "../../../../../Server/Types/Database/FindOneBy";
import UpdateByID from "../../../../../Server/Types/Database/UpdateByID";
import FixRunBudget from "../../../../../Server/Utils/AI/CodeFix/FixRunBudget";
import AIInvestigationEngine from "../../../../../Server/Utils/AI/SRE/AIInvestigationEngine";
import FixPerformanceTaskTrigger from "../../../../../Server/Utils/AI/SRE/FixPerformanceTaskTrigger";
import DeployRegressionResponder from "../../../../../Server/Utils/AI/SRE/Insights/DeployRegressionResponder";
import InsightDetectors from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/Index";
import InsightFixRouting, {
  InsightFixRoutingResult,
} from "../../../../../Server/Utils/AI/SRE/Insights/FixRouting";
import InsightScanner from "../../../../../Server/Utils/AI/SRE/Insights/InsightScanner";
import InsightStore, {
  UpsertCandidatesResult,
} from "../../../../../Server/Utils/AI/SRE/Insights/InsightStore";
import InsightTriageRunner from "../../../../../Server/Utils/AI/SRE/Insights/InsightTriageRunner";
import InsightTriage from "../../../../../Server/Utils/AI/SRE/Insights/Triage";
import {
  InsightCandidate,
  InsightDetector,
  InsightScanContext,
} from "../../../../../Server/Utils/AI/SRE/Insights/Types";
import TelemetryAiRouting, {
  TelemetryAiSweepResult,
} from "../../../../../Server/Utils/AI/TelemetryAi/TelemetryAiRouting";
import TelemetryAiRules from "../../../../../Server/Utils/AI/TelemetryAi/TelemetryAiRules";
import TraceInsightFix from "../../../../../Server/Utils/AI/TelemetryAi/TraceInsightFix";
import ReadAudienceReader from "../../../../../Server/Utils/ReadAudience/ReadAudienceReader";
import ExceptionListStatsReader from "../../../../../Server/Utils/Telemetry/ExceptionListStatsReader";
import ConnectedServices from "../../../../../Server/Utils/Topology/ConnectedServices";
import CodeOwnersTriageContext from "../../../../../Server/Utils/CodeRepository/CodeOwnersTriageContext";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const CHECKOUT_SVC_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-000000000001",
);
const AUTH_SVC_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-000000000002",
);
const API_SVC_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-000000000003",
);
const SEARCH_SVC_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-000000000004",
);

const NOW: Date = new Date("2026-12-07T14:00:00.000Z");

function makeProject(overrides: Record<string, unknown> = {}): Project {
  return {
    id: PROJECT_ID,
    enableAi: true,
    enableAiInsights: true,
    enableInsightFixTasks: true,
    ...overrides,
  } as unknown as Project;
}

function makeFinding(): PerformanceFinding {
  return {
    findingType: PerformanceFindingType.NPlusOneQuery,
    headline: 'N+1: 24x "SELECT items"',
    evidence: "24 sibling spans, 1800ms combined",
    spanCount: 24,
    combinedDurationMs: 1800,
    traceDurationMs: 2200,
    percentOfTrace: 81.8,
    normalizedSpanName: "SELECT items",
    implicatedSpans: [{ spanId: "s1", name: "SELECT items", durationMs: 75 }],
  };
}

function makeDeployCandidate(
  overrides: Partial<InsightCandidate> = {},
): InsightCandidate {
  return {
    insightType: AIInsightType.DeployRegression,
    fingerprint: "deploy-regression:checkout:chg-1",
    title: "Deploy 2.3.1 regressed checkout",
    detailMarkdown: "Span error rate jumped after deploy 2.3.1.",
    severity: AIInsightSeverity.High,
    serviceName: "checkout",
    telemetryServiceId: CHECKOUT_SVC_ID,
    evidence: {
      deployRegression: {
        changeId: "chg-1",
        changeTime: new Date(NOW.getTime() - 10 * 60 * 1000).toISOString(),
        changeTitle: "Deploy 2.3.1",
        changeType: "deployment",
        version: "2.3.1",
        commitSha: "1a2b3c4",
        reasons: ["error rate spiked to 18%"],
        before: {
          durationMinutes: 30,
          spanCount: 10000,
          errorSpanCount: 10,
          p99Ms: 200,
          exceptionCount: 1,
        },
        after: {
          durationMinutes: 30,
          spanCount: 9800,
          errorSpanCount: 1764,
          p99Ms: 1900,
          exceptionCount: 210,
        },
        newExceptionTypes: [
          { exceptionType: "TypeError", occurrenceCount: 190 },
        ],
      },
    },
    ...overrides,
  };
}

function makeLatencyCandidate(
  overrides: Partial<InsightCandidate> = {},
): InsightCandidate {
  return {
    insightType: AIInsightType.TraceLatencyRegression,
    fingerprint: "latency:checkout:POST /checkout",
    title: "Latency regression: p99 6.0x on POST /checkout",
    detailMarkdown: "p99 rose from 300ms to 1800ms.",
    severity: AIInsightSeverity.High,
    serviceName: "checkout",
    telemetryServiceId: CHECKOUT_SVC_ID,
    traceId: "4bf92f3577b34da6a3ce929d0e0e4736",
    evidence: {
      latency: {
        recentP99Ms: 1800,
        baselineP99Ms: 300,
        regressionMultiplier: 6,
        operationName: "POST /checkout",
        sampleTraceId: "4bf92f3577b34da6a3ce929d0e0e4736",
        performanceFindings: [makeFinding()],
        codeLocations: [{ filePath: "src/checkout.ts", lineNumber: 44 }],
      },
    },
    ...overrides,
  };
}

function makeExceptionCandidate(
  overrides: Partial<InsightCandidate> = {},
): InsightCandidate {
  return {
    insightType: AIInsightType.NewException,
    fingerprint: "new-exception:checkout:null-cart",
    title: "New exception: TypeError in checkout",
    detailMarkdown: "190 occurrences since deploy.",
    severity: AIInsightSeverity.High,
    serviceName: "checkout",
    telemetryServiceId: CHECKOUT_SVC_ID,
    telemetryExceptionId: ObjectID.generate(),
    evidence: {
      exception: {
        exceptionType: "TypeError",
        exceptionMessage: "Cannot read properties of undefined",
        recentOccurrenceCount: 190,
        serviceId: CHECKOUT_SVC_ID.toString(),
      },
    },
    ...overrides,
  };
}

function makeLogSpikeCandidate(
  overrides: Partial<InsightCandidate> = {},
): InsightCandidate {
  return {
    insightType: AIInsightType.ErrorLogSpike,
    fingerprint: "error-log-spike:checkout",
    title: "Error log spike in checkout (15x baseline)",
    detailMarkdown: "1500 error logs in last hour.",
    severity: AIInsightSeverity.High,
    serviceName: "checkout",
    telemetryServiceId: CHECKOUT_SVC_ID,
    evidence: {
      logSpike: {
        recentErrorCount: 1500,
        baselineHourlyAverage: 100,
        spikeMultiplier: 15,
        windowMinutes: 60,
        topServices: [{ serviceName: "checkout", count: 1500 }],
      },
    },
    ...overrides,
  };
}

function mockPriorityEnrichmentEmpty(): void {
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

function mockCreateEcho(): SpyInstance<typeof AIInsightService.create> {
  return jest
    .spyOn(AIInsightService, "create")
    .mockImplementation((createBy: CreateBy<AIInsight>) => {
      const model: AIInsight = createBy.data;
      model.id = ObjectID.generate();
      return Promise.resolve(model);
    });
}

describe("InsightStore — correlation with open insights, 1-hop topology & fail-safe recovery", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("stamps evidence.correlation on 7 correlated same-service findings and promotes the episode primary first", async () => {
    const findBySpy: SpyInstance<typeof AIInsightService.findBy> = jest
      .spyOn(AIInsightService, "findBy")
      .mockResolvedValue([]);
    jest.spyOn(AIInsightService, "findOneBy").mockResolvedValue(null);
    mockCreateEcho();

    // Put lower-tier findings BEFORE DeployRegression to prove primary promotion within episode.
    const candidates: Array<InsightCandidate> = [
      makeLogSpikeCandidate(),
      makeLatencyCandidate(),
      makeExceptionCandidate(),
      makeExceptionCandidate({
        insightType: AIInsightType.ExceptionSpike,
        fingerprint: "exception-spike:checkout:pool",
        title: "Exception spike: PoolError in checkout",
      }),
      {
        insightType: AIInsightType.TraceFailingOperation,
        fingerprint: "trace-failing:checkout:POST /checkout",
        title: "Failing operation POST /checkout",
        detailMarkdown: "20% failed spans",
        severity: AIInsightSeverity.High,
        serviceName: "checkout",
        telemetryServiceId: CHECKOUT_SVC_ID,
        evidence: {
          trace: {
            serviceId: CHECKOUT_SVC_ID.toString(),
            kind: "Failing",
            operationName: "POST /checkout",
            windowStartTime: NOW.toISOString(),
            windowEndTime: NOW.toISOString(),
            spanCount: 1000,
            failedSpanCount: 200,
          },
        },
      },
      {
        insightType: AIInsightType.LogErrorPattern,
        fingerprint: "log-error-pattern:checkout:timeout",
        title: "Error log pattern: timeout in checkout",
        detailMarkdown: "400 error lines",
        severity: AIInsightSeverity.Medium,
        serviceName: "checkout",
        telemetryServiceId: CHECKOUT_SVC_ID,
        evidence: {
          log: {
            serviceId: CHECKOUT_SVC_ID.toString(),
            kind: "Error",
            windowStartTime: NOW.toISOString(),
            windowEndTime: NOW.toISOString(),
            logCount: 5000,
            errorLogCount: 400,
          },
        },
      },
      makeDeployCandidate(),
    ];

    const result: UpsertCandidatesResult = await InsightStore.upsertCandidates({
      projectId: PROJECT_ID,
      candidates,
      now: NOW,
    });

    expect(result.created).toHaveLength(7);
    expect(result.correlatedEpisodes).toHaveLength(1);

    // Primary DeployRegression was promoted to index 0 ahead of its siblings.
    const primary: AIInsight = result.created[0]!;
    expect(primary.insightType).toBe(AIInsightType.DeployRegression);
    expect(primary.evidence?.correlation?.isPrimary).toBe(true);
    expect(primary.evidence?.correlation?.suppressDuplicateFixDispatch).toBe(
      false,
    );
    expect(primary.evidence?.correlation?.correlatedCount).toBe(7);

    const episodeKey: string = primary.evidence!.correlation!.episodeKey;
    for (const sibling of result.created.slice(1)) {
      expect(sibling.evidence?.correlation?.episodeKey).toBe(episodeKey);
      expect(sibling.evidence?.correlation?.isPrimary).toBe(false);
      expect(sibling.evidence?.correlation?.primaryFingerprint).toBe(
        primary.fingerprint,
      );
      expect(sibling.evidence?.correlation?.suppressDuplicateFixDispatch).toBe(
        true,
      );
      expect(sibling.evidence?.correlation?.correlatedCount).toBe(7);
    }

    // Tenant isolation: open-insights lookup is scoped to projectId as root.
    expect(findBySpy).toHaveBeenCalledWith(
      expect.objectContaining({
        query: expect.objectContaining({ projectId: PROJECT_ID }),
        props: { isRoot: true },
      }),
    );
  });

  test("correlates across 1-hop connected services via ConnectedServices while leaving unconnected services standalone", async () => {
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    jest.spyOn(AIInsightService, "findOneBy").mockResolvedValue(null);
    mockCreateEcho();

    const topoSpy: SpyInstance<
      typeof ConnectedServices.readAdjacentServiceIdsByServiceId
    > = jest
      .spyOn(ConnectedServices, "readAdjacentServiceIdsByServiceId")
      .mockResolvedValue(
        new Map<string, Set<string>>([
          [AUTH_SVC_ID.toString(), new Set<string>([API_SVC_ID.toString()])],
          [API_SVC_ID.toString(), new Set<string>([AUTH_SVC_ID.toString()])],
        ]),
      );

    const authDeploy: InsightCandidate = makeDeployCandidate({
      fingerprint: "deploy-regression:auth:chg-9",
      title: "Deploy 3.0.0 regressed auth-service",
      serviceName: "auth-service",
      telemetryServiceId: AUTH_SVC_ID,
    });
    const apiSpike: InsightCandidate = makeLogSpikeCandidate({
      fingerprint: "error-log-spike:api",
      title: "Error log spike in api-gateway",
      serviceName: "api-gateway",
      telemetryServiceId: API_SVC_ID,
    });
    const searchStandalone: InsightCandidate = makeExceptionCandidate({
      fingerprint: "new-exception:search:parse",
      title: "New exception in search",
      serviceName: "search",
      telemetryServiceId: SEARCH_SVC_ID,
      evidence: {
        exception: {
          exceptionType: "SyntaxError",
          serviceId: SEARCH_SVC_ID.toString(),
          recentOccurrenceCount: 15,
        },
      },
    });

    const result: UpsertCandidatesResult = await InsightStore.upsertCandidates({
      projectId: PROJECT_ID,
      candidates: [apiSpike, authDeploy, searchStandalone],
      now: NOW,
    });

    expect(topoSpy).toHaveBeenCalledWith(
      expect.objectContaining({ projectId: PROJECT_ID }),
    );
    expect(result.created).toHaveLength(3);

    const createdAuth: AIInsight | undefined = result.created.find(
      (i: AIInsight): boolean => {
        return i.fingerprint === "deploy-regression:auth:chg-9";
      },
    );
    const createdApi: AIInsight | undefined = result.created.find(
      (i: AIInsight): boolean => {
        return i.fingerprint === "error-log-spike:api";
      },
    );
    const createdSearch: AIInsight | undefined = result.created.find(
      (i: AIInsight): boolean => {
        return i.fingerprint === "new-exception:search:parse";
      },
    );

    expect(createdAuth?.evidence?.correlation?.isPrimary).toBe(true);
    expect(createdAuth?.evidence?.correlation?.correlatedCount).toBe(2);
    expect(createdAuth?.evidence?.correlation?.correlatedServices).toEqual([
      "auth-service",
      "api-gateway",
    ]);
    expect(createdApi?.evidence?.correlation?.isPrimary).toBe(false);
    expect(createdApi?.evidence?.correlation?.episodeKey).toBe(
      createdAuth?.evidence?.correlation?.episodeKey,
    );
    expect(
      createdApi?.evidence?.correlation?.suppressDuplicateFixDispatch,
    ).toBe(true);
    // Unconnected search service stays standalone with no correlation block stamped.
    expect(createdSearch?.evidence?.correlation).toBeUndefined();
  });

  test("correlates new scan candidates against an existing open DeployRegression and refreshes the open primary's correlation evidence without touching status", async () => {
    const existingDeployId: ObjectID = ObjectID.generate();
    const existingFixRunId: ObjectID = ObjectID.generate();
    const openDeploy: AIInsight = new AIInsight();
    openDeploy.id = existingDeployId;
    openDeploy.projectId = PROJECT_ID;
    openDeploy.fingerprint = "deploy-regression:checkout:chg-open";
    openDeploy.insightType = AIInsightType.DeployRegression;
    openDeploy.title = "Deploy 2.3.1 regressed checkout";
    openDeploy.severity = AIInsightSeverity.High;
    openDeploy.status = AIInsightStatus.FixOpened;
    openDeploy.serviceName = "checkout";
    openDeploy.telemetryServiceId = CHECKOUT_SVC_ID;
    openDeploy.firstSeenAt = new Date(NOW.getTime() - 10 * 60 * 1000);
    openDeploy.lastSeenAt = new Date(NOW.getTime() - 10 * 60 * 1000);
    openDeploy.fixAiRunId = existingFixRunId;
    openDeploy.evidence = makeDeployCandidate().evidence;

    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([openDeploy]);
    jest.spyOn(AIInsightService, "findOneBy").mockResolvedValue(null);
    mockCreateEcho();
    const updateSpy: SpyInstance<typeof AIInsightService.updateOneById> = jest
      .spyOn(AIInsightService, "updateOneById")
      .mockResolvedValue(1);

    const result: UpsertCandidatesResult = await InsightStore.upsertCandidates({
      projectId: PROJECT_ID,
      candidates: [makeExceptionCandidate(), makeLatencyCandidate()],
      now: NOW,
    });

    expect(result.created).toHaveLength(2);
    for (const created of result.created) {
      expect(created.evidence?.correlation?.isPrimary).toBe(false);
      expect(created.evidence?.correlation?.primaryFingerprint).toBe(
        "deploy-regression:checkout:chg-open",
      );
      expect(created.evidence?.correlation?.correlatedCount).toBe(3);
      expect(created.evidence?.correlation?.suppressDuplicateFixDispatch).toBe(
        true,
      );
    }

    // Existing open primary had ONLY its evidence refreshed (never status or occurrenceCount).
    expect(updateSpy).toHaveBeenCalledTimes(1);
    const updateArg: UpdateByID<AIInsight> = updateSpy.mock.calls[0]![0];
    expect(updateArg.id.toString()).toBe(existingDeployId.toString());
    expect(Object.keys(updateArg.data)).toEqual(["evidence"]);
    const updatedEvidence: AIInsightEvidence | undefined = updateArg.data
      .evidence as AIInsightEvidence | undefined;
    expect(updatedEvidence?.correlation?.isPrimary).toBe(true);
    expect(updatedEvidence?.correlation?.correlatedCount).toBe(3);
  });

  test("fails open when open-insight read or topology read rejects: same-service correlation and upserts still succeed", async () => {
    jest
      .spyOn(AIInsightService, "findBy")
      .mockRejectedValue(new Error("postgres replica timeout"));
    jest
      .spyOn(ConnectedServices, "readAdjacentServiceIdsByServiceId")
      .mockRejectedValue(new Error("inventory timeout"));
    jest.spyOn(AIInsightService, "findOneBy").mockResolvedValue(null);
    mockCreateEcho();

    const result: UpsertCandidatesResult = await InsightStore.upsertCandidates({
      projectId: PROJECT_ID,
      candidates: [
        makeDeployCandidate(),
        makeExceptionCandidate(),
        makeLatencyCandidate({
          fingerprint: "latency:api:GET /items",
          serviceName: "api-gateway",
          telemetryServiceId: API_SVC_ID,
        }),
      ],
      now: NOW,
    });

    expect(result.created).toHaveLength(3);
    const checkoutExc: AIInsight | undefined = result.created.find(
      (i: AIInsight): boolean => {
        return i.fingerprint === "new-exception:checkout:null-cart";
      },
    );
    expect(checkoutExc?.evidence?.correlation?.isPrimary).toBe(false);
    expect(checkoutExc?.evidence?.correlation?.primaryFingerprint).toBe(
      "deploy-regression:checkout:chg-1",
    );
  });

  test("fail-safe recovery: if the episode primary is suppressed by a human dismissal cooldown, the first live sibling is promoted to primary", async () => {
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(AIInsightService, "findOneBy")
      .mockImplementation((args: FindOneBy<AIInsight>) => {
        const fp: string | undefined = (args.query as { fingerprint?: string })
          .fingerprint;
        if (fp === "deploy-regression:checkout:chg-1") {
          const dismissed: AIInsight = new AIInsight();
          dismissed.id = ObjectID.generate();
          dismissed.status = AIInsightStatus.Dismissed;
          dismissed.humanVerdictAt = new Date(NOW.getTime() - 60 * 60 * 1000);
          return Promise.resolve(dismissed);
        }
        return Promise.resolve(null);
      });
    mockCreateEcho();

    const result: UpsertCandidatesResult = await InsightStore.upsertCandidates({
      projectId: PROJECT_ID,
      candidates: [
        makeDeployCandidate(),
        makeExceptionCandidate(),
        makeLatencyCandidate(),
      ],
      now: NOW,
    });

    expect(result.suppressed).toBe(1);
    expect(result.created).toHaveLength(2);
    // First live sibling was promoted to primary so the episode is not orphaned.
    expect(result.created[0]?.evidence?.correlation?.isPrimary).toBe(true);
    expect(
      result.created[0]?.evidence?.correlation?.suppressDuplicateFixDispatch,
    ).toBe(false);
    expect(result.created[0]?.evidence?.correlation?.primaryFingerprint).toBe(
      result.created[0]?.fingerprint,
    );
    // Second live sibling stays suppressed and points to the promoted primary.
    expect(result.created[1]?.evidence?.correlation?.isPrimary).toBe(false);
    expect(
      result.created[1]?.evidence?.correlation?.suppressDuplicateFixDispatch,
    ).toBe(true);
    expect(result.created[1]?.evidence?.correlation?.primaryFingerprint).toBe(
      result.created[0]?.fingerprint,
    );
  });
});

describe("InsightScanner & InsightFixRouting — single coordinated fix & triage dispatch per correlated episode", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a multi-detector deploy outage on checkout creates 4 correlated rows but dispatches ONLY ONE fix and ONLY ONE triage (for DeployRegression)", async () => {
    mockPriorityEnrichmentEmpty();
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    jest.spyOn(AIInsightService, "findOneBy").mockResolvedValue(null);
    mockCreateEcho();
    const updateOneById: SpyInstance<typeof AIInsightService.updateOneById> =
      jest.spyOn(AIInsightService, "updateOneById").mockResolvedValue(1);

    const fixRunId: ObjectID = ObjectID.generate();
    const triageRunId: ObjectID = ObjectID.generate();

    const routeFixSpy: SpyInstance<typeof InsightFixRouting.routeInsightFix> =
      jest
        .spyOn(InsightFixRouting, "routeInsightFix")
        .mockResolvedValue({ fixAiRunId: fixRunId });
    const triageSpy: SpyInstance<typeof InsightTriage.enqueueInsightTriage> =
      jest
        .spyOn(InsightTriage, "enqueueInsightTriage")
        .mockResolvedValue({ triageAiRunId: triageRunId });

    const detectors: Array<InsightDetector> = [
      {
        insightType: AIInsightType.ErrorLogSpike,
        detect: async (_ctx: InsightScanContext) => {
          return [makeLogSpikeCandidate()];
        },
      },
      {
        insightType: AIInsightType.TraceLatencyRegression,
        detect: async (_ctx: InsightScanContext) => {
          return [makeLatencyCandidate()];
        },
      },
      {
        insightType: AIInsightType.NewException,
        detect: async (_ctx: InsightScanContext) => {
          return [makeExceptionCandidate()];
        },
      },
      {
        insightType: AIInsightType.DeployRegression,
        detect: async (_ctx: InsightScanContext) => {
          return [makeDeployCandidate()];
        },
      },
    ];

    jest.spyOn(InsightDetectors, "getAllDetectors").mockReturnValue(detectors);

    await InsightScanner.scanProjectForInsights(makeProject());

    // Exactly ONE fix routed — strictly for the DeployRegression primary (TraceLatencyRegression sibling skipped!).
    expect(routeFixSpy).toHaveBeenCalledTimes(1);
    expect(routeFixSpy.mock.calls[0]?.[0].insight.insightType).toBe(
      AIInsightType.DeployRegression,
    );

    // Exactly ONE coordinated triage enqueued — strictly for the primary!
    expect(triageSpy).toHaveBeenCalledTimes(1);
    expect(triageSpy.mock.calls[0]?.[0].insight.insightType).toBe(
      AIInsightType.DeployRegression,
    );

    // All 3 secondary siblings still moved out of Detected into ActionRequired (never stranded).
    const statusWrites: Array<AIInsightStatus> = updateOneById.mock.calls
      .map((call: Array<unknown>): AIInsightStatus | undefined => {
        return (call[0] as UpdateByID<AIInsight>).data.status as
          | AIInsightStatus
          | undefined;
      })
      .filter((s: AIInsightStatus | undefined): s is AIInsightStatus => {
        return Boolean(s);
      });

    expect(
      statusWrites.filter((s: AIInsightStatus): boolean => {
        return s === AIInsightStatus.FixOpened;
      }),
    ).toHaveLength(1);
    expect(
      statusWrites.filter((s: AIInsightStatus): boolean => {
        return s === AIInsightStatus.ActionRequired;
      }),
    ).toHaveLength(3);
  });

  test("1-hop connected services (auth DeployRegression + api TraceLatencyRegression) dispatch ONE fix; unconnected service (search TraceLatencyRegression) dispatches its own second fix", async () => {
    mockPriorityEnrichmentEmpty();
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    jest.spyOn(AIInsightService, "findOneBy").mockResolvedValue(null);
    mockCreateEcho();
    jest.spyOn(AIInsightService, "updateOneById").mockResolvedValue(1);
    jest
      .spyOn(ConnectedServices, "readAdjacentServiceIdsByServiceId")
      .mockResolvedValue(
        new Map<string, Set<string>>([
          [AUTH_SVC_ID.toString(), new Set<string>([API_SVC_ID.toString()])],
          [API_SVC_ID.toString(), new Set<string>([AUTH_SVC_ID.toString()])],
        ]),
      );

    const routeFixSpy: SpyInstance<typeof InsightFixRouting.routeInsightFix> =
      jest
        .spyOn(InsightFixRouting, "routeInsightFix")
        .mockImplementation(async () => {
          return { fixAiRunId: ObjectID.generate() };
        });
    const triageSpy: SpyInstance<typeof InsightTriage.enqueueInsightTriage> =
      jest.spyOn(InsightTriage, "enqueueInsightTriage").mockResolvedValue({});

    jest.spyOn(InsightDetectors, "getAllDetectors").mockReturnValue([
      {
        insightType: AIInsightType.DeployRegression,
        detect: async () => {
          return [
            makeDeployCandidate({
              fingerprint: "deploy-regression:auth:chg-1",
              serviceName: "auth-service",
              telemetryServiceId: AUTH_SVC_ID,
            }),
          ];
        },
      },
      {
        insightType: AIInsightType.TraceLatencyRegression,
        detect: async () => {
          return [
            makeLatencyCandidate({
              fingerprint: "latency:api:GET /session",
              serviceName: "api-gateway",
              telemetryServiceId: API_SVC_ID,
            }),
            makeLatencyCandidate({
              fingerprint: "latency:search:GET /query",
              serviceName: "search",
              telemetryServiceId: SEARCH_SVC_ID,
            }),
          ];
        },
      },
    ]);

    await InsightScanner.scanProjectForInsights(makeProject());

    // Two distinct episodes: (1) auth+api -> auth primary; (2) search -> search standalone.
    expect(routeFixSpy).toHaveBeenCalledTimes(2);
    const fixedFingerprints: Array<string> = routeFixSpy.mock.calls.map(
      (call: Array<unknown>): string => {
        return (call[0] as { insight: AIInsight }).insight.fingerprint || "";
      },
    );
    expect(fixedFingerprints.sort()).toEqual([
      "deploy-regression:auth:chg-1",
      "latency:search:GET /query",
    ]);
    expect(fixedFingerprints).not.toContain("latency:api:GET /session");
    expect(triageSpy).toHaveBeenCalledTimes(2);
  });

  test("InsightFixRouting.routeInsightFix hard-blocks secondary correlated siblings across DeployRegression, TraceLatencyRegression, and NewException without probing budget or readiness", async () => {
    const budgetSpy: SpyInstance<typeof FixRunBudget.getBudgetStatus> =
      jest.spyOn(FixRunBudget, "getBudgetStatus");
    const readinessSpy: SpyInstance<
      typeof TelemetryExceptionService.getAIFixReadiness
    > = jest.spyOn(TelemetryExceptionService, "getAIFixReadiness");
    const deployResponderSpy: SpyInstance<
      typeof DeployRegressionResponder.respond
    > = jest.spyOn(DeployRegressionResponder, "respond");
    const perfFixSpy: SpyInstance<
      typeof FixPerformanceTaskTrigger.createPerformanceFixTaskFromFindings
    > = jest.spyOn(
      FixPerformanceTaskTrigger,
      "createPerformanceFixTaskFromFindings",
    );

    const secondaryCorrelation: AIInsightCorrelationEvidence = {
      episodeKey: "ep-shared-1",
      isPrimary: false,
      primaryFingerprint: "deploy-regression:checkout:chg-1",
      correlatedCount: 3,
      correlatedTypes: [
        AIInsightType.DeployRegression,
        AIInsightType.NewException,
        AIInsightType.TraceLatencyRegression,
      ],
      correlatedSummaries: [],
      suppressDuplicateFixDispatch: true,
    };

    const project: Project = makeProject();

    for (const insight of [
      {
        id: ObjectID.generate(),
        projectId: PROJECT_ID,
        insightType: AIInsightType.DeployRegression,
        evidence: { correlation: secondaryCorrelation },
      } as unknown as AIInsight,
      {
        id: ObjectID.generate(),
        projectId: PROJECT_ID,
        insightType: AIInsightType.NewException,
        telemetryExceptionId: ObjectID.generate(),
        evidence: { correlation: secondaryCorrelation },
      } as unknown as AIInsight,
      {
        id: ObjectID.generate(),
        projectId: PROJECT_ID,
        insightType: AIInsightType.TraceLatencyRegression,
        traceId: "trace-1",
        evidence: {
          latency: {
            recentP99Ms: 2000,
            baselineP99Ms: 300,
            regressionMultiplier: 6.6,
            performanceFindings: [makeFinding()],
          },
          correlation: secondaryCorrelation,
        },
      } as unknown as AIInsight,
    ]) {
      const res: InsightFixRoutingResult =
        await InsightFixRouting.routeInsightFix({ insight, project });
      expect(res).toEqual({});
    }

    expect(budgetSpy).not.toHaveBeenCalled();
    expect(readinessSpy).not.toHaveBeenCalled();
    expect(deployResponderSpy).not.toHaveBeenCalled();
    expect(perfFixSpy).not.toHaveBeenCalled();
  });

  test("resweepUntriagedInsights and resweepUnroutedCodeFaults skip secondary correlated siblings", async () => {
    mockPriorityEnrichmentEmpty();
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
    jest.spyOn(InsightDetectors, "getAllDetectors").mockReturnValue([]);

    const primaryUntriaged: AIInsight = {
      id: ObjectID.generate(),
      projectId: PROJECT_ID,
      insightType: AIInsightType.NewException,
      severity: AIInsightSeverity.High,
      fingerprint: "new-exception:primary",
      title: "Primary exception",
      evidence: {
        correlation: {
          episodeKey: "ep-resweep-1",
          isPrimary: true,
          primaryFingerprint: "new-exception:primary",
          correlatedCount: 2,
          correlatedTypes: [
            AIInsightType.NewException,
            AIInsightType.ErrorLogSpike,
          ],
          correlatedSummaries: [],
          suppressDuplicateFixDispatch: false,
        },
      },
    } as unknown as AIInsight;

    const secondaryUntriaged: AIInsight = {
      id: ObjectID.generate(),
      projectId: PROJECT_ID,
      insightType: AIInsightType.ErrorLogSpike,
      severity: AIInsightSeverity.High,
      fingerprint: "error-log-spike:secondary",
      title: "Secondary log spike",
      evidence: {
        correlation: {
          episodeKey: "ep-resweep-1",
          isPrimary: false,
          primaryFingerprint: "new-exception:primary",
          correlatedCount: 2,
          correlatedTypes: [
            AIInsightType.NewException,
            AIInsightType.ErrorLogSpike,
          ],
          correlatedSummaries: [],
          suppressDuplicateFixDispatch: true,
        },
      },
    } as unknown as AIInsight;

    const secondaryCodeFault: AIInsight = {
      id: ObjectID.generate(),
      projectId: PROJECT_ID,
      insightType: AIInsightType.ExceptionSpike,
      severity: AIInsightSeverity.High,
      classification: ExceptionAIClassification.CodeFault,
      telemetryExceptionId: ObjectID.generate(),
      fingerprint: "exception-spike:secondary",
      title: "Secondary code fault",
      evidence: {
        correlation: {
          episodeKey: "ep-resweep-2",
          isPrimary: false,
          primaryFingerprint: "deploy-regression:primary",
          correlatedCount: 2,
          correlatedTypes: [
            AIInsightType.DeployRegression,
            AIInsightType.ExceptionSpike,
          ],
          correlatedSummaries: [],
          suppressDuplicateFixDispatch: true,
        },
      },
    } as unknown as AIInsight;

    jest
      .spyOn(AIInsightService, "findBy")
      .mockImplementation((args: FindBy<AIInsight>) => {
        const query: JSONObject = args.query as unknown as JSONObject;
        if (query["status"] === AIInsightStatus.Detected) {
          return Promise.resolve([]);
        }
        if (query["classification"]) {
          return Promise.resolve([secondaryCodeFault]);
        }
        if (query["triageCompletedAt"]) {
          return Promise.resolve([primaryUntriaged, secondaryUntriaged]);
        }
        return Promise.resolve([]);
      });
    jest.spyOn(AIRunService, "countBy").mockResolvedValue({
      toNumber: (): number => {
        return 0;
      },
    } as never);
    jest.spyOn(AIInsightService, "updateOneById").mockResolvedValue(1);
    const triageSpy: SpyInstance<typeof InsightTriage.enqueueInsightTriage> =
      jest.spyOn(InsightTriage, "enqueueInsightTriage").mockResolvedValue({});
    const fixSpy: SpyInstance<typeof InsightFixRouting.routeInsightFix> = jest
      .spyOn(InsightFixRouting, "routeInsightFix")
      .mockResolvedValue({});

    await InsightScanner.scanProjectForInsights(makeProject());

    expect(triageSpy).toHaveBeenCalledTimes(1);
    expect(triageSpy).toHaveBeenCalledWith({ insight: primaryUntriaged });
    expect(fixSpy).not.toHaveBeenCalled();
  });

  test("TelemetryAiRouting.sweepLane skips redundant fix and investigation for secondary correlated siblings", async () => {
    mockPriorityEnrichmentEmpty();
    const project: Project = new Project();
    project.id = PROJECT_ID;
    project.enableAi = true;
    project.enableTraceInsights = true;
    project.enableAutomaticTraceRemediation = true;

    const secondaryTraceProblem: AIInsight = new AIInsight();
    secondaryTraceProblem.id = ObjectID.generate();
    secondaryTraceProblem.projectId = PROJECT_ID;
    secondaryTraceProblem.insightType = AIInsightType.TraceFailingOperation;
    secondaryTraceProblem.status = AIInsightStatus.ActionRequired;
    secondaryTraceProblem.severity = AIInsightSeverity.High;
    secondaryTraceProblem.title = "Failing operation POST /checkout";
    secondaryTraceProblem.telemetryServiceId = CHECKOUT_SVC_ID;
    secondaryTraceProblem.firstSeenAt = new Date(
      NOW.getTime() - 2 * 60 * 60 * 1000,
    );
    secondaryTraceProblem.lastSeenAt = NOW;
    secondaryTraceProblem.classification = ExceptionAIClassification.CodeFault;
    secondaryTraceProblem.triageCompletedAt = new Date(
      NOW.getTime() - 10 * 60 * 1000,
    );
    secondaryTraceProblem.evidence = {
      trace: {
        serviceId: CHECKOUT_SVC_ID.toString(),
        kind: "Failing",
        operationName: "POST /checkout",
        windowStartTime: NOW.toISOString(),
        windowEndTime: NOW.toISOString(),
        spanCount: 500,
        failedSpanCount: 120,
      },
      correlation: {
        episodeKey: "ep-checkout-1",
        isPrimary: false,
        primaryFingerprint: "deploy-regression:checkout:chg-1",
        correlatedCount: 4,
        correlatedTypes: [
          AIInsightType.DeployRegression,
          AIInsightType.TraceFailingOperation,
        ],
        correlatedSummaries: [],
        suppressDuplicateFixDispatch: true,
      },
    };

    jest
      .spyOn(AIInsightService, "findBy")
      .mockResolvedValue([secondaryTraceProblem]);
    jest.spyOn(TelemetryAiRules, "readRules").mockResolvedValue([]);
    jest.spyOn(TelemetryAiRules, "readServices").mockResolvedValue(new Map());
    const triageSpy: SpyInstance<typeof InsightTriage.enqueueInsightTriage> =
      jest.spyOn(InsightTriage, "enqueueInsightTriage").mockResolvedValue({});
    const traceFixSpy: SpyInstance<typeof TraceInsightFix.start> = jest
      .spyOn(TraceInsightFix, "start")
      .mockResolvedValue({ taskId: ObjectID.generate() });

    const sweep: TelemetryAiSweepResult = await TelemetryAiRouting.sweepLane({
      project,
      lane: TelemetryAiLane.Trace,
      now: NOW,
    });

    expect(sweep.investigationsStarted).toBe(0);
    expect(sweep.fixesStarted).toBe(0);
    expect(triageSpy).not.toHaveBeenCalled();
    expect(traceFixSpy).not.toHaveBeenCalled();
  });

  test("InsightTriageRunner embeds correlation evidence into the primary insight's triage context", async () => {
    const primaryInsightId: ObjectID = ObjectID.generate();
    const runId: ObjectID = ObjectID.generate();
    const primaryInsight: AIInsight = new AIInsight();
    primaryInsight.id = primaryInsightId;
    primaryInsight.projectId = PROJECT_ID;
    primaryInsight.insightType = AIInsightType.DeployRegression;
    primaryInsight.severity = AIInsightSeverity.High;
    primaryInsight.title = "Deploy 2.3.1 regressed checkout";
    primaryInsight.detailMarkdown = "Error rate rose after deploy 2.3.1.";
    primaryInsight.serviceName = "checkout";
    primaryInsight.telemetryServiceId = CHECKOUT_SVC_ID;
    primaryInsight.evidence = {
      ...makeDeployCandidate().evidence,
      correlation: {
        episodeKey: "ep-checkout-231",
        isPrimary: true,
        primaryFingerprint: "deploy-regression:checkout:chg-1",
        correlatedCount: 4,
        correlatedTypes: [
          AIInsightType.DeployRegression,
          AIInsightType.NewException,
          AIInsightType.TraceLatencyRegression,
          AIInsightType.ErrorLogSpike,
        ],
        correlatedSummaries: [
          {
            fingerprint: "deploy-regression:checkout:chg-1",
            insightType: AIInsightType.DeployRegression,
            title: "Deploy 2.3.1 regressed checkout",
            severity: "High",
            serviceName: "checkout",
            isPrimary: true,
          },
          {
            fingerprint: "new-exception:checkout:null-cart",
            insightType: AIInsightType.NewException,
            title: "New exception: TypeError in checkout",
            severity: "High",
            serviceName: "checkout",
            isPrimary: false,
          },
        ],
        unifiedSummary:
          "Correlated episode (4 findings across checkout): primary DeployRegression — Deploy 2.3.1 regressed checkout.",
        suppressDuplicateFixDispatch: false,
      },
    };

    jest
      .spyOn(AIInsightService, "findOneById")
      .mockResolvedValue(primaryInsight);
    jest.spyOn(ReadAudienceReader, "forSubject").mockResolvedValue({
      kind: "EveryoneInProject",
    } as never);
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue(makeProject());
    jest
      .spyOn(CodeOwnersTriageContext, "resolveForInsight")
      .mockResolvedValue(null);

    let capturedContextSummary: string = "";
    jest
      .spyOn(AIInvestigationEngine, "executeRun")
      .mockImplementation(
        async (args: {
          request: { contextSummary: string };
        }): Promise<void> => {
          capturedContextSummary = args.request.contextSummary;
        },
      );

    await InsightTriageRunner.executeTriage({
      aiRunId: runId,
      projectId: PROJECT_ID,
      sentinelInsightId: primaryInsightId,
      attemptCount: 1,
    });

    expect(capturedContextSummary).toContain("- correlation:");
    expect(capturedContextSummary).toContain("ep-checkout-231");
    expect(capturedContextSummary).toContain("NewException");
    expect(capturedContextSummary).toContain("TraceLatencyRegression");
    expect(capturedContextSummary).toContain("ErrorLogSpike");
  });

  test("primary insight with correlation.suppressDuplicateFixDispatch=false routes fix normally in InsightFixRouting", async () => {
    const fixRunId: ObjectID = ObjectID.generate();
    jest.spyOn(FixRunBudget, "getBudgetStatus").mockResolvedValue({
      allowed: true,
      limit: 25,
      paused: false,
      runsToday: 0,
    });
    jest
      .spyOn(TelemetryExceptionService, "getAIFixReadiness")
      .mockResolvedValue({ ready: true, checks: [] });
    jest
      .spyOn(TelemetryExceptionService, "createCodeFixRunForException")
      .mockResolvedValue({ id: fixRunId } as unknown as AIRun);
    jest.spyOn(AIRunService, "updateOneById").mockResolvedValue(1);

    const primaryException: AIInsight = {
      id: ObjectID.generate(),
      projectId: PROJECT_ID,
      insightType: AIInsightType.NewException,
      telemetryExceptionId: ObjectID.generate(),
      evidence: {
        correlation: {
          episodeKey: "ep-primary-ok",
          isPrimary: true,
          primaryFingerprint: "new-exception:checkout:null-cart",
          correlatedCount: 3,
          correlatedTypes: [
            AIInsightType.NewException,
            AIInsightType.ErrorLogSpike,
            AIInsightType.LogErrorPattern,
          ],
          correlatedSummaries: [],
          suppressDuplicateFixDispatch: false,
        },
      },
    } as unknown as AIInsight;

    const result: InsightFixRoutingResult =
      await InsightFixRouting.routeInsightFix({
        insight: primaryException,
        project: makeProject(),
      });

    expect(result).toEqual({ fixAiRunId: fixRunId });
  });
});
