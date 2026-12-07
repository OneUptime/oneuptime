import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import AIAgentTaskPullRequest from "../../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIRun from "../../../../../Models/DatabaseModels/AIRun";
import AIAgentTaskPullRequestService from "../../../../../Server/Services/AIAgentTaskPullRequestService";
import AIRunService from "../../../../../Server/Services/AIRunService";
import ChangeEventService from "../../../../../Server/Services/ChangeEventService";
import CloudCostService from "../../../../../Server/Services/CloudCostService";
import KubernetesCostAllocationService from "../../../../../Server/Services/KubernetesCostAllocationService";
import LogService from "../../../../../Server/Services/LogService";
import MetricService from "../../../../../Server/Services/MetricService";
import ServiceService from "../../../../../Server/Services/ServiceService";
import CostOptimizationFixWatch, {
  CostOptimizationTarget,
} from "../../../../../Server/Utils/AI/CodeFix/CostOptimizationFixWatch";
import { CostOptimizationMeasure } from "../../../../../Server/Utils/AI/CodeFix/CostOptimizationFixVerdict";
import CostOptimizationTaskTrigger, {
  CostOptimizationOwnerResolution,
  CostOptimizationTriggerResult,
  SafetyHeadroomFloorResult,
  buildCloudResourceTaskContext,
  buildKubernetesTaskContext,
  computeSafetyHeadroomFloors,
} from "../../../../../Server/Utils/AI/CodeFix/CostOptimizationTaskTrigger";
import FixProductionSideEffectGuard from "../../../../../Server/Utils/AI/CodeFix/FixProductionSideEffectGuard";
import FixProductionTelemetry from "../../../../../Server/Utils/AI/CodeFix/FixProductionTelemetry";
import { FixProductionVerdict } from "../../../../../Server/Utils/AI/CodeFix/FixProductionVerdict";
import FixProductionVerifier, {
  VerifierRun,
} from "../../../../../Server/Utils/AI/CodeFix/FixProductionVerifier";
import DeclaredCodeOwner, {
  DeclaredCodeOwnerCandidate,
} from "../../../../../Server/Utils/AI/Remediation/DeclaredCodeOwner";
import SubjectCodeFixRun from "../../../../../Server/Utils/AI/SRE/SubjectCodeFixRun";
import GitHubUtil from "../../../../../Server/Utils/CodeRepository/GitHub/GitHub";
import GitHubInstallationBinding from "../../../../../Server/Utils/CodeRepository/GitHub/GitHubInstallationBinding";
import logger from "../../../../../Server/Utils/Logger";
import {
  CostOptimizationFixTaskContext,
  CostOptimizationTargetKind,
  getCostOptimizationFixTaskContext,
} from "../../../../../Types/AI/CodeFixTaskContext";
import CodeFixTaskType from "../../../../../Types/AI/CodeFixTaskType";
import FixProductionBaseline, {
  CostOptimizationBaselineKind,
  CostOptimizationFixBaseline,
} from "../../../../../Types/AI/FixProductionBaseline";
import FixProductionCheck from "../../../../../Types/AI/FixProductionCheck";
import FixProductionStatus from "../../../../../Types/AI/FixProductionStatus";
import PullRequestState from "../../../../../Types/CodeRepository/PullRequestState";
import OneUptimeDate from "../../../../../Types/Date";
import { JSONObject } from "../../../../../Types/JSON";
import {
  RightSizingRecommendation,
  RightSizingVerdict,
} from "../../../../../Types/Kubernetes/KubernetesRightSizing";
import ObjectID from "../../../../../Types/ObjectID";
import {
  DeclaredCodeKind,
  DeclaredCodeOwnerReason,
} from "../../../../../Utils/AiRemediation/DeclaredCodeChange";

const PROJECT_ID: ObjectID = new ObjectID(
  "13211000-0000-4000-8000-000000000001",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "13211000-0000-4000-8000-0000000000ff",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "13211000-0000-4000-8000-000000000002",
);
const CLUSTER_ID: ObjectID = new ObjectID(
  "13211000-0000-4000-8000-000000000003",
);
const CLOUD_ACCOUNT_ID: ObjectID = new ObjectID(
  "13211000-0000-4000-8000-000000000004",
);
const RUN_ID: ObjectID = new ObjectID("13211000-0000-4000-8000-000000000005");
const FIX_ID: ObjectID = new ObjectID("13211000-0000-4000-8000-000000000006");
const REPO_ID_A: ObjectID = new ObjectID(
  "13211000-0000-4000-8000-000000000010",
);
const REPO_ID_B: ObjectID = new ObjectID(
  "13211000-0000-4000-8000-000000000011",
);
const USER_ID: ObjectID = new ObjectID("13211000-0000-4000-8000-000000000020");

const FIX_SHA: string = "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2";
const MERGED_AT: Date = new Date("2026-10-10T10:00:00.000Z");
const HOUR_MS: number = 60 * 60 * 1000;
const GRACE_MS: number = 10 * 60 * 1000;
const DEPLOYED_AT: Date = new Date(MERGED_AT.getTime() + 2 * HOUR_MS);
const GIB: number = 1024 * 1024 * 1024;

function runAtHours(hoursAfterDeployGrace: number): VerifierRun {
  return {
    now: new Date(
      DEPLOYED_AT.getTime() + GRACE_MS + hoursAfterDeployGrace * HOUR_MS,
    ),
    tokens: new Map<string, string | null>(),
    failedCompares: new Set<string>(),
  };
}

function makeK8sTaskContext(
  overrides: Partial<CostOptimizationFixTaskContext> = {},
): CostOptimizationFixTaskContext {
  return {
    targetKind: CostOptimizationTargetKind.KubernetesWorkload,
    title: "Right-size checkout-api (api) requests in production",
    request:
      "Right-size checkout-api CPU from 2 to 1 and memory from 4Gi to 2Gi.",
    resourceName: "checkout-api",
    kubernetesClusterId: CLUSTER_ID.toString(),
    clusterName: "prod-us-east",
    namespace: "production",
    controllerKind: "Deployment",
    controllerName: "checkout-api",
    containerName: "api",
    serviceId: SERVICE_ID.toString(),
    serviceName: "checkout-api",
    codeKind: DeclaredCodeKind.GitOps,
    managedAs: "Helm",
    paths: ["charts/checkout-api/values-prod.yaml"],
    sizing: {
      currentCpuCores: 2,
      recommendedCpuCores: 1,
      observedCpuP95Cores: 0.75,
      safetyFloorCpuCores: 0.94,
      currentMemoryBytes: 4 * GIB,
      recommendedMemoryBytes: 2 * GIB,
      observedMemoryPeakBytes: 1.5 * GIB,
      safetyFloorMemoryBytes: 1.875 * GIB,
      headroomPercent: 25,
    },
    baselineMonthlyCostUsd: 400,
    estimatedMonthlySavingsUsd: 160,
    expectedSavingsPercent: 40,
    currency: "USD",
    ...overrides,
  };
}

function makeFix(
  overrides: Record<string, unknown> = {},
): AIAgentTaskPullRequest {
  return {
    id: FIX_ID,
    _id: FIX_ID.toString(),
    projectId: PROJECT_ID,
    aiRunId: RUN_ID,
    pullRequestState: PullRequestState.Merged,
    mergedAt: MERGED_AT,
    mergeCommitSha: FIX_SHA,
    repoOrganizationName: "acme",
    repoName: "gitops-infra",
    productionCheck: FixProductionCheck.CostOptimization,
    productionStatus: FixProductionStatus.AwaitingDeploy,
    productionStatusAt: MERGED_AT,
    ...overrides,
  } as unknown as AIAgentTaskPullRequest;
}

function makeWatchingFix(
  baseline: CostOptimizationFixBaseline,
  overrides: Record<string, unknown> = {},
): AIAgentTaskPullRequest {
  return makeFix({
    productionStatus: FixProductionStatus.Watching,
    productionBaseline: { costOptimization: baseline } as FixProductionBaseline,
    deployedAt: DEPLOYED_AT,
    deployedVersion: "2.4.0",
    deployedCommitSha: FIX_SHA,
    ...overrides,
  });
}

function makeSavedK8sBaseline(
  overrides: Partial<CostOptimizationFixBaseline> = {},
): CostOptimizationFixBaseline {
  return {
    kind: CostOptimizationBaselineKind.KubernetesWorkload,
    targetName: "checkout-api",
    kubernetesClusterId: CLUSTER_ID.toString(),
    clusterName: "prod-us-east",
    namespace: "production",
    controllerKind: "Deployment",
    controllerName: "checkout-api",
    containerName: "api",
    serviceId: SERVICE_ID.toString(),
    serviceName: "checkout-api",
    expectedSavingsPercent: 40,
    baselineCpuRequestCores: 2,
    baselineMemoryRequestBytes: 4 * GIB,
    baselineMonthlyCostUsd: 400,
    costSampleCount: 48,
    baselineOomKillCount: 0,
    baselineCpuThrottlingPercent: 2,
    baselineCpuThrottlingSamples: 100,
    baselineP99LatencyMs: 120,
    baselineLatencySpanCount: 500,
    from: new Date(MERGED_AT.getTime() - 7 * 24 * HOUR_MS).toISOString(),
    to: MERGED_AT.toISOString(),
    ...overrides,
  };
}

let runRow: Record<string, unknown> | null;
let changes: Array<JSONObject>;
let updates: Array<JSONObject>;

function updatesOf(): Array<JSONObject> {
  return updates.map((u: JSONObject): JSONObject => {
    return u["data"] as JSONObject;
  });
}

function lastVerdict(): JSONObject {
  const verdicts: Array<JSONObject> = updatesOf().filter(
    (d: JSONObject): boolean => {
      return d["productionStatus"] !== undefined;
    },
  );
  expect(verdicts.length).toBeGreaterThan(0);
  return verdicts[verdicts.length - 1]!;
}

beforeEach(() => {
  runRow = {
    _id: RUN_ID.toString(),
    projectId: PROJECT_ID,
    codeFixTaskType: CodeFixTaskType.FixCostOptimization,
    taskContext: {
      costOptimizationFix: makeK8sTaskContext(),
    },
  };
  changes = [
    {
      _id: ObjectID.generate().toString(),
      time: DEPLOYED_AT,
      primaryEntityId: SERVICE_ID,
      attributes: {
        "vcs.ref.head.revision": FIX_SHA,
        "service.version": "2.4.0",
        "oneuptime.change.source": "api",
      },
    },
  ];
  updates = [];

  FixProductionVerifier.forgetCompares();

  jest
    .spyOn(OneUptimeDate, "getCurrentDate")
    .mockReturnValue(runAtHours(30).now);
  for (const level of ["debug", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation(() => {
      return undefined;
    });
  }
  jest.spyOn(AIRunService, "findOneById").mockImplementation((async () => {
    return runRow;
  }) as never);
  jest
    .spyOn(AIAgentTaskPullRequestService, "updateOneById")
    .mockImplementation((async (data: JSONObject) => {
      updates.push(data);
    }) as never);
  jest.spyOn(ChangeEventService, "findBy").mockImplementation((async () => {
    return changes;
  }) as never);
  jest.spyOn(FixProductionTelemetry, "reportsVersion").mockResolvedValue(true);
  jest
    .spyOn(FixProductionSideEffectGuard, "guardVerdict")
    .mockImplementation(
      async (data: {
        verdict: FixProductionVerdict;
      }): Promise<FixProductionVerdict> => {
        return data.verdict;
      },
    );
  jest.spyOn(GitHubUtil, "getInstallationAccessToken").mockResolvedValue({
    token: "test-token-placeholder",
    expiresAt: new Date(),
  });
  jest
    .spyOn(GitHubInstallationBinding, "isRepositoryInstallationBound")
    .mockResolvedValue(true);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("CostOptimizationFixWatch", () => {
  test("captures baseline once on first check, awaits deploy, and watches during day 1", async () => {
    const measureSpy: SpyInstance<
      typeof CostOptimizationFixWatch.measureWindow
    > = jest
      .spyOn(CostOptimizationFixWatch, "measureWindow")
      .mockResolvedValue({
        monthlyCostUsd: 400,
        cpuRequestCores: 2,
        memoryRequestBytes: 4 * GIB,
        costSampleCount: 48,
        oomKillCount: 0,
        cpuThrottlingPercent: 2,
        cpuThrottlingSamples: 100,
        p99LatencyMs: 120,
        latencySpanCount: 500,
      });
    jest
      .spyOn(CostOptimizationFixWatch, "measureOomKillCount")
      .mockResolvedValue(0);

    await FixProductionVerifier.verifyFix(makeFix(), runAtHours(4));

    expect(measureSpy).toHaveBeenCalledTimes(1);
    const baselineWrite: JSONObject | undefined = updatesOf().find(
      (d: JSONObject): boolean => {
        return d["productionBaseline"] !== undefined;
      },
    );
    expect(baselineWrite).toBeDefined();
    const saved: CostOptimizationFixBaseline = (
      baselineWrite!["productionBaseline"] as FixProductionBaseline
    ).costOptimization!;
    expect(saved.kind).toBe(CostOptimizationBaselineKind.KubernetesWorkload);
    expect(saved.baselineMonthlyCostUsd).toBe(400);
    expect(saved.baselineOomKillCount).toBe(0);
    expect(saved.baselineCpuThrottlingPercent).toBe(2);
    expect(saved.baselineP99LatencyMs).toBe(120);
    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Watching,
    );
  });

  test("fails fast to Regressed during day 1 when post-deploy OOMKills appear", async () => {
    const oomSpy: SpyInstance<
      typeof CostOptimizationFixWatch.measureOomKillCount
    > = jest
      .spyOn(CostOptimizationFixWatch, "measureOomKillCount")
      .mockResolvedValue(2);
    const fullMeasureSpy: SpyInstance<
      typeof CostOptimizationFixWatch.measureWindow
    > = jest.spyOn(CostOptimizationFixWatch, "measureWindow");

    // 12:00 UTC is top of hour (minute < CHECK_EVERY_MINUTES) and 2h after deploy -> fails fast.
    const topOfHourRun: VerifierRun = {
      now: new Date("2026-10-10T14:02:00.000Z"),
      tokens: new Map<string, string | null>(),
      failedCompares: new Set<string>(),
    };

    await CostOptimizationFixWatch.verify(
      makeWatchingFix(makeSavedK8sBaseline()),
      topOfHourRun,
    );

    expect(oomSpy).toHaveBeenCalledTimes(1);
    expect(fullMeasureSpy).not.toHaveBeenCalled();
    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Regressed,
    );
    expect(String(lastVerdict()["productionSummary"])).toContain("2 OOMKills");
  });

  test("verifies realized savings when cost drops and all reliability guardrails stay clean", async () => {
    jest.spyOn(CostOptimizationFixWatch, "measureWindow").mockResolvedValue({
      monthlyCostUsd: 240,
      cpuRequestCores: 1,
      memoryRequestBytes: 2 * GIB,
      costSampleCount: 24,
      oomKillCount: 0,
      cpuThrottlingPercent: 3,
      cpuThrottlingSamples: 80,
      p99LatencyMs: 125,
      latencySpanCount: 400,
    });

    await CostOptimizationFixWatch.verify(
      makeWatchingFix(makeSavedK8sBaseline()),
      runAtHours(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Verified,
    );
    expect(String(lastVerdict()["productionSummary"])).toContain(
      "Verified savings",
    );
    expect(String(lastVerdict()["productionSummary"])).toContain("40%");
  });

  test("regresses when cost drops BUT OOMKills spike", async () => {
    jest.spyOn(CostOptimizationFixWatch, "measureWindow").mockResolvedValue({
      monthlyCostUsd: 200,
      cpuRequestCores: 1,
      memoryRequestBytes: 2 * GIB,
      costSampleCount: 24,
      oomKillCount: 3,
      cpuThrottlingPercent: 2,
      cpuThrottlingSamples: 80,
      p99LatencyMs: 120,
      latencySpanCount: 400,
    });

    await CostOptimizationFixWatch.verify(
      makeWatchingFix(makeSavedK8sBaseline()),
      runAtHours(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Regressed,
    );
    expect(String(lastVerdict()["productionSummary"])).toContain("3 OOMKills");
  });

  test("regresses when cost drops BUT CPU throttling spikes", async () => {
    jest.spyOn(CostOptimizationFixWatch, "measureWindow").mockResolvedValue({
      monthlyCostUsd: 210,
      cpuRequestCores: 1,
      memoryRequestBytes: 2 * GIB,
      costSampleCount: 24,
      oomKillCount: 0,
      cpuThrottlingPercent: 28,
      cpuThrottlingSamples: 80,
      p99LatencyMs: 130,
      latencySpanCount: 400,
    });

    await CostOptimizationFixWatch.verify(
      makeWatchingFix(makeSavedK8sBaseline()),
      runAtHours(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Regressed,
    );
    expect(String(lastVerdict()["productionSummary"])).toContain(
      "CPU throttling spiked",
    );
  });

  test("regresses when cost drops BUT p99 latency regresses", async () => {
    jest.spyOn(CostOptimizationFixWatch, "measureWindow").mockResolvedValue({
      monthlyCostUsd: 210,
      cpuRequestCores: 1,
      memoryRequestBytes: 2 * GIB,
      costSampleCount: 24,
      oomKillCount: 0,
      cpuThrottlingPercent: 3,
      cpuThrottlingSamples: 80,
      p99LatencyMs: 260,
      latencySpanCount: 400,
    });

    await CostOptimizationFixWatch.verify(
      makeWatchingFix(makeSavedK8sBaseline()),
      runAtHours(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Regressed,
    );
    expect(String(lastVerdict()["productionSummary"])).toContain(
      "p99 latency regressed",
    );
  });

  test("regresses when savings do not materialize (cost stays flat)", async () => {
    jest.spyOn(CostOptimizationFixWatch, "measureWindow").mockResolvedValue({
      monthlyCostUsd: 400,
      cpuRequestCores: 2,
      memoryRequestBytes: 4 * GIB,
      costSampleCount: 24,
      oomKillCount: 0,
      cpuThrottlingPercent: 2,
      cpuThrottlingSamples: 80,
      p99LatencyMs: 120,
      latencySpanCount: 400,
    });

    await CostOptimizationFixWatch.verify(
      makeWatchingFix(makeSavedK8sBaseline()),
      runAtHours(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Regressed,
    );
    expect(String(lastVerdict()["productionSummary"])).toContain(
      "Cost savings were not realized",
    );
  });

  test("honors FixProductionSideEffectGuard downgrade on collateral service errors", async () => {
    jest.spyOn(CostOptimizationFixWatch, "measureWindow").mockResolvedValue({
      monthlyCostUsd: 220,
      costSampleCount: 24,
      oomKillCount: 0,
      cpuThrottlingPercent: 2,
      cpuThrottlingSamples: 80,
      p99LatencyMs: 120,
      latencySpanCount: 400,
    });
    jest.spyOn(FixProductionSideEffectGuard, "guardVerdict").mockResolvedValue({
      status: FixProductionStatus.Regressed,
      summary: "Collateral error rate spiked after deploy.",
    });

    await CostOptimizationFixWatch.verify(
      makeWatchingFix(makeSavedK8sBaseline()),
      runAtHours(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Regressed,
    );
    expect(String(lastVerdict()["productionSummary"])).toContain(
      "Collateral error rate spiked",
    );
  });

  test("enforces tenant isolation: rejects AIRun belonging to another project", async () => {
    runRow = {
      _id: RUN_ID.toString(),
      projectId: OTHER_PROJECT_ID,
      codeFixTaskType: CodeFixTaskType.FixCostOptimization,
      taskContext: { costOptimizationFix: makeK8sTaskContext() },
    };

    await CostOptimizationFixWatch.verify(makeFix(), runAtHours(1));

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Unverifiable,
    );
    expect(String(lastVerdict()["productionSummary"])).toContain(
      "no longer exists",
    );
  });

  test("settles thin baseline as Unverifiable without waiting for deploy", async () => {
    jest.spyOn(CostOptimizationFixWatch, "measureWindow").mockResolvedValue({
      monthlyCostUsd: 400,
      costSampleCount: 1, // < 4 required for K8s
      oomKillCount: 0,
    });

    await CostOptimizationFixWatch.verify(makeFix(), runAtHours(1));

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Unverifiable,
    );
    expect(String(lastVerdict()["productionSummary"])).toContain(
      "too few to establish a cost baseline",
    );
  });

  test("measures Kubernetes allocation + optional guardrails and fails open if optional telemetry throws", async () => {
    jest
      .spyOn(KubernetesCostAllocationService, "executeQuery")
      .mockResolvedValue({
        json: async () => {
          return {
            data: [
              {
                sampleCnt: 24,
                avgCpuReq: 1,
                avgRamReq: 2 * GIB,
                computeCost: 12,
                sumTotalCost: 12,
              },
            ],
          };
        },
      } as never);
    jest
      .spyOn(MetricService, "executeQuery")
      .mockRejectedValue(new Error("cAdvisor metrics unavailable"));
    jest
      .spyOn(LogService, "executeQuery")
      .mockRejectedValue(new Error("Logs table timeout"));
    jest
      .spyOn(FixProductionTelemetry, "measureLatency")
      .mockRejectedValue(new Error("Spans unavailable"));

    const target: CostOptimizationTarget = {
      kind: CostOptimizationBaselineKind.KubernetesWorkload,
      targetName: "checkout-api",
      kubernetesClusterId: CLUSTER_ID,
      namespace: "production",
      controllerName: "checkout-api",
      containerName: "api",
      serviceId: SERVICE_ID,
      expectedSavingsPercent: 40,
    };

    const measure: CostOptimizationMeasure =
      await CostOptimizationFixWatch.measureWindow({
        projectId: PROJECT_ID,
        target,
        from: new Date("2026-10-10T00:00:00.000Z"),
        to: new Date("2026-10-11T00:00:00.000Z"),
      });

    expect(measure.costSampleCount).toBe(24);
    expect(measure.cpuRequestCores).toBe(1);
    expect(measure.memoryRequestBytes).toBe(2 * GIB);
    expect(measure.monthlyCostUsd).toBeCloseTo(12 * (730 / 24), 2);
    // Optional guardrails failed open cleanly.
    expect(measure.oomKillCount).toBe(0);
    expect(measure.cpuThrottlingPercent).toBeUndefined();
    expect(measure.p99LatencyMs).toBeUndefined();
  });

  test("measures CloudResource spend via CloudCostService and verifies savings", async () => {
    jest.spyOn(CloudCostService, "executeQuery").mockResolvedValue({
      json: async () => {
        return {
          data: [{ dayCnt: 2, sumCost: 12 }],
        };
      },
    } as never);
    jest.spyOn(MetricService, "executeQuery").mockResolvedValue({
      json: async () => {
        return { data: [] };
      },
    } as never);
    jest.spyOn(LogService, "executeQuery").mockResolvedValue({
      json: async () => {
        return { data: [] };
      },
    } as never);

    const target: CostOptimizationTarget = {
      kind: CostOptimizationBaselineKind.CloudResource,
      targetName: "prod-api-asg",
      cloudAccountId: CLOUD_ACCOUNT_ID,
      resourceId: "i-0abc1234567890",
      expectedSavingsPercent: 35,
    };

    const measure: CostOptimizationMeasure =
      await CostOptimizationFixWatch.measureWindow({
        projectId: PROJECT_ID,
        target,
        from: new Date("2026-10-10T00:00:00.000Z"),
        to: new Date("2026-10-12T00:00:00.000Z"),
      });

    expect(measure.costSampleCount).toBe(2);
    // $12 over 48 hours -> $12 * (730 / 48) = $182.50/mo
    expect(measure.monthlyCostUsd).toBeCloseTo(182.5, 2);
  });

  test("resolves serviceId by serviceName scoped to the fix's own project", async () => {
    const findServiceSpy: SpyInstance<typeof ServiceService.findOneBy> = jest
      .spyOn(ServiceService, "findOneBy")
      .mockResolvedValue({ id: SERVICE_ID, name: "checkout-api" } as never);

    runRow = {
      _id: RUN_ID.toString(),
      projectId: PROJECT_ID,
      codeFixTaskType: CodeFixTaskType.FixCostOptimization,
      taskContext: {
        costOptimizationFix: makeK8sTaskContext({
          serviceId: undefined,
          serviceName: "checkout-api",
        }),
      },
    };

    const target: CostOptimizationTarget | FixProductionVerdict =
      await CostOptimizationFixWatch.readTarget(makeFix());

    expect("status" in target).toBe(false);
    expect((target as CostOptimizationTarget).serviceId?.toString()).toBe(
      SERVICE_ID.toString(),
    );
    expect(findServiceSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        query: { projectId: PROJECT_ID, name: "checkout-api" },
      }),
    );
  });
});

describe("CostOptimizationTaskTrigger & safety headroom floors", () => {
  test("clamps recommended CPU and memory upward to observed peak + headroom floor", () => {
    const res: SafetyHeadroomFloorResult = computeSafetyHeadroomFloors({
      currentCpuCores: 2,
      recommendedCpuCores: 0.4, // dangerously below 0.6 * 1.25 = 0.75
      observedCpuP95Cores: 0.6,
      currentMemoryBytes: 4 * GIB,
      recommendedMemoryBytes: 0.5 * GIB, // dangerously below 1Gi * 1.25 = 1.25Gi
      observedMemoryPeakBytes: GIB,
    });

    expect(res.cpuClampedToFloor).toBe(true);
    expect(res.recommendedCpuCores).toBeCloseTo(0.75, 4);
    expect(res.safetyFloorCpuCores).toBeCloseTo(0.75, 4);
    expect(res.memoryClampedToFloor).toBe(true);
    expect(res.recommendedMemoryBytes).toBe(1.25 * GIB);
    expect(res.safetyFloorMemoryBytes).toBe(1.25 * GIB);
    expect(res.headroomPercent).toBe(25);
    expect(res.hasActionableCpuReduction).toBe(true);
    expect(res.hasActionableMemoryReduction).toBe(true);
  });

  test("buildKubernetesTaskContext returns null if safety floor eliminates all reduction", () => {
    const rec: RightSizingRecommendation = {
      namespace: "production",
      controllerKind: "Deployment",
      controllerName: "checkout-api",
      containerName: "api",
      cpu: {
        current: 1,
        recommended: 0.8,
        observedDemand: 0.9, // 0.9 * 1.25 = 1.13 > current 1.0 -> no safe cut!
        verdict: RightSizingVerdict.Overprovisioned,
        costDeltaInWindow: -5,
      },
      memory: {
        current: 2 * GIB,
        recommended: 2 * GIB,
        observedDemand: 1.6 * GIB,
        verdict: RightSizingVerdict.Optimal,
        costDeltaInWindow: 0,
      },
      costInWindow: 20,
      estimatedMonthlySavings: 10,
      estimatedMonthlyIncrease: 0,
      sampleCount: 48,
    };

    expect(buildKubernetesTaskContext({ recommendation: rec })).toBeNull();
  });

  test("getCostOptimizationFixTaskContext rejects invalid contexts and strips non-http URLs", () => {
    expect(getCostOptimizationFixTaskContext(null)).toBeNull();
    expect(
      getCostOptimizationFixTaskContext({
        targetKind: CostOptimizationTargetKind.KubernetesWorkload,
        resourceName: "api",
        request: "Resize",
        sizing: {}, // missing recommended sizing
      }),
    ).toBeNull();

    const parsed: CostOptimizationFixTaskContext | null =
      getCostOptimizationFixTaskContext(
        makeK8sTaskContext({ recommendationUrl: "javascript:alert(1)" }),
      );
    expect(parsed).not.toBeNull();
    expect(parsed!.recommendationUrl).toBeUndefined();
  });

  test("triggerKubernetesRightSizingFix locates GitOps repo via DeclaredCodeOwner and queues AIRun", async () => {
    const candidate: DeclaredCodeOwnerCandidate = {
      repository: {
        id: REPO_ID_A.toString(),
        name: "gitops-infra",
        organizationName: "acme",
        repositoryName: "gitops-infra",
        mainBranchName: "main",
      } as never,
      reason: DeclaredCodeOwnerReason.HasNamedFile,
      matchedPaths: ["charts/checkout-api/values-prod.yaml"],
      score: 65,
    };

    jest
      .spyOn(DeclaredCodeOwner, "findGitOpsCandidates")
      .mockResolvedValue([candidate]);
    const enqueueSpy: SpyInstance<
      typeof SubjectCodeFixRun.enqueueSubjectCodeFixRun
    > = jest
      .spyOn(SubjectCodeFixRun, "enqueueSubjectCodeFixRun")
      .mockResolvedValue({ id: RUN_ID } as AIRun);

    const rec: RightSizingRecommendation = {
      namespace: "production",
      controllerKind: "Deployment",
      controllerName: "checkout-api",
      containerName: "api",
      cpu: {
        current: 2,
        recommended: 0.5,
        observedDemand: 0.4,
        verdict: RightSizingVerdict.Overprovisioned,
        costDeltaInWindow: -10,
      },
      memory: {
        current: 4 * GIB,
        recommended: GIB,
        observedDemand: 0.75 * GIB,
        verdict: RightSizingVerdict.Overprovisioned,
        costDeltaInWindow: -10,
      },
      costInWindow: 40,
      estimatedMonthlySavings: 180,
      estimatedMonthlyIncrease: 0,
      sampleCount: 48,
    };

    const result: CostOptimizationTriggerResult =
      await CostOptimizationTaskTrigger.triggerKubernetesRightSizingFix({
        projectId: PROJECT_ID,
        recommendation: rec,
        kubernetesClusterId: CLUSTER_ID.toString(),
        clusterName: "prod-us-east",
        baselineMonthlyCostUsd: 400,
        userId: USER_ID,
      });

    expect(result.queued).toBe(true);
    if (result.queued) {
      expect(result.codeRepositoryId.toString()).toBe(REPO_ID_A.toString());
      expect(result.matchedPaths).toEqual([
        "charts/checkout-api/values-prod.yaml",
      ]);
      expect(result.taskContext.sizing.safetyFloorCpuCores).toBeCloseTo(0.5, 4);
      expect(result.taskContext.sizing.recommendedCpuCores).toBeCloseTo(0.5, 4);
    }

    expect(enqueueSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PROJECT_ID,
        taskType: CodeFixTaskType.FixCostOptimization,
        codeRepositoryId: REPO_ID_A,
        userId: USER_ID,
      }),
    );
  });

  test("triggerKubernetesRightSizingFix fails closed when two GitOps repos tie ambiguously", async () => {
    const tied: Array<DeclaredCodeOwnerCandidate> = [
      {
        repository: { id: REPO_ID_A.toString(), name: "infra-a" } as never,
        reason: DeclaredCodeOwnerReason.HasNamedFile,
        matchedPaths: ["apps/checkout-api/values.yaml"],
        score: 65,
      },
      {
        repository: { id: REPO_ID_B.toString(), name: "infra-b" } as never,
        reason: DeclaredCodeOwnerReason.HasNamedFile,
        matchedPaths: ["apps/checkout-api/values.yaml"],
        score: 65,
      },
    ];

    jest
      .spyOn(DeclaredCodeOwner, "findGitOpsCandidates")
      .mockResolvedValue(tied);
    const enqueueSpy: SpyInstance<
      typeof SubjectCodeFixRun.enqueueSubjectCodeFixRun
    > = jest.spyOn(SubjectCodeFixRun, "enqueueSubjectCodeFixRun");

    const rec: RightSizingRecommendation = {
      namespace: "production",
      controllerKind: "Deployment",
      controllerName: "checkout-api",
      containerName: "api",
      cpu: {
        current: 2,
        recommended: 0.5,
        observedDemand: 0.4,
        verdict: RightSizingVerdict.Overprovisioned,
        costDeltaInWindow: -10,
      },
      memory: {
        current: 2 * GIB,
        recommended: 2 * GIB,
        observedDemand: 1.5 * GIB,
        verdict: RightSizingVerdict.Optimal,
        costDeltaInWindow: 0,
      },
      costInWindow: 30,
      estimatedMonthlySavings: 100,
      estimatedMonthlyIncrease: 0,
      sampleCount: 48,
    };

    const result: CostOptimizationTriggerResult =
      await CostOptimizationTaskTrigger.triggerKubernetesRightSizingFix({
        projectId: PROJECT_ID,
        recommendation: rec,
      });

    expect(result).toEqual({ queued: false, reason: "ambiguous-repository" });
    expect(enqueueSpy).not.toHaveBeenCalled();
  });

  test("triggerCloudResourceRightSizingFix locates Terraform repo via DeclaredCodeOwner and queues AIRun", async () => {
    const tfCandidate: DeclaredCodeOwnerCandidate = {
      repository: {
        id: REPO_ID_B.toString(),
        name: "cloud-terraform",
        organizationName: "acme",
        repositoryName: "cloud-terraform",
      } as never,
      reason: DeclaredCodeOwnerReason.HasNamedFile,
      matchedPaths: ["envs/prod/api-asg.tf"],
      score: 65,
    };

    jest
      .spyOn(DeclaredCodeOwner, "findCandidates")
      .mockResolvedValue([tfCandidate]);
    const enqueueSpy: SpyInstance<
      typeof SubjectCodeFixRun.enqueueSubjectCodeFixRun
    > = jest
      .spyOn(SubjectCodeFixRun, "enqueueSubjectCodeFixRun")
      .mockResolvedValue({ id: RUN_ID } as AIRun);

    const ctx: CostOptimizationFixTaskContext | null =
      buildCloudResourceTaskContext({
        resourceName: "api-asg",
        resourceId: "i-0abc1234",
        currentInstanceType: "m6i.2xlarge",
        recommendedInstanceType: "m6i.xlarge",
        baselineMonthlyCostUsd: 500,
        estimatedMonthlySavingsUsd: 250,
      });
    expect(ctx?.expectedSavingsPercent).toBe(50);

    const result: CostOptimizationTriggerResult =
      await CostOptimizationTaskTrigger.triggerCloudResourceRightSizingFix({
        projectId: PROJECT_ID,
        resourceName: "api-asg",
        resourceId: "i-0abc1234",
        resourceType: "AWS EC2 Instance",
        provider: "aws",
        region: "us-east-1",
        cloudAccountId: CLOUD_ACCOUNT_ID.toString(),
        currentInstanceType: "m6i.2xlarge",
        recommendedInstanceType: "m6i.xlarge",
        baselineMonthlyCostUsd: 500,
        estimatedMonthlySavingsUsd: 250,
        tags: { "managed-by": "terraform" },
        managedAsCode: "Terraform",
      });

    expect(result.queued).toBe(true);
    if (result.queued) {
      expect(result.codeRepositoryId.toString()).toBe(REPO_ID_B.toString());
      expect(result.matchedPaths).toEqual(["envs/prod/api-asg.tf"]);
      expect(result.taskContext.sizing.recommendedInstanceType).toBe(
        "m6i.xlarge",
      );
    }
    expect(enqueueSpy).toHaveBeenCalledTimes(1);
  });

  test("rejects explicit repository ID not accessible in this project (tenant boundary)", async () => {
    jest.spyOn(DeclaredCodeOwner, "findGitOpsCandidates").mockResolvedValue([
      {
        repository: { id: REPO_ID_A.toString(), name: "own-repo" } as never,
        reason: DeclaredCodeOwnerReason.HasNamedFile,
        matchedPaths: ["charts/api/values.yaml"],
        score: 65,
      },
    ]);

    const res: CostOptimizationOwnerResolution =
      await CostOptimizationTaskTrigger.resolveKubernetesOwner({
        projectId: PROJECT_ID,
        controllerKind: "Deployment",
        controllerName: "checkout-api",
        namespace: "production",
        explicitCodeRepositoryId: REPO_ID_B, // not in project's resolvable repos
      });

    expect(res).toEqual({
      matched: false,
      reason: "repository-not-accessible",
    });
  });
});
