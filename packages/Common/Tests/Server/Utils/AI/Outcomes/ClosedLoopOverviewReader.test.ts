import AIAgentTaskPullRequest from "../../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIRun from "../../../../../Models/DatabaseModels/AIRun";
import CodeRepository from "../../../../../Models/DatabaseModels/CodeRepository";
import Project from "../../../../../Models/DatabaseModels/Project";
import Runner from "../../../../../Models/DatabaseModels/Runner";
import ServiceLevelObjective from "../../../../../Models/DatabaseModels/ServiceLevelObjective";
import GlobalCache from "../../../../../Server/Infrastructure/GlobalCache";
import AIAgentTaskPullRequestService, {
  AIFixOutcomeStats,
} from "../../../../../Server/Services/AIAgentTaskPullRequestService";
import AIInsightService from "../../../../../Server/Services/AIInsightService";
import AIRunService from "../../../../../Server/Services/AIRunService";
import AutoRemediationRuleService from "../../../../../Server/Services/AutoRemediationRuleService";
import ProjectService from "../../../../../Server/Services/ProjectService";
import RunnerService from "../../../../../Server/Services/RunnerService";
import ServiceLevelObjectiveService from "../../../../../Server/Services/ServiceLevelObjectiveService";
import SelectPermission from "../../../../../Server/Types/Database/Permissions/SelectPermission";
import APIKeyAccessPermission from "../../../../../Server/Utils/APIKey/AccessPermission";
import UserPermissionUtil from "../../../../../Server/Utils/UserPermission/UserPermission";
import AutoMergeEligibilityGate from "../../../../../Server/Utils/AI/CodeFix/AutoMergeEligibilityGate";
import CodeRepositoryLessonStore, {
  createInMemoryLessonStorageBackend,
} from "../../../../../Server/Utils/AI/CodeFix/CodeRepositoryLessonStore";
import CodeTaskAccess from "../../../../../Server/Utils/AI/CodeTask/CodeTaskAccess";
import ClosedLoopOverviewReader, {
  CLOSED_LOOP_AUTONOMY_PERMISSION_DENIED_MESSAGE,
  buildAutonomyLaneSummary,
  canManageProjectAutonomy,
  deriveSandboxSummary,
} from "../../../../../Server/Utils/AI/Outcomes/ClosedLoopOverviewReader";
import UnifiedApprovalService from "../../../../../Server/Utils/Approval/UnifiedApprovalService";
import PolicyGatewayService from "../../../../../Server/Utils/Policy/PolicyGatewayService";
import {
  AutonomyDemotionRecord,
  AutonomyProjectOptInConfig,
  AutonomyRepositoryOptInConfig,
  AutonomyTrustLevel,
} from "../../../../../Types/AI/AutonomyTrustLevel";
import {
  ClosedLoopAutonomyAdjustmentResponse,
  ClosedLoopAutonomyLaneSummary,
  ClosedLoopOverviewData,
} from "../../../../../Types/AI/ClosedLoopOverview";
import CodeFixTaskType from "../../../../../Types/AI/CodeFixTaskType";
import {
  CodeRepositoryLessonCategory,
  CodeRepositoryLessonSource,
} from "../../../../../Types/AI/CodeRepositoryLesson";
import FixProductionCheck from "../../../../../Types/AI/FixProductionCheck";
import FixProductionStatus from "../../../../../Types/AI/FixProductionStatus";
import FixPullRequestCiStatus from "../../../../../Types/AI/FixPullRequestCiStatus";
import {
  UnifiedApprovalEngine,
  UnifiedApprovalRiskLevel,
  UnifiedApprovalStatus,
  buildUnifiedApprovalId,
  createEmptyCountsByEngine,
} from "../../../../../Types/Approval/UnifiedApproval";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import PullRequestState from "../../../../../Types/CodeRepository/PullRequestState";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../../../Types/Exception/NotAuthorizedException";
import NotFoundException from "../../../../../Types/Exception/NotFoundException";
import PaymentRequiredException from "../../../../../Types/Exception/PaymentRequiredException";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../../../Types/Permission";
import { PolicyDecisionEffect } from "../../../../../Types/Policy/PolicyGateway";
import PositiveNumber from "../../../../../Types/PositiveNumber";
import {
  GLOBAL_RUNNER_SANDBOX_HOST_INFO_KEY,
  GlobalRunnerStepNetwork,
  GlobalRunnerStepUser,
} from "../../../../../Types/Runner/GlobalRunnerSandbox";
import UserType from "../../../../../Types/UserType";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const USER_ID: ObjectID = new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
const REPO_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");
const OTHER_REPO_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const FIXED_NOW: Date = new Date("2026-12-07T18:00:00.000Z");

function buildProps(data?: {
  projectId?: ObjectID | undefined;
  userId?: ObjectID | undefined;
  userType?: UserType | undefined;
  permissions?: Array<Permission> | undefined;
  isReadOnlyCredential?: boolean | undefined;
  isMasterAdmin?: boolean | undefined;
}): DatabaseCommonInteractionProps {
  const projectId: ObjectID = data?.projectId || PROJECT_ID;
  const permissions: Array<Permission> = data?.permissions || [
    Permission.ProjectAdmin,
  ];
  const rows: Array<UserPermission> = permissions.map(
    (permission: Permission): UserPermission => {
      return {
        _type: "UserPermission",
        permission,
        labelIds: [],
      };
    },
  );
  const tenantAccess: UserTenantAccessPermission = {
    _type: "UserTenantAccessPermission",
    projectId,
    permissions: rows,
  };

  return {
    tenantId: projectId,
    userId: data && "userId" in data ? data.userId : USER_ID,
    userType: data?.userType || UserType.User,
    userTenantAccessPermission: {
      [projectId.toString()]: tenantAccess,
    },
    ...(data?.isReadOnlyCredential ? { isReadOnlyCredential: true } : {}),
    ...(data?.isMasterAdmin ? { isMasterAdmin: true } : {}),
  };
}

function makeEmptyOutcomeStats(
  overrides?: Partial<AIFixOutcomeStats>,
): AIFixOutcomeStats {
  const emptyCheck: Record<
    FixProductionCheck,
    { verified: number; regressed: number; unverifiable: number }
  > = {
    [FixProductionCheck.Exception]: {
      verified: 0,
      regressed: 0,
      unverifiable: 0,
    },
    [FixProductionCheck.Performance]: {
      verified: 0,
      regressed: 0,
      unverifiable: 0,
    },
    [FixProductionCheck.Recurrence]: {
      verified: 0,
      regressed: 0,
      unverifiable: 0,
    },
    [FixProductionCheck.Telemetry]: {
      verified: 0,
      regressed: 0,
      unverifiable: 0,
    },
    [FixProductionCheck.TelemetryLeak]: {
      verified: 0,
      regressed: 0,
      unverifiable: 0,
    },
    [FixProductionCheck.StoreConfiguration]: {
      verified: 0,
      regressed: 0,
      unverifiable: 0,
    },
    [FixProductionCheck.Profile]: {
      verified: 0,
      regressed: 0,
      unverifiable: 0,
    },
    [FixProductionCheck.LogPattern]: {
      verified: 0,
      regressed: 0,
      unverifiable: 0,
    },
    [FixProductionCheck.MetricHealth]: {
      verified: 0,
      regressed: 0,
      unverifiable: 0,
    },
    [FixProductionCheck.RumUx]: { verified: 0, regressed: 0, unverifiable: 0 },
    [FixProductionCheck.CostOptimization]: {
      verified: 0,
      regressed: 0,
      unverifiable: 0,
    },
    [FixProductionCheck.LlmQuality]: {
      verified: 0,
      regressed: 0,
      unverifiable: 0,
    },
  };

  return {
    total: 0,
    open: 0,
    merged: 0,
    closedUnmerged: 0,
    acceptanceRatePercent: null,
    verifiedGreen: 0,
    verifiedGreenRatePercent: null,
    verifiedInProduction: 0,
    regressedInProduction: 0,
    productionByCheck: emptyCheck,
    ...overrides,
  };
}

function makeVerifiedPullRequests(data: {
  count: number;
  projectId?: ObjectID | undefined;
  codeRepositoryId?: ObjectID | undefined;
  taskType?: CodeFixTaskType | undefined;
  startHoursAgo?: number | undefined;
}): {
  prs: Array<AIAgentTaskPullRequest>;
  runs: Array<AIRun>;
} {
  const projectId: ObjectID = data.projectId || PROJECT_ID;
  const repoId: ObjectID = data.codeRepositoryId || REPO_ID;
  const taskType: CodeFixTaskType =
    data.taskType || CodeFixTaskType.ImproveLogging;
  const startHoursAgo: number = data.startHoursAgo ?? 240;

  const prs: Array<AIAgentTaskPullRequest> = [];
  const runs: Array<AIRun> = [];

  for (let i: number = 0; i < data.count; i++) {
    const runId: ObjectID = ObjectID.generate();
    const prId: ObjectID = ObjectID.generate();
    const ts: Date = new Date(
      FIXED_NOW.getTime() - (startHoursAgo - i * 4) * 60 * 60 * 1000,
    );

    const run: AIRun = new AIRun(runId);
    run.projectId = projectId;
    run.codeFixTaskType = taskType;
    runs.push(run);

    const pr: AIAgentTaskPullRequest = new AIAgentTaskPullRequest(prId);
    pr.projectId = projectId;
    pr.codeRepositoryId = repoId;
    pr.aiRunId = runId;
    pr.pullRequestNumber = 100 + i;
    pr.pullRequestState = PullRequestState.Merged;
    pr.ciStatus = FixPullRequestCiStatus.Green;
    pr.productionStatus = FixProductionStatus.Verified;
    pr.createdAt = ts;
    pr.mergedAt = ts;
    pr.productionStatusAt = ts;
    prs.push(pr);
  }

  return { prs, runs };
}

function makeRepo(
  id: ObjectID = REPO_ID,
  options?: { productionReview?: boolean | undefined },
): CodeRepository {
  const repo: CodeRepository = new CodeRepository(id);
  repo.projectId = PROJECT_ID;
  repo.name = "api-service";
  repo.isProductionReviewEnabled = options?.productionReview === true;
  return repo;
}

describe("ClosedLoopOverviewReader", () => {
  let cacheStore: Map<string, JSONObject>;

  beforeEach(() => {
    cacheStore = new Map<string, JSONObject>();
    AutoMergeEligibilityGate.resetForTests();
    PolicyGatewayService.resetForTests();
    CodeRepositoryLessonStore.setStorageBackendForTests(
      createInMemoryLessonStorageBackend(),
    );

    jest
      .spyOn(GlobalCache, "getJSONObject")
      .mockImplementation(
        async (namespace: string, key: string): Promise<JSONObject | null> => {
          return cacheStore.get(`${namespace}:${key}`) || null;
        },
      );
    jest
      .spyOn(GlobalCache, "setJSON")
      .mockImplementation(
        async (
          namespace: string,
          key: string,
          value: JSONObject,
        ): Promise<void> => {
          cacheStore.set(`${namespace}:${key}`, value);
        },
      );
    jest
      .spyOn(GlobalCache, "deleteKey")
      .mockImplementation(
        async (namespace: string, key: string): Promise<void> => {
          cacheStore.delete(`${namespace}:${key}`);
        },
      );

    // Safe default mocks for all dependencies (overridden per test).
    jest
      .spyOn(UnifiedApprovalService, "listPendingApprovals")
      .mockResolvedValue({
        items: [],
        totalCount: 0,
        countsByEngine: createEmptyCountsByEngine(),
        degradedEngines: [],
      });
    jest
      .spyOn(AIInsightService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));
    jest
      .spyOn(AIAgentTaskPullRequestService, "getOutcomeStats")
      .mockResolvedValue(makeEmptyOutcomeStats());
    jest.spyOn(AIAgentTaskPullRequestService, "findBy").mockResolvedValue([]);
    jest.spyOn(AIRunService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(CodeTaskAccess, "listReadableRepositories")
      .mockResolvedValue([makeRepo()]);
    jest
      .spyOn(CodeTaskAccess, "findReadableRepository")
      .mockResolvedValue(makeRepo());
    jest.spyOn(CodeTaskAccess, "canAskInRepository").mockResolvedValue(false);
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      id: PROJECT_ID,
      enableAi: true,
    } as Project);
    jest.spyOn(ServiceLevelObjectiveService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(AutoRemediationRuleService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));
    jest.spyOn(RunnerService, "findBy").mockResolvedValue([]);
  });

  afterEach(() => {
    CodeRepositoryLessonStore.setStorageBackendForTests(null);
    AutoMergeEligibilityGate.resetForTests();
    PolicyGatewayService.resetForTests();
    jest.restoreAllMocks();
  });

  describe("pure helpers", () => {
    test("canManageProjectAutonomy allows owners/admins/EditProject and blocks viewers or read-only credentials", () => {
      expect(
        canManageProjectAutonomy(
          buildProps({ permissions: [Permission.ProjectOwner] }),
          PROJECT_ID,
        ),
      ).toBe(true);
      expect(
        canManageProjectAutonomy(
          buildProps({ permissions: [Permission.ProjectAdmin] }),
          PROJECT_ID,
        ),
      ).toBe(true);
      expect(
        canManageProjectAutonomy(
          buildProps({ permissions: [Permission.EditProject] }),
          PROJECT_ID,
        ),
      ).toBe(true);
      expect(
        canManageProjectAutonomy(
          buildProps({ permissions: [Permission.ProjectMember] }),
          PROJECT_ID,
        ),
      ).toBe(false);
      expect(
        canManageProjectAutonomy(
          buildProps({
            permissions: [Permission.ProjectOwner],
            isReadOnlyCredential: true,
          }),
          PROJECT_ID,
        ),
      ).toBe(false);
    });

    test("deriveSandboxSummary distinguishes container, gVisor, host, mixed, JS sandbox, unconfigured, and unknown", () => {
      expect(deriveSandboxSummary([])).toEqual({
        sandboxMode: "unconfigured",
        sandboxRuntimeLabel: "Not configured",
      });

      const gvisorRunner: Runner = new Runner();
      gvisorRunner.hostInfo = { codeAgentSandbox: { mode: "gvisor" } };
      expect(deriveSandboxSummary([gvisorRunner])).toEqual({
        sandboxMode: "isolated-container",
        sandboxRuntimeLabel: "gVisor",
      });

      const hostRunner: Runner = new Runner();
      hostRunner.hostInfo = { codeAgentSandbox: { mode: "host" } };
      expect(deriveSandboxSummary([gvisorRunner, hostRunner])).toEqual({
        sandboxMode: "host",
        sandboxRuntimeLabel: "Mixed (gVisor and Host)",
      });

      const jsIsolatedRunner: Runner = new Runner();
      jsIsolatedRunner.hostInfo = {
        [GLOBAL_RUNNER_SANDBOX_HOST_INFO_KEY]: {
          user: GlobalRunnerStepUser.OwnUser,
          network: GlobalRunnerStepNetwork.None,
        },
      };
      expect(deriveSandboxSummary([jsIsolatedRunner])).toEqual({
        sandboxMode: "isolated-container",
        sandboxRuntimeLabel: "Isolated Runner",
      });

      const silentRunner: Runner = new Runner();
      silentRunner.hostInfo = {};
      expect(deriveSandboxSummary([silentRunner])).toEqual({
        sandboxMode: "unknown",
        sandboxRuntimeLabel: "Runner reported no sandbox status",
      });
    });

    // Runners that could not be read say nothing of a sandbox (#13507).
    test("deriveSandboxSummary leaves the sandbox of Runners that could not be read unknown, never Not configured", () => {
      expect(deriveSandboxSummary(null)).toEqual({
        sandboxMode: null,
        sandboxRuntimeLabel: null,
      });
    });

    test("buildAutonomyLaneSummary caps activeLevel below Level 3 when not opted in and respects laneCap", () => {
      const lane: ClosedLoopAutonomyLaneSummary = buildAutonomyLaneSummary({
        evaluation: {
          projectId: PROJECT_ID.toString(),
          codeRepositoryId: REPO_ID.toString(),
          taskType: CodeFixTaskType.ImproveLogging,
          earnedLevel: AutonomyTrustLevel.AutoMergeCanary,
          earnedLevelLabel: "Level 3: Policy-Gated Auto-Merge into Canary",
          rawLevelBeforeDemotion: AutonomyTrustLevel.AutoMergeCanary,
          isDemoted: false,
          activeDemotion: null,
          isAllowlistedTaskType: true,
          metrics: {
            totalPullRequests: 25,
            mergedCount: 25,
            closedUnmergedCount: 0,
            openCount: 0,
            decidedPullRequests: 25,
            acceptanceRate: 1,
            ciGreenCount: 25,
            ciFailedCount: 0,
            ciObservedCount: 25,
            ciGreenRate: 1,
            verifiedCount: 25,
            regressedCount: 0,
            unverifiableCount: 0,
            pendingVerificationCount: 0,
            settledVerificationCount: 25,
            verifiedRate: 1,
            zeroRegressionStreak: 25,
            postDemotionVerifiedStreak: 25,
            lastRegressedAt: null,
          },
          nextLevel: null,
          promotionProgress: null,
          blockingReasonCodes: [],
          blockingReasons: [],
          evaluatedAt: FIXED_NOW.toISOString(),
          lookbackWindowDays: 90,
        },
        isOptedIn: false,
        laneCap: AutonomyTrustLevel.AutoPullRequest,
        canManageAutonomy: true,
      });

      expect(lane.earnedLevel).toBe(AutonomyTrustLevel.AutoMergeCanary);
      expect(lane.activeLevel).toBe(AutonomyTrustLevel.AutoPullRequest);
      expect(lane.isOptedIn).toBe(false);
      expect(lane.canLoosen).toBe(true);
      expect(lane.canTighten).toBe(true);
    });
  });

  describe("readSummary", () => {
    test("aggregates funnel, pending approvals, per-lane earned autonomy, and advanced settings", async () => {
      await CodeRepositoryLessonStore.recordLessons({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        now: FIXED_NOW,
        candidates: [
          {
            category: CodeRepositoryLessonCategory.CodingConvention,
            source: CodeRepositoryLessonSource.ReviewComment,
            summary:
              "Prefer structured logger fields over string interpolation.",
            guidance:
              "Use structured logger fields instead of string interpolation.",
            filePatterns: ["src/api/orders.ts"],
          },
          {
            category: CodeRepositoryLessonCategory.TestPattern,
            source: CodeRepositoryLessonSource.HumanMergedEdit,
            summary: "Assert error statuses in handler tests.",
            guidance:
              "Include negative status assertion in handler unit tests.",
            filePatterns: ["src/api/orders.test.ts"],
          },
        ],
      });

      const { prs, runs } = makeVerifiedPullRequests({
        count: 22,
        taskType: CodeFixTaskType.ImproveLogging,
      });

      jest
        .spyOn(AIInsightService, "countBy")
        .mockResolvedValue(new PositiveNumber(18));
      jest
        .spyOn(AIAgentTaskPullRequestService, "getOutcomeStats")
        .mockResolvedValue(
          makeEmptyOutcomeStats({
            total: 25,
            open: 3,
            merged: 22,
            verifiedInProduction: 20,
            regressedInProduction: 2,
          }),
        );
      jest
        .spyOn(AIAgentTaskPullRequestService, "findBy")
        .mockResolvedValue(prs);
      jest.spyOn(AIRunService, "findBy").mockResolvedValue(runs);
      jest
        .spyOn(CodeTaskAccess, "listReadableRepositories")
        .mockResolvedValue([makeRepo(REPO_ID, { productionReview: true })]);

      jest
        .spyOn(UnifiedApprovalService, "listPendingApprovals")
        .mockResolvedValue({
          items: [
            {
              id: buildUnifiedApprovalId(
                UnifiedApprovalEngine.AutoRemediation,
                "55555555-5555-4555-8555-555555555555",
              ),
              engine: UnifiedApprovalEngine.AutoRemediation,
              sourceRecordId: "55555555-5555-4555-8555-555555555555",
              projectId: PROJECT_ID.toString(),
              title: "Restart degraded payment pods",
              summary: "Error rate exceeded 5% for 5 minutes.",
              riskLevel: UnifiedApprovalRiskLevel.High,
              status: UnifiedApprovalStatus.Pending,
              requiredApprovals: 2,
              receivedApprovals: 1,
              approverUserIds: ["bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"],
              planFingerprint: "abcdef0123456789",
              createdAt: FIXED_NOW.toISOString(),
              deepLinkPath: `/dashboard/${PROJECT_ID.toString()}/incidents/66666666-6666-4666-8666-666666666666`,
              canCurrentUserApprove: true,
            },
          ],
          totalCount: 1,
          countsByEngine: {
            ...createEmptyCountsByEngine(),
            [UnifiedApprovalEngine.AutoRemediation]: 1,
          },
          degradedEngines: [],
        });

      const frozenSlo: ServiceLevelObjective = new ServiceLevelObjective(
        ObjectID.generate(),
      );
      frozenSlo.name = "Checkout API Availability";
      frozenSlo.isEnabled = true;
      frozenSlo.isArchived = false;
      frozenSlo.deploymentsAllowed = false;
      jest
        .spyOn(ServiceLevelObjectiveService, "findBy")
        .mockResolvedValue([frozenSlo]);

      PolicyGatewayService.setProjectRules(PROJECT_ID, [
        {
          id: "rule-1",
          name: "Block Friday deploys",
          effect: PolicyDecisionEffect.RequireApproval,
          enabled: true,
          scope: {},
        },
      ]);
      jest
        .spyOn(AutoRemediationRuleService, "countBy")
        .mockResolvedValue(new PositiveNumber(3));

      const dockerRunner: Runner = new Runner();
      dockerRunner.hostInfo = { codeAgentSandbox: { mode: "docker" } };
      jest.spyOn(RunnerService, "findBy").mockResolvedValue([dockerRunner]);

      const summary: ClosedLoopOverviewData =
        await ClosedLoopOverviewReader.readSummary({
          projectId: PROJECT_ID,
          props: buildProps(),
          now: FIXED_NOW,
        });

      expect(summary.projectId).toBe(PROJECT_ID.toString());
      expect(summary.canManageAutonomy).toBe(true);
      expect(summary.degradedSources).toEqual([]);

      // Pending approvals strip
      expect(summary.pendingApprovals).toHaveLength(1);
      expect(summary.pendingApprovalsTotalCount).toBe(1);
      expect(summary.pendingApprovals[0]?.title).toBe(
        "Restart degraded payment pods",
      );

      // 4-step closed-loop funnel
      expect(summary.funnel).toEqual({
        windowDays: 90,
        detected: 18,
        fixed: 22,
        openFixes: 3,
        verifiedInProduction: 20,
        regressedInProduction: 2,
        lessonsLearned: 2,
        verificationRatePercent: 91,
      });

      // Earned autonomy lane summary
      const loggingLane: ClosedLoopAutonomyLaneSummary | undefined =
        summary.autonomyLanes.find(
          (lane: ClosedLoopAutonomyLaneSummary): boolean => {
            return lane.taskType === CodeFixTaskType.ImproveLogging;
          },
        );
      expect(loggingLane).toBeDefined();
      expect(loggingLane!.earnedLevel).toBe(AutonomyTrustLevel.AutoMergeCanary);
      // Opt-in is off by default, so activeLevel stays safely at Level 2.
      expect(loggingLane!.activeLevel).toBe(
        AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      );
      expect(loggingLane!.verifiedStreak).toBe(22);
      expect(loggingLane!.verifiedRatePercent).toBe(100);
      expect(loggingLane!.isOptedIn).toBe(false);
      expect(loggingLane!.canLoosen).toBe(true);
      expect(loggingLane!.canTighten).toBe(true);

      // Folded More settings summary
      expect(summary.advancedSettings).toMatchObject({
        projectAiEnabled: true,
        projectAutoMergeOptIn: false,
        optedInTaskTypes: [],
        sloDeploymentsAllowed: false,
        frozenSloCount: 1,
        evaluatedSloCount: 1,
        activePolicyRuleCount: 4,
        autoRemediationRuleCount: 3,
        connectedRepositoryCount: 1,
        productionReviewEnabledRepositoryCount: 1,
        sandboxMode: "isolated-container",
        sandboxRuntimeLabel: "Docker",
      });
    });

    test("returns null funnel counts (never misleading zeros) when caller lacks read permissions", async () => {
      jest
        .spyOn(AIInsightService, "countBy")
        .mockRejectedValue(new NotAuthorizedException("No insight access."));
      jest
        .spyOn(AIAgentTaskPullRequestService, "getOutcomeStats")
        .mockRejectedValue(new NotAuthorizedException("No PR access."));
      jest
        .spyOn(CodeTaskAccess, "listReadableRepositories")
        .mockRejectedValue(new NotAuthorizedException("No repo access."));

      const summary: ClosedLoopOverviewData =
        await ClosedLoopOverviewReader.readSummary({
          projectId: PROJECT_ID,
          props: buildProps({ permissions: [Permission.Viewer] }),
          now: FIXED_NOW,
        });

      expect(summary.canManageAutonomy).toBe(false);
      expect(summary.funnel.detected).toBeNull();
      expect(summary.funnel.fixed).toBeNull();
      expect(summary.funnel.verifiedInProduction).toBeNull();
      expect(summary.funnel.lessonsLearned).toBeNull();
      expect(summary.funnel.verificationRatePercent).toBeNull();
      expect(summary.degradedSources).toEqual([]);
    });

    test("degrades gracefully on partial source errors without failing the overview", async () => {
      jest
        .spyOn(UnifiedApprovalService, "listPendingApprovals")
        .mockRejectedValue(new Error("Approvals store timeout"));
      jest
        .spyOn(AIInsightService, "countBy")
        .mockRejectedValue(new Error("Insight DB unavailable"));
      jest
        .spyOn(AIAgentTaskPullRequestService, "getOutcomeStats")
        .mockResolvedValue(
          makeEmptyOutcomeStats({
            merged: 4,
            verifiedInProduction: 3,
            regressedInProduction: 1,
          }),
        );

      const summary: ClosedLoopOverviewData =
        await ClosedLoopOverviewReader.readSummary({
          projectId: PROJECT_ID,
          props: buildProps(),
          now: FIXED_NOW,
        });

      expect(summary.pendingApprovals).toEqual([]);
      expect(summary.funnel.detected).toBeNull();
      expect(summary.funnel.fixed).toBe(4);
      expect(summary.funnel.verificationRatePercent).toBe(75);
      expect(summary.degradedSources).toEqual(
        expect.arrayContaining(["approvals", "insights"]),
      );
    });

    test("omits pending approvals for API keys without a signed-in userId and drops cross-tenant PR rows", async () => {
      const approvalSpy: SpyInstance<
        typeof UnifiedApprovalService.listPendingApprovals
      > = jest.spyOn(UnifiedApprovalService, "listPendingApprovals");

      const foreignPr: AIAgentTaskPullRequest = new AIAgentTaskPullRequest(
        ObjectID.generate(),
      );
      foreignPr.projectId = OTHER_PROJECT_ID;
      foreignPr.codeRepositoryId = OTHER_REPO_ID;
      foreignPr.pullRequestState = PullRequestState.Merged;
      foreignPr.ciStatus = FixPullRequestCiStatus.Green;
      foreignPr.productionStatus = FixProductionStatus.Verified;
      foreignPr.createdAt = FIXED_NOW;
      foreignPr.mergedAt = FIXED_NOW;
      foreignPr.productionStatusAt = FIXED_NOW;

      jest
        .spyOn(AIAgentTaskPullRequestService, "findBy")
        .mockResolvedValue([foreignPr]);

      const summary: ClosedLoopOverviewData =
        await ClosedLoopOverviewReader.readSummary({
          projectId: PROJECT_ID,
          props: buildProps({
            userId: undefined,
            userType: UserType.API,
          }),
          now: FIXED_NOW,
        });

      expect(approvalSpy).not.toHaveBeenCalled();
      expect(summary.pendingApprovals).toEqual([]);
      for (const lane of summary.autonomyLanes) {
        expect(lane.sampleCount).toBe(0);
      }
    });

    test("surfaces active regression demotion lock and disables loosening", async () => {
      const { prs, runs } = makeVerifiedPullRequests({
        count: 25,
        taskType: CodeFixTaskType.ImproveLogging,
        startHoursAgo: 300,
      });

      jest
        .spyOn(AIAgentTaskPullRequestService, "findBy")
        .mockResolvedValue(prs);
      jest.spyOn(AIRunService, "findBy").mockResolvedValue(runs);

      const demotion: AutonomyDemotionRecord = {
        projectId: PROJECT_ID.toString(),
        codeRepositoryId: REPO_ID.toString(),
        taskType: CodeFixTaskType.ImproveLogging,
        previousLevel: AutonomyTrustLevel.AutoMergeCanary,
        demotedToLevel: AutonomyTrustLevel.AutoPullRequestWithCiRepair,
        demotedAt: new Date(FIXED_NOW.getTime() - 60 * 60 * 1000).toISOString(),
        reason: "Production verification settled as Regressed on PR #404.",
        regressedPullRequestNumber: 404,
      };
      jest
        .spyOn(AutoMergeEligibilityGate, "getActiveDemotion")
        .mockImplementation(async (input: { taskType: CodeFixTaskType }) => {
          return input.taskType === CodeFixTaskType.ImproveLogging
            ? demotion
            : null;
        });

      const summary: ClosedLoopOverviewData =
        await ClosedLoopOverviewReader.readSummary({
          projectId: PROJECT_ID,
          props: buildProps(),
          now: FIXED_NOW,
        });

      const lane: ClosedLoopAutonomyLaneSummary | undefined =
        summary.autonomyLanes.find(
          (item: ClosedLoopAutonomyLaneSummary): boolean => {
            return item.taskType === CodeFixTaskType.ImproveLogging;
          },
        );

      expect(lane?.isDemoted).toBe(true);
      expect(lane?.earnedLevel).toBe(
        AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      );
      expect(lane?.activeLevel).toBe(
        AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      );
      expect(lane?.canLoosen).toBe(false);
      expect(lane?.demotionReason).toContain("PR #404");
    });

    test("throws NotFoundException when requested codeRepositoryId is unreadable", async () => {
      jest
        .spyOn(CodeTaskAccess, "findReadableRepository")
        .mockResolvedValue(null);

      await expect(
        ClosedLoopOverviewReader.readSummary({
          projectId: PROJECT_ID,
          props: buildProps(),
          codeRepositoryId: OTHER_REPO_ID,
          now: FIXED_NOW,
        }),
      ).rejects.toThrow(NotFoundException);
    });

    /*
     * The project's AI switch (Project.enableAi) is read with the caller's
     * props, and its read list leaves out two of the Project table's
     * readers: Security Admin, and the SSO marker every signed-in caller
     * holds. Neither stands alone for a caller the overview serves - a
     * member holds Project User beside them, an API key Project API Key,
     * and both read the switch - so the read is refused to none of them
     * (CallerReadsReadableColumns' ALLOWED_NARROW_READS says why).
     */
    test("reads the project's AI switch with the caller's own props, pinned to the project", async () => {
      const findOneById: SpyInstance<typeof ProjectService.findOneById> = jest
        .spyOn(ProjectService, "findOneById")
        .mockResolvedValue({ id: PROJECT_ID, enableAi: false } as Project);

      const summary: ClosedLoopOverviewData =
        await ClosedLoopOverviewReader.readSummary({
          projectId: PROJECT_ID,
          props: buildProps({ permissions: [Permission.Viewer] }),
          now: FIXED_NOW,
        });

      expect(summary.advancedSettings.projectAiEnabled).toBe(false);
      expect(findOneById).toHaveBeenCalledTimes(1);

      const read: Parameters<typeof ProjectService.findOneById>[0] =
        findOneById.mock.calls[0]![0];

      expect(read.select).toEqual({ _id: true, enableAi: true });
      expect(read.props).toMatchObject({
        tenantId: PROJECT_ID,
        userId: USER_ID,
        isMultiTenantRequest: false,
      });
      expect(read.props.isRoot).toBeUndefined();
      expect(read.props.isMasterAdmin).toBeUndefined();
    });

    /*
     * A switch the overview could not read is unknown, never Enabled
     * (#13481): it was shown Enabled whenever its read failed or was
     * refused. A read that failed is marked degraded, as the overview's
     * other reads are; a refusal is the caller's, as theirs is.
     */
    test("a failed read of the project's AI switch shows it as unknown, never Enabled, and marks it degraded", async () => {
      jest
        .spyOn(ProjectService, "findOneById")
        .mockRejectedValue(new Error("Connection terminated unexpectedly"));

      const summary: ClosedLoopOverviewData =
        await ClosedLoopOverviewReader.readSummary({
          projectId: PROJECT_ID,
          props: buildProps(),
          now: FIXED_NOW,
        });

      expect(summary.advancedSettings.projectAiEnabled).toBeNull();
      expect(summary.degradedSources).toEqual(["project-ai"]);
    });

    test.each([
      [
        "refused",
        (): Promise<Project | null> => {
          return Promise.reject(
            new NotAuthorizedException(
              "You do not have permissions to read Project.",
            ),
          );
        },
      ],
      [
        "answered with no project",
        (): Promise<Project | null> => {
          return Promise.resolve(null);
        },
      ],
    ])(
      "a read of the project's AI switch %s shows it as unknown, without marking the overview degraded",
      async (_name: string, answer: () => Promise<Project | null>) => {
        jest.spyOn(ProjectService, "findOneById").mockImplementation(answer);

        const summary: ClosedLoopOverviewData =
          await ClosedLoopOverviewReader.readSummary({
            projectId: PROJECT_ID,
            props: buildProps({ permissions: [Permission.Viewer] }),
            now: FIXED_NOW,
          });

        expect(summary.advancedSettings.projectAiEnabled).toBeNull();
        expect(summary.degradedSources).toEqual([]);
      },
    );

    /*
     * The project's AI rules and its Runners (#13500): a count or a list
     * whose read failed was swallowed, and the overview said the project
     * had no rules and no Runner set up, with nothing marked degraded. A
     * read that failed is now marked degraded, as the AI switch's is
     * (#13481), which puts up the page's notice that some signals could
     * not be read; a refusal is the caller's, as theirs is.
     */
    const failAutoRemediationRuleCount: (error: Error) => void = (
      error: Error,
    ): void => {
      jest
        .spyOn(AutoRemediationRuleService, "countBy")
        .mockRejectedValue(error);
    };
    const failRunners: (error: Error) => void = (error: Error): void => {
      jest.spyOn(RunnerService, "findBy").mockRejectedValue(error);
    };

    test.each([
      [
        "the AI rules' count",
        "auto-remediation-rules",
        failAutoRemediationRuleCount,
      ],
      ["the Runners", "runners", failRunners],
    ])(
      "a failed read of %s marks the overview degraded",
      async (_name: string, source: string, fail: (error: Error) => void) => {
        fail(new Error("Connection terminated unexpectedly"));

        const summary: ClosedLoopOverviewData =
          await ClosedLoopOverviewReader.readSummary({
            projectId: PROJECT_ID,
            props: buildProps(),
            now: FIXED_NOW,
          });

        expect(summary.degradedSources).toEqual([source]);
      },
    );

    test("both reads failing mark both, once each", async () => {
      failAutoRemediationRuleCount(new Error("Query read timeout"));
      failRunners(new Error("Query read timeout"));

      const summary: ClosedLoopOverviewData =
        await ClosedLoopOverviewReader.readSummary({
          projectId: PROJECT_ID,
          props: buildProps(),
          now: FIXED_NOW,
        });

      expect([...summary.degradedSources].sort()).toEqual([
        "auto-remediation-rules",
        "runners",
      ]);
    });

    test.each([
      [
        "the AI rules' count",
        "refused",
        failAutoRemediationRuleCount,
        new NotAuthorizedException(
          "You do not have permissions to read AI Rule.",
        ),
      ],
      [
        "the AI rules' count",
        "refused by the project's plan",
        failAutoRemediationRuleCount,
        new PaymentRequiredException("Upgrade your plan to read AI Rules."),
      ],
      [
        "the Runners",
        "refused",
        failRunners,
        new NotAuthorizedException(
          "You do not have permissions to read Runner.",
        ),
      ],
      [
        "the Runners",
        "refused by the project's plan",
        failRunners,
        new PaymentRequiredException("Upgrade your plan to read Runners."),
      ],
    ])(
      "a read of %s %s is the caller's: the overview is not marked degraded",
      async (
        _name: string,
        _how: string,
        fail: (error: Error) => void,
        refusal: Error,
      ) => {
        fail(refusal);

        const summary: ClosedLoopOverviewData =
          await ClosedLoopOverviewReader.readSummary({
            projectId: PROJECT_ID,
            props: buildProps({ permissions: [Permission.Viewer] }),
            now: FIXED_NOW,
          });

        expect(summary.degradedSources).toEqual([]);
      },
    );

    /*
     * What the overview could not read is unknown, never none (#13507):
     * beside the notice that some signals could not be read (#13500), the
     * AI rules a failed read could not count were still "0 rules", and the
     * Runners it could not read a sandbox "Not configured". The rule total
     * holds the AI rules, so it is unknown with them. The other read is
     * what it read.
     */
    test("a failed count of the AI rules leaves both rule counts unknown, never none", async () => {
      PolicyGatewayService.setProjectRules(PROJECT_ID, [
        {
          id: "rule-1",
          name: "Block Friday deploys",
          effect: PolicyDecisionEffect.RequireApproval,
          enabled: true,
          scope: {},
        },
      ]);
      failAutoRemediationRuleCount(
        new Error("Connection terminated unexpectedly"),
      );

      const summary: ClosedLoopOverviewData =
        await ClosedLoopOverviewReader.readSummary({
          projectId: PROJECT_ID,
          props: buildProps(),
          now: FIXED_NOW,
        });

      expect(summary.advancedSettings).toMatchObject({
        activePolicyRuleCount: null,
        autoRemediationRuleCount: null,
        sandboxMode: "unconfigured",
        sandboxRuntimeLabel: "Not configured",
      });
      expect(summary.degradedSources).toEqual(["auto-remediation-rules"]);
    });

    test("a failed read of the Runners leaves the sandbox unknown, never Not configured", async () => {
      jest
        .spyOn(AutoRemediationRuleService, "countBy")
        .mockResolvedValue(new PositiveNumber(2));
      failRunners(new Error("Connection terminated unexpectedly"));

      const summary: ClosedLoopOverviewData =
        await ClosedLoopOverviewReader.readSummary({
          projectId: PROJECT_ID,
          props: buildProps(),
          now: FIXED_NOW,
        });

      expect(summary.advancedSettings).toMatchObject({
        activePolicyRuleCount: 2,
        autoRemediationRuleCount: 2,
        sandboxMode: null,
        sandboxRuntimeLabel: null,
      });
      expect(summary.degradedSources).toEqual(["runners"]);
    });

    // A refusal is the caller's, but what it hid is unknown all the same, as the AI switch's is.
    test.each([
      [
        "refused",
        new NotAuthorizedException("You do not have permissions to read this."),
      ],
      [
        "refused by the project's plan",
        new PaymentRequiredException("Upgrade your plan to read this."),
      ],
    ])(
      "reads of the AI rules and the Runners %s leave them unknown, without marking the overview degraded",
      async (_how: string, refusal: Error) => {
        failAutoRemediationRuleCount(refusal);
        failRunners(refusal);

        const summary: ClosedLoopOverviewData =
          await ClosedLoopOverviewReader.readSummary({
            projectId: PROJECT_ID,
            props: buildProps({ permissions: [Permission.Viewer] }),
            now: FIXED_NOW,
          });

        expect(summary.advancedSettings).toMatchObject({
          activePolicyRuleCount: null,
          autoRemediationRuleCount: null,
          sandboxMode: null,
          sandboxRuntimeLabel: null,
        });
        expect(summary.degradedSources).toEqual([]);
      },
    );

    // Read, and none there: no rules and no Runner are facts, and say so.
    test("AI rules and Runners that were read and are none stay none: 0 rules, Not configured", async () => {
      const summary: ClosedLoopOverviewData =
        await ClosedLoopOverviewReader.readSummary({
          projectId: PROJECT_ID,
          props: buildProps(),
          now: FIXED_NOW,
        });

      expect(summary.advancedSettings).toMatchObject({
        activePolicyRuleCount: 0,
        autoRemediationRuleCount: 0,
        sandboxMode: "unconfigured",
        sandboxRuntimeLabel: "Not configured",
      });
      expect(summary.degradedSources).toEqual([]);
    });

    test("a member and an API key granted Security Admin alone read the switch, by the server's own column check", () => {
      const securityAdmin: UserPermission = {
        _type: "UserPermission",
        permission: Permission.SecurityAdmin,
        labelIds: [],
        isBlockPermission: false,
      };
      const readsTheSwitch: (props: DatabaseCommonInteractionProps) => void = (
        props: DatabaseCommonInteractionProps,
      ): void => {
        SelectPermission.checkSelectPermission<Project>(
          Project,
          { _id: true, enableAi: true },
          props,
        );
      };

      // A member's set as AccessTokenService builds it: the defaults, their teams' rows, and Project User.
      const memberSet: UserTenantAccessPermission =
        UserPermissionUtil.getDefaultUserTenantAccessPermission(PROJECT_ID);
      memberSet.permissions = [...memberSet.permissions, securityAdmin];

      expect(() => {
        readsTheSwitch({
          tenantId: PROJECT_ID,
          userId: USER_ID,
          userType: UserType.User,
          userTenantAccessPermission: {
            [PROJECT_ID.toString()]:
              UserPermissionUtil.withProjectUserPermission(memberSet),
          },
        });
      }).not.toThrow();

      // A key's set: the defaults, Project API Key, and the key's own rows.
      expect(() => {
        readsTheSwitch({
          tenantId: PROJECT_ID,
          userType: UserType.API,
          userTenantAccessPermission: {
            [PROJECT_ID.toString()]: APIKeyAccessPermission.withApiKeyDefaults(
              PROJECT_ID,
              [securityAdmin],
            ),
          },
        });
      }).not.toThrow();

      /*
       * The SSO marker alone would be refused: a session holds it alone
       * only across projects, and in one project, as this route is, its
       * project's SSO refuses it before the route runs.
       */
      expect(() => {
        readsTheSwitch({
          tenantId: PROJECT_ID,
          userId: USER_ID,
          userType: UserType.User,
          userTenantAccessPermission: {
            [PROJECT_ID.toString()]:
              UserPermissionUtil.getSsoSignInAwaitedTenantAccessPermission(
                PROJECT_ID,
              ),
          },
        });
      }).toThrow(NotAuthorizedException);
    });
  });

  describe("updateAutonomyPreference", () => {
    test("refuses callers without project edit RBAC (fail-closed)", async () => {
      await expect(
        ClosedLoopOverviewReader.updateAutonomyPreference({
          projectId: PROJECT_ID,
          props: buildProps({ permissions: [Permission.ProjectMember] }),
          request: {
            taskType: CodeFixTaskType.ImproveLogging,
            targetLevel: AutonomyTrustLevel.Manual,
          },
          now: FIXED_NOW,
        }),
      ).rejects.toThrow(
        new NotAuthorizedException(
          CLOSED_LOOP_AUTONOMY_PERMISSION_DENIED_MESSAGE,
        ),
      );
    });

    test("refuses read-only credentials even for project owners", async () => {
      await expect(
        ClosedLoopOverviewReader.updateAutonomyPreference({
          projectId: PROJECT_ID,
          props: buildProps({
            permissions: [Permission.ProjectOwner],
            isReadOnlyCredential: true,
          }),
          request: {
            taskType: CodeFixTaskType.ImproveLogging,
            targetLevel: AutonomyTrustLevel.Manual,
          },
          now: FIXED_NOW,
        }),
      ).rejects.toThrow(NotAuthorizedException);
    });

    test("refuses setting autonomy above earned trust bounds (fail-closed)", async () => {
      // Zero historical outcomes -> earnedLevel is Level 0 (Manual).
      await expect(
        ClosedLoopOverviewReader.updateAutonomyPreference({
          projectId: PROJECT_ID,
          props: buildProps(),
          request: {
            taskType: CodeFixTaskType.ImproveLogging,
            targetLevel: AutonomyTrustLevel.AutoPullRequest,
          },
          now: FIXED_NOW,
        }),
      ).rejects.toThrow(BadDataException);
    });

    test("refuses Level 3 for non-allowlisted recipes even with high verified counts", async () => {
      const { prs, runs } = makeVerifiedPullRequests({
        count: 25,
        taskType: CodeFixTaskType.FixInfrastructureCode,
      });

      jest
        .spyOn(AIAgentTaskPullRequestService, "findBy")
        .mockResolvedValue(prs);
      jest.spyOn(AIRunService, "findBy").mockResolvedValue(runs);

      await expect(
        ClosedLoopOverviewReader.updateAutonomyPreference({
          projectId: PROJECT_ID,
          props: buildProps(),
          request: {
            taskType: CodeFixTaskType.FixInfrastructureCode,
            targetLevel: AutonomyTrustLevel.AutoMergeCanary,
          },
          now: FIXED_NOW,
        }),
      ).rejects.toThrow(BadDataException);
    });

    test("refuses Level 3 when an active post-regression demotion lock holds", async () => {
      const { prs, runs } = makeVerifiedPullRequests({
        count: 25,
        taskType: CodeFixTaskType.ImproveLogging,
        startHoursAgo: 300,
      });

      jest
        .spyOn(AIAgentTaskPullRequestService, "findBy")
        .mockResolvedValue(prs);
      jest.spyOn(AIRunService, "findBy").mockResolvedValue(runs);
      jest
        .spyOn(AutoMergeEligibilityGate, "getActiveDemotion")
        .mockResolvedValue({
          projectId: PROJECT_ID.toString(),
          codeRepositoryId: REPO_ID.toString(),
          taskType: CodeFixTaskType.ImproveLogging,
          previousLevel: AutonomyTrustLevel.AutoMergeCanary,
          demotedToLevel: AutonomyTrustLevel.AutoPullRequestWithCiRepair,
          demotedAt: new Date(
            FIXED_NOW.getTime() - 30 * 60 * 1000,
          ).toISOString(),
          reason: "Production regression detected.",
        });

      await expect(
        ClosedLoopOverviewReader.updateAutonomyPreference({
          projectId: PROJECT_ID,
          props: buildProps(),
          request: {
            taskType: CodeFixTaskType.ImproveLogging,
            targetLevel: AutonomyTrustLevel.AutoMergeCanary,
          },
          now: FIXED_NOW,
        }),
      ).rejects.toThrow(BadDataException);
    });

    test("enables Level 3 via AutoMergeEligibilityGate.setProjectOptIn for ONLY the requested lane and tightens cleanly", async () => {
      const { prs, runs } = makeVerifiedPullRequests({
        count: 22,
        taskType: CodeFixTaskType.ImproveLogging,
      });

      jest
        .spyOn(AIAgentTaskPullRequestService, "findBy")
        .mockResolvedValue(prs);
      jest.spyOn(AIRunService, "findBy").mockResolvedValue(runs);

      const setProjectOptInSpy: SpyInstance<
        typeof AutoMergeEligibilityGate.setProjectOptIn
      > = jest.spyOn(AutoMergeEligibilityGate, "setProjectOptIn");

      // Loosen to Level 3 (within earned bounds).
      const enabledResponse: ClosedLoopAutonomyAdjustmentResponse =
        await ClosedLoopOverviewReader.updateAutonomyPreference({
          projectId: PROJECT_ID,
          props: buildProps(),
          request: {
            taskType: CodeFixTaskType.ImproveLogging,
            targetLevel: AutonomyTrustLevel.AutoMergeCanary,
          },
          now: FIXED_NOW,
        });

      expect(setProjectOptInSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          projectId: PROJECT_ID.toString(),
          enabled: true,
          allowedTaskTypes: [CodeFixTaskType.ImproveLogging],
          updatedByUserId: USER_ID.toString(),
        }),
      );
      expect(enabledResponse.projectAutoMergeOptIn).toBe(true);
      expect(enabledResponse.optedInTaskTypes).toEqual([
        CodeFixTaskType.ImproveLogging,
      ]);
      expect(enabledResponse.lane.activeLevel).toBe(
        AutonomyTrustLevel.AutoMergeCanary,
      );
      expect(enabledResponse.lane.isOptedIn).toBe(true);
      expect(enabledResponse.lane.canLoosen).toBe(false);
      expect(enabledResponse.lane.canTighten).toBe(true);

      // Tighten back down to Level 1 (capped below earned Level 3).
      const tightenedResponse: ClosedLoopAutonomyAdjustmentResponse =
        await ClosedLoopOverviewReader.updateAutonomyPreference({
          projectId: PROJECT_ID,
          props: buildProps(),
          request: {
            taskType: CodeFixTaskType.ImproveLogging,
            targetLevel: AutonomyTrustLevel.AutoPullRequest,
          },
          now: FIXED_NOW,
        });

      expect(tightenedResponse.projectAutoMergeOptIn).toBe(false);
      expect(tightenedResponse.optedInTaskTypes).toEqual([]);
      expect(tightenedResponse.lane.activeLevel).toBe(
        AutonomyTrustLevel.AutoPullRequest,
      );
      expect(tightenedResponse.lane.isOptedIn).toBe(false);
      expect(tightenedResponse.lane.canLoosen).toBe(true);
      expect(tightenedResponse.lane.canTighten).toBe(true);

      // Verify stored project opt-in reflects removal of the last opted-in lane.
      const storedOptIn: AutonomyProjectOptInConfig | null =
        await AutoMergeEligibilityGate.getProjectOptIn(PROJECT_ID);
      expect(storedOptIn?.enabled).toBe(false);
      expect(storedOptIn?.allowedTaskTypes).toEqual([]);

      // Verify lane cap persisted in GlobalCache so subsequent summary reads reflect Level 1.
      const storedCap: AutonomyTrustLevel | null =
        await ClosedLoopOverviewReader.getLaneCap({
          projectId: PROJECT_ID,
          taskType: CodeFixTaskType.ImproveLogging,
        });
      expect(storedCap).toBe(AutonomyTrustLevel.AutoPullRequest);
    });

    test("wires repository-scoped Level 3 opt-in via setRepositoryOptIn for callers with repository edit access", async () => {
      const { prs, runs } = makeVerifiedPullRequests({
        count: 22,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.ImproveTracing,
      });

      jest
        .spyOn(AIAgentTaskPullRequestService, "findBy")
        .mockResolvedValue(prs);
      jest.spyOn(AIRunService, "findBy").mockResolvedValue(runs);
      jest.spyOn(CodeTaskAccess, "canAskInRepository").mockResolvedValue(true);

      const setRepoOptInSpy: SpyInstance<
        typeof AutoMergeEligibilityGate.setRepositoryOptIn
      > = jest.spyOn(AutoMergeEligibilityGate, "setRepositoryOptIn");

      const response: ClosedLoopAutonomyAdjustmentResponse =
        await ClosedLoopOverviewReader.updateAutonomyPreference({
          projectId: PROJECT_ID,
          props: buildProps({ permissions: [Permission.ProjectMember] }),
          request: {
            taskType: CodeFixTaskType.ImproveTracing,
            targetLevel: AutonomyTrustLevel.AutoMergeCanary,
            codeRepositoryId: REPO_ID.toString(),
          },
          now: FIXED_NOW,
        });

      expect(setRepoOptInSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          projectId: PROJECT_ID.toString(),
          codeRepositoryId: REPO_ID.toString(),
          enabled: true,
          allowedTaskTypes: [CodeFixTaskType.ImproveTracing],
        }),
      );
      expect(response.lane.activeLevel).toBe(
        AutonomyTrustLevel.AutoMergeCanary,
      );

      const storedRepoOptIn: AutonomyRepositoryOptInConfig | null =
        await AutoMergeEligibilityGate.getRepositoryOptIn(PROJECT_ID, REPO_ID);
      expect(storedRepoOptIn?.enabled).toBe(true);
    });

    test("fails closed when historical outcomes cannot be loaded during preference update", async () => {
      jest
        .spyOn(AIAgentTaskPullRequestService, "findBy")
        .mockRejectedValue(new Error("Postgres connection reset"));

      await expect(
        ClosedLoopOverviewReader.updateAutonomyPreference({
          projectId: PROJECT_ID,
          props: buildProps(),
          request: {
            taskType: CodeFixTaskType.ImproveLogging,
            targetLevel: AutonomyTrustLevel.Manual,
          },
          now: FIXED_NOW,
        }),
      ).rejects.toThrow(BadDataException);
    });
  });
});
