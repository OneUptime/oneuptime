import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import AIAgentTaskPullRequest from "../../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import GlobalCache from "../../../../../Server/Infrastructure/GlobalCache";
import PostgresAppInstance from "../../../../../Server/Infrastructure/PostgresDatabase";
import AIAgentTaskPullRequestService from "../../../../../Server/Services/AIAgentTaskPullRequestService";
import AIRunService from "../../../../../Server/Services/AIRunService";
import AlertService from "../../../../../Server/Services/AlertService";
import IncidentService from "../../../../../Server/Services/IncidentService";
import AutoMergeEligibilityGate, {
  AUTO_MERGE_APPROVAL_TOKEN_TTL_MS,
  AutoMergeApprovalTokenVerification,
  AutoMergeEligibilityRequest,
} from "../../../../../Server/Utils/AI/CodeFix/AutoMergeEligibilityGate";
import CodeRepositoryLessonStore from "../../../../../Server/Utils/AI/CodeFix/CodeRepositoryLessonStore";
import FixProductionVerifier, {
  VerifierRun,
} from "../../../../../Server/Utils/AI/CodeFix/FixProductionVerifier";
import FixRegressionFollowUp from "../../../../../Server/Utils/AI/CodeFix/FixRegressionFollowUp";
import logger from "../../../../../Server/Utils/Logger";
import PolicyGatewayService from "../../../../../Server/Utils/Policy/PolicyGatewayService";
import SloBudgetPolicyCheck, {
  SloErrorBudgetCheckResult,
} from "../../../../../Server/Utils/Policy/SloBudgetPolicyCheck";
import {
  AutoMergeApprovalToken,
  AutoMergeGateDecision,
  AutoMergeGateReasonCode,
  AutonomyTaskOutcomeRecord,
  AutonomyTrustLevel,
} from "../../../../../Types/AI/AutonomyTrustLevel";
import CodeFixTaskType from "../../../../../Types/AI/CodeFixTaskType";
import FixProductionStatus from "../../../../../Types/AI/FixProductionStatus";
import FixPullRequestCiStatus from "../../../../../Types/AI/FixPullRequestCiStatus";
import FixReproductionStatus, {
  FixReproductionEvidence,
  TestWeakeningFindingKind,
} from "../../../../../Types/AI/FixReproductionStatus";
import FixVerificationStatus from "../../../../../Types/AI/FixVerificationStatus";
import {
  ProductionReviewPosting,
  ProductionReviewReport,
  ProductionReviewSection,
  ProductionReviewTrigger,
} from "../../../../../Types/CodeRepository/ProductionReview";
import {
  SENSITIVE_DATA_IN_TELEMETRY_CHECK_ID,
  SensitiveDataLeakKind,
  SensitiveDataSink,
} from "../../../../../Types/CodeRepository/ProductionReviewSensitiveData";
import PullRequestState from "../../../../../Types/CodeRepository/PullRequestState";
import DataSensitivity from "../../../../../Types/DataSecurity/DataSensitivity";
import DatabaseNotConnectedException from "../../../../../Types/Exception/DatabaseNotConnectedException";
import ObjectID from "../../../../../Types/ObjectID";
import {
  PolicyDecisionEffect,
  PolicyExecutionPlane,
} from "../../../../../Types/Policy/PolicyGateway";
import SecuritySeverity from "../../../../../Types/SecuritySeverity";

const PROJECT_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const OTHER_PROJECT_ID: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const REPO_ID: string = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const OTHER_REPO_ID: string = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
const INCIDENT_ID: string = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
const ALERT_ID: string = "ffffffff-ffff-4fff-8fff-ffffffffffff";
const SECURITY_CASE_ID: string = "99999999-9999-4999-8999-999999999999";
const HEAD_SHA: string = "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2";
const OTHER_SHA: string = "9999999999999999999999999999999999999999";

const NOW: Date = new Date("2026-12-01T12:00:00.000Z");
const HOUR_MS: number = 60 * 60 * 1000;
const DAY_MS: number = 24 * HOUR_MS;

function makeLevel3Outcomes(
  count: number = 22,
  taskType: CodeFixTaskType = CodeFixTaskType.ImproveInstrumentation,
): Array<AutonomyTaskOutcomeRecord> {
  const outcomes: Array<AutonomyTaskOutcomeRecord> = [];

  for (let i: number = 0; i < count; i++) {
    const createdAt: Date = new Date(
      NOW.getTime() - 60 * DAY_MS + i * 24 * HOUR_MS,
    );
    outcomes.push({
      pullRequestId: `hist-pr-${i}`,
      pullRequestNumber: i + 1,
      projectId: PROJECT_ID,
      codeRepositoryId: REPO_ID,
      taskType,
      pullRequestState: PullRequestState.Merged,
      ciStatus: FixPullRequestCiStatus.Green,
      productionStatus: FixProductionStatus.Verified,
      runnerVerificationStatus: FixVerificationStatus.Passed,
      createdAt,
      mergedAt: new Date(createdAt.getTime() + HOUR_MS),
      settledAt: new Date(createdAt.getTime() + 2 * HOUR_MS),
    });
  }

  return outcomes;
}

function makeCleanProductionReview(
  overrides: Partial<ProductionReviewReport> = {},
): ProductionReviewReport {
  return {
    pullRequest: {
      number: 42,
      title: "Add missing OpenTelemetry spans to checkout handler",
      url: "https://github.com/acme/checkout/pull/42",
      authorLogin: "oneuptime[bot]",
      headSha: HEAD_SHA,
      baseRefName: "canary",
      isFromFork: false,
      isAuthorTrusted: true,
    },
    reviewedAt: new Date(NOW.getTime() - 5 * 60 * 1000).toISOString(),
    trigger: ProductionReviewTrigger.PullRequestChanged,
    changedFileCount: 2,
    codeFileCount: 2,
    services: [{ id: "svc-1", name: "checkout-api" }],
    exceptions: [],
    operations: [],
    hotFunctions: [],
    incidents: { total: 0, open: 0, items: [] },
    suspectDeploys: [],
    sensitiveData: {
      points: [],
      moreCount: 0,
      droppedCount: 0,
      isFailOn: true,
      isAiRead: true,
    },
    points: [],
    unreadSections: [],
    posting: ProductionReviewPosting.Review,
    isPublicRepository: false,
    ...overrides,
  };
}

function makePassingSloResult(
  overrides: Partial<SloErrorBudgetCheckResult> = {},
): SloErrorBudgetCheckResult {
  return {
    hasConfiguredSlos: true,
    evaluatedSloCount: 2,
    deploymentsAllowed: true,
    isFrozen: false,
    isBurnRateElevated: false,
    isBurnRateCritical: false,
    activePolicyTierName: "Healthy",
    activePolicyTierWhatWeDo: null,
    highestBurnRate: 0.4,
    tighteningMode: "none",
    recommendedEffect: PolicyDecisionEffect.Allow,
    frozenSlos: [],
    burningSlos: [],
    evaluatedSlos: [],
    policyErrorBudgetFreeze: undefined,
    checkedServiceIds: ["svc-1"],
    ...overrides,
  };
}

function makePassingRedToGreen(): FixReproductionEvidence {
  return {
    status: FixReproductionStatus.VerifiedRedToGreen,
    reproductionTestFile: "src/checkout.test.ts",
    reproductionCommand: "npm test -- src/checkout.test.ts",
    redPhase: {
      confirmed: true,
      exitCode: 1,
      summary: "Reproduced TypeError on unmodified base branch.",
      ranOnBaseCode: true,
    },
    greenPhase: {
      confirmed: true,
      exitCode: 0,
      summary: "Test passes after null guard fix.",
    },
    testWeakeningCheck: {
      passed: true,
      findings: [],
    },
    baseBranchCheck: {
      ran: true,
      failedOnBase: true,
      exitCode: 1,
    },
  };
}

function makePassingRequest(
  overrides: Partial<AutoMergeEligibilityRequest> = {},
): AutoMergeEligibilityRequest {
  const taskType: CodeFixTaskType =
    overrides.taskType ?? CodeFixTaskType.ImproveInstrumentation;

  return {
    projectId: PROJECT_ID,
    codeRepositoryId: REPO_ID,
    pullRequestNumber: 42,
    expectedHeadSha: HEAD_SHA,
    taskType,
    pullRequestState: PullRequestState.Open,
    headRefName: "oneuptime/improve-instrumentation-42",
    baseRefName: "canary",
    repositoryMainBranchName: "main",
    repositoryFullName: "acme/checkout",
    isBaseBranchProtected: false,
    isDraft: false,
    isFromFork: false,
    isOneUptimeAuthored: true,
    ciStatus: FixPullRequestCiStatus.Green,
    runnerVerificationStatus: FixVerificationStatus.Passed,
    reproductionEvidence: null,
    productionReview: makeCleanProductionReview(),
    changedFilePaths: ["src/handlers/checkout.ts", "src/telemetry/spans.ts"],
    targetEnvironment: "canary",
    projectEnableAi: true,
    repositoryMaxOpenFixPullRequests: 5,
    projectOptIn: {
      projectId: PROJECT_ID,
      enabled: true,
    },
    repositoryOptIn: {
      projectId: PROJECT_ID,
      codeRepositoryId: REPO_ID,
      enabled: true,
    },
    outcomes: makeLevel3Outcomes(22, taskType),
    activeDemotion: null,
    sloCheckResult: makePassingSloResult(),
    now: NOW,
    ...overrides,
  };
}

describe("AutoMergeEligibilityGate", () => {
  beforeEach(() => {
    AutoMergeEligibilityGate.resetForTests();
    PolicyGatewayService.resetForTests();
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(false);
    jest.spyOn(logger, "debug").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "warn").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
    AutoMergeEligibilityGate.resetForTests();
    PolicyGatewayService.resetForTests();
  });

  describe("happy paths & approval token verification", () => {
    test("approves and mints an HMAC-signed Level 3 approval token when every single prerequisite passes", async () => {
      const decision: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(makePassingRequest());

      expect(decision.allowed).toBe(true);
      expect(decision.failClosed).toBe(false);
      expect(decision.reasonCode).toBe(AutoMergeGateReasonCode.Approved);
      expect(decision.trustEvaluation?.earnedLevel).toBe(
        AutonomyTrustLevel.AutoMergeCanary,
      );
      expect(decision.sloDeploymentsAllowed).toBe(true);
      expect(decision.policyDecision?.allowed).toBe(true);
      expect(decision.policyAuditRecord?.digest).toMatch(/^[0-9a-f]{64}$/);
      expect(decision.approvalToken).not.toBeNull();
      expect(decision.approvalToken!.expectedHeadSha).toBe(HEAD_SHA);
      expect(decision.approvalToken!.earnedTrustLevel).toBe(
        AutonomyTrustLevel.AutoMergeCanary,
      );

      const verified: AutoMergeApprovalTokenVerification =
        AutoMergeEligibilityGate.verifyApprovalToken({
          token: decision.approvalToken,
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          pullRequestNumber: 42,
          expectedHeadSha: HEAD_SHA,
          now: NOW,
        });
      expect(verified.valid).toBe(true);
    });

    test("approves canary-guarded FixException when VerifiedRedToGreen reproduction evidence passes", async () => {
      const decision: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            taskType: CodeFixTaskType.FixException,
            reproductionEvidence: makePassingRedToGreen(),
          }),
        );

      expect(decision.allowed).toBe(true);
      expect(decision.approvalToken).not.toBeNull();
      expect(decision.approvalToken!.taskType).toBe(
        CodeFixTaskType.FixException,
      );
    });

    test("rejects tampered, mismatched, and expired approval tokens", async () => {
      const decision: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(makePassingRequest());
      const token: AutoMergeApprovalToken = decision.approvalToken!;

      // Tampered signature
      expect(
        AutoMergeEligibilityGate.verifyApprovalToken({
          token: { ...token, signature: "0".repeat(64) },
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          pullRequestNumber: 42,
          expectedHeadSha: HEAD_SHA,
          now: NOW,
        }).valid,
      ).toBe(false);

      // Tampered payload with original signature
      expect(
        AutoMergeEligibilityGate.verifyApprovalToken({
          token: { ...token, expectedHeadSha: OTHER_SHA },
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          pullRequestNumber: 42,
          expectedHeadSha: OTHER_SHA,
          now: NOW,
        }).valid,
      ).toBe(false);

      // Mismatched expectedHeadSha at verification site
      const shaMismatch: AutoMergeApprovalTokenVerification =
        AutoMergeEligibilityGate.verifyApprovalToken({
          token,
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          pullRequestNumber: 42,
          expectedHeadSha: OTHER_SHA,
          now: NOW,
        });
      expect(shaMismatch.valid).toBe(false);
      expect(shaMismatch.mismatch).toBe(true);

      // Mismatched projectId (tenant isolation)
      const tenantMismatch: AutoMergeApprovalTokenVerification =
        AutoMergeEligibilityGate.verifyApprovalToken({
          token,
          projectId: OTHER_PROJECT_ID,
          codeRepositoryId: REPO_ID,
          pullRequestNumber: 42,
          expectedHeadSha: HEAD_SHA,
          now: NOW,
        });
      expect(tenantMismatch.valid).toBe(false);
      expect(tenantMismatch.mismatch).toBe(true);

      // Expired token
      const expired: AutoMergeApprovalTokenVerification =
        AutoMergeEligibilityGate.verifyApprovalToken({
          token,
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          pullRequestNumber: 42,
          expectedHeadSha: HEAD_SHA,
          now: new Date(
            NOW.getTime() + AUTO_MERGE_APPROVAL_TOKEN_TTL_MS + 1000,
          ),
        });
      expect(expired.valid).toBe(false);
      expect(expired.expired).toBe(true);
    });
  });

  describe("exhaustive fail-closed prerequisite matrix", () => {
    test("denies invalid input and cross-tenant row mismatches", async () => {
      const invalidPr: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({ pullRequestNumber: 0 }),
        );
      expect(invalidPr.allowed).toBe(false);
      expect(invalidPr.failClosed).toBe(true);
      expect(invalidPr.reasonCode).toBe(AutoMergeGateReasonCode.InvalidInput);
      expect(invalidPr.approvalToken).toBeNull();

      const foreignPrRow: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            pullRequestRow: {
              projectId: new ObjectID(OTHER_PROJECT_ID),
              codeRepositoryId: new ObjectID(REPO_ID),
            },
          }),
        );
      expect(foreignPrRow.allowed).toBe(false);
      expect(foreignPrRow.reasonCode).toBe(
        AutoMergeGateReasonCode.TenantMismatch,
      );

      const foreignRepoRow: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            codeRepositoryRow: {
              projectId: new ObjectID(OTHER_PROJECT_ID),
            },
          }),
        );
      expect(foreignRepoRow.allowed).toBe(false);
      expect(foreignRepoRow.reasonCode).toBe(
        AutoMergeGateReasonCode.TenantMismatch,
      );
    });

    test("denies missing or short expectedHeadSha SHA lock", async () => {
      const decision: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({ expectedHeadSha: "abc1234" }),
        );
      expect(decision.allowed).toBe(false);
      expect(decision.reasonCodes).toContain(
        AutoMergeGateReasonCode.MissingOrInvalidHeadSha,
      );
      expect(decision.approvalToken).toBeNull();
    });

    test("denies closed/merged, draft, fork, or non-OneUptime-authored pull requests", async () => {
      const closed: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({ pullRequestState: PullRequestState.Closed }),
        );
      expect(closed.allowed).toBe(false);
      expect(closed.reasonCodes).toContain(
        AutoMergeGateReasonCode.PullRequestNotOpen,
      );

      const draft: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({ isDraft: true }),
        );
      expect(draft.allowed).toBe(false);
      expect(draft.reasonCodes).toContain(
        AutoMergeGateReasonCode.PullRequestIsDraft,
      );

      const fork: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({ isFromFork: true }),
        );
      expect(fork.allowed).toBe(false);
      expect(fork.reasonCodes).toContain(
        AutoMergeGateReasonCode.PullRequestFromFork,
      );

      const foreignAuthor: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({ isOneUptimeAuthored: false }),
        );
      expect(foreignAuthor.allowed).toBe(false);
      expect(foreignAuthor.reasonCodes).toContain(
        AutoMergeGateReasonCode.NotOneUptimeAuthored,
      );
    });

    test("denies when Project.enableAi is false or repository maxOpenFixPullRequests <= 0", async () => {
      const aiOff: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({ projectEnableAi: false }),
        );
      expect(aiOff.allowed).toBe(false);
      expect(aiOff.reasonCodes).toContain(
        AutoMergeGateReasonCode.ProjectAiDisabled,
      );

      const repoOff: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({ repositoryMaxOpenFixPullRequests: 0 }),
        );
      expect(repoOff.allowed).toBe(false);
      expect(repoOff.reasonCodes).toContain(
        AutoMergeGateReasonCode.RepositoryDisabled,
      );
    });

    test("denies unless BOTH explicit project opt-in AND repository opt-in are enabled (and fails closed if cache read throws)", async () => {
      const noProjectOptIn: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({ projectOptIn: null }),
        );
      expect(noProjectOptIn.allowed).toBe(false);
      expect(noProjectOptIn.reasonCodes).toContain(
        AutoMergeGateReasonCode.ProjectNotOptedIn,
      );

      const disabledProjectOptIn: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            projectOptIn: { projectId: PROJECT_ID, enabled: false },
          }),
        );
      expect(disabledProjectOptIn.allowed).toBe(false);
      expect(disabledProjectOptIn.reasonCodes).toContain(
        AutoMergeGateReasonCode.ProjectNotOptedIn,
      );

      const noRepoOptIn: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({ repositoryOptIn: null }),
        );
      expect(noRepoOptIn.allowed).toBe(false);
      expect(noRepoOptIn.reasonCodes).toContain(
        AutoMergeGateReasonCode.RepositoryNotOptedIn,
      );

      // When opt-ins are omitted and GlobalCache throws (e.g. Redis down), fail closed!
      jest
        .spyOn(GlobalCache, "getJSONObject")
        .mockRejectedValue(new DatabaseNotConnectedException("Redis down"));

      const cacheErrorDecision: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            projectOptIn: undefined,
            repositoryOptIn: undefined,
          }),
        );
      expect(cacheErrorDecision.allowed).toBe(false);
      expect(cacheErrorDecision.reasonCodes).toContain(
        AutoMergeGateReasonCode.ProjectNotOptedIn,
      );
      expect(cacheErrorDecision.reasonCodes).toContain(
        AutoMergeGateReasonCode.RepositoryNotOptedIn,
      );
    });

    test("denies non-allowlisted task types and disallowed base branches", async () => {
      const nonAllowlisted: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            taskType: CodeFixTaskType.FixInfrastructureCode,
            outcomes: makeLevel3Outcomes(
              25,
              CodeFixTaskType.FixInfrastructureCode,
            ),
          }),
        );
      expect(nonAllowlisted.allowed).toBe(false);
      expect(nonAllowlisted.reasonCodes).toContain(
        AutoMergeGateReasonCode.TaskTypeNotAllowlisted,
      );

      const narrowedRepoOptIn: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            taskType: CodeFixTaskType.ImproveLogging,
            repositoryOptIn: {
              projectId: PROJECT_ID,
              codeRepositoryId: REPO_ID,
              enabled: true,
              allowedTaskTypes: [CodeFixTaskType.ImproveTracing],
            },
          }),
        );
      expect(narrowedRepoOptIn.allowed).toBe(false);
      expect(narrowedRepoOptIn.reasonCodes).toContain(
        AutoMergeGateReasonCode.TaskTypeNotAllowlisted,
      );

      const wrongBranch: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            baseRefName: "staging",
            repositoryOptIn: {
              projectId: PROJECT_ID,
              codeRepositoryId: REPO_ID,
              enabled: true,
              allowedBaseBranches: ["canary"],
            },
          }),
        );
      expect(wrongBranch.allowed).toBe(false);
      expect(wrongBranch.reasonCodes).toContain(
        AutoMergeGateReasonCode.BaseBranchNotAllowed,
      );
    });

    test("denies when earned trust is below Level 3 or an active regression demotion lock exists", async () => {
      const insufficientSample: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({ outcomes: makeLevel3Outcomes(19) }),
        );
      expect(insufficientSample.allowed).toBe(false);
      expect(insufficientSample.trustEvaluation?.earnedLevel).toBe(
        AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      );
      expect(insufficientSample.reasonCodes).toContain(
        AutoMergeGateReasonCode.InsufficientTrustLevel,
      );

      // Record an instant regression demotion -> immediately blocks!
      jest
        .spyOn(GlobalCache, "setJSON")
        .mockRejectedValue(new DatabaseNotConnectedException("Redis offline"));
      jest
        .spyOn(GlobalCache, "getJSONObject")
        .mockRejectedValue(new DatabaseNotConnectedException("Redis offline"));

      await AutoMergeEligibilityGate.recordRegressionDemotion({
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        taskType: CodeFixTaskType.ImproveInstrumentation,
        pullRequestNumber: 41,
        productionSummary: "Exception rate rose after deploy.",
        now: new Date(NOW.getTime() - 10 * 60 * 1000),
      });

      const demotedDecision: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({ activeDemotion: undefined }),
        );
      expect(demotedDecision.allowed).toBe(false);
      expect(demotedDecision.trustEvaluation?.earnedLevel).toBe(
        AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      );
      expect(demotedDecision.trustEvaluation?.isDemoted).toBe(true);
      expect(demotedDecision.reasonCodes).toContain(
        AutoMergeGateReasonCode.ActiveRegressionDemotion,
      );
      expect(demotedDecision.reasonCodes).toContain(
        AutoMergeGateReasonCode.InsufficientTrustLevel,
      );
    });

    test("denies whenever CI is Red, Pending, NoCiConfigured, ExpectedFailureObserved, or null", async () => {
      const badStatuses: Array<FixPullRequestCiStatus | null> = [
        FixPullRequestCiStatus.Red,
        FixPullRequestCiStatus.Pending,
        FixPullRequestCiStatus.NoCiConfigured,
        FixPullRequestCiStatus.ExpectedFailureObserved,
        null,
      ];

      for (const ciStatus of badStatuses) {
        const decision: AutoMergeGateDecision =
          await AutoMergeEligibilityGate.evaluate(
            makePassingRequest({ ciStatus }),
          );
        expect(decision.allowed).toBe(false);
        expect(decision.reasonCodes).toContain(
          AutoMergeGateReasonCode.CiNotGreen,
        );
      }
    });

    test("denies missing, stale-SHA, incomplete, leak-containing, or SLO-frozen ProductionReview", async () => {
      const missing: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({ productionReview: null }),
        );
      expect(missing.allowed).toBe(false);
      expect(missing.reasonCodes).toContain(
        AutoMergeGateReasonCode.ProductionReviewMissing,
      );

      const staleSha: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            productionReview: makeCleanProductionReview({
              pullRequest: {
                ...makeCleanProductionReview().pullRequest,
                headSha: OTHER_SHA,
              },
            }),
          }),
        );
      expect(staleSha.allowed).toBe(false);
      expect(staleSha.reasonCodes).toContain(
        AutoMergeGateReasonCode.ProductionReviewStaleSha,
      );

      const incompleteScan: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            productionReview: makeCleanProductionReview({
              unreadSections: [ProductionReviewSection.SensitiveData],
            }),
          }),
        );
      expect(incompleteScan.allowed).toBe(false);
      expect(incompleteScan.reasonCodes).toContain(
        AutoMergeGateReasonCode.ProductionReviewIncomplete,
      );

      // Even a non-blocking sensitive-data leak point must fail closed!
      const withLeak: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            productionReview: makeCleanProductionReview({
              sensitiveData: {
                points: [
                  {
                    key: "deadbeef00112233",
                    kind: SensitiveDataLeakKind.Telemetry,
                    checkId: SENSITIVE_DATA_IN_TELEMETRY_CHECK_ID,
                    sink: SensitiveDataSink.Log,
                    path: "src/handlers/checkout.ts",
                    line: 42,
                    subject: "user.email",
                    dataTypeIds: ["email"],
                    dataTypeNames: ["Email address"],
                    sensitivity: DataSensitivity.Confidential,
                    severity: SecuritySeverity.Medium,
                    isBlocking: false,
                    failsCheck: false,
                    text: "Logs user.email in checkout handler.",
                    fix: "Remove user.email from log attributes.",
                    isAiWorded: false,
                  },
                ],
                moreCount: 0,
                droppedCount: 0,
                isFailOn: false,
                isAiRead: false,
              },
            }),
          }),
        );
      expect(withLeak.allowed).toBe(false);
      expect(withLeak.reasonCodes).toContain(
        AutoMergeGateReasonCode.ProductionReviewSensitiveDataLeak,
      );

      const sloFrozenInReview: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            productionReview: makeCleanProductionReview({
              sloErrorBudget: {
                evaluatedSloCount: 1,
                deploymentsAllowed: false,
                isFrozen: true,
                isBurnRateElevated: true,
                isBurnRateCritical: false,
                frozenSlos: [
                  {
                    sloId: "slo-1",
                    sloName: "Checkout Availability",
                    deploymentsAllowed: false,
                  },
                ],
                isExemptPullRequest: false,
                flaggedAsFeatureDuringFreeze: true,
              },
            }),
          }),
        );
      expect(sloFrozenInReview.allowed).toBe(false);
      expect(sloFrozenInReview.reasonCodes).toContain(
        AutoMergeGateReasonCode.ProductionReviewSloFrozen,
      );
    });

    test("denies failing or missing BuildVerification / Red-to-Green checks and weakened tests", async () => {
      const buildFailed: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            runnerVerificationStatus: FixVerificationStatus.Failed,
          }),
        );
      expect(buildFailed.allowed).toBe(false);
      expect(buildFailed.reasonCodes).toContain(
        AutoMergeGateReasonCode.BuildVerificationFailed,
      );

      const bothSkipped: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            runnerVerificationStatus: FixVerificationStatus.Skipped,
            reproductionEvidence: { status: FixReproductionStatus.Skipped },
          }),
        );
      expect(bothSkipped.allowed).toBe(false);
      expect(bothSkipped.reasonCodes).toContain(
        AutoMergeGateReasonCode.VerificationMissing,
      );

      const notReproduced: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            runnerVerificationStatus: FixVerificationStatus.Passed,
            reproductionEvidence: {
              status: FixReproductionStatus.NotReproduced,
            },
          }),
        );
      expect(notReproduced.allowed).toBe(false);
      expect(notReproduced.reasonCodes).toContain(
        AutoMergeGateReasonCode.RedToGreenVerificationFailed,
      );

      const weakenedTests: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            taskType: CodeFixTaskType.FixException,
            reproductionEvidence: {
              ...makePassingRedToGreen(),
              testWeakeningCheck: {
                passed: false,
                findings: [
                  {
                    kind: TestWeakeningFindingKind.SkipDirectiveAdded,
                    filePath: "src/checkout.test.ts",
                    detail: "Added test.skip",
                  },
                ],
              },
            },
          }),
        );
      expect(weakenedTests.allowed).toBe(false);
      expect(weakenedTests.reasonCodes).toContain(
        AutoMergeGateReasonCode.RedToGreenVerificationFailed,
      );

      // FixException requires VerifiedRedToGreen even when BuildVerification Passed!
      const fixExceptionWithoutRedToGreen: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            taskType: CodeFixTaskType.FixException,
            runnerVerificationStatus: FixVerificationStatus.Passed,
            reproductionEvidence: null,
          }),
        );
      expect(fixExceptionWithoutRedToGreen.allowed).toBe(false);
      expect(fixExceptionWithoutRedToGreen.reasonCodes).toContain(
        AutoMergeGateReasonCode.RedToGreenVerificationFailed,
      );
    });

    test("denies when SLO deploymentsAllowed is false, frozen, disconnected, or throws", async () => {
      const frozenSlo: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            sloCheckResult: makePassingSloResult({
              deploymentsAllowed: false,
              isFrozen: true,
              frozenSlos: [
                {
                  sloId: "slo-1",
                  sloName: "Checkout Availability",
                  serviceIds: ["svc-1"],
                  deploymentsAllowed: false,
                  isFrozen: true,
                  isBurnRateElevated: true,
                  isBurnRateCritical: true,
                  hasFiringBurnRateRule: true,
                  policyTierId: "tier-1",
                  policyTierName: "Freeze",
                  policyTierThresholdPercentage: 0,
                  policyTierWhatWeDo: "Freeze deploys",
                  errorBudgetRemainingPercentage: 0,
                  currentBurnRate: 15,
                  sloStatus: "Breached",
                  frozenAt: NOW.toISOString(),
                },
              ],
            }),
          }),
        );
      expect(frozenSlo.allowed).toBe(false);
      expect(frozenSlo.sloDeploymentsAllowed).toBe(false);
      expect(frozenSlo.reasonCodes).toContain(
        AutoMergeGateReasonCode.SloDeploymentsNotAllowed,
      );

      const disconnectedSlo: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            sloCheckResult: makePassingSloResult({
              skippedBecauseDisconnected: true,
            }),
          }),
        );
      expect(disconnectedSlo.allowed).toBe(false);
      expect(disconnectedSlo.reasonCodes).toContain(
        AutoMergeGateReasonCode.SloCheckUnavailable,
      );

      jest
        .spyOn(SloBudgetPolicyCheck, "checkForRepository")
        .mockRejectedValue(new Error("SLO query timeout"));
      const throwingSlo: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({ sloCheckResult: undefined }),
        );
      expect(throwingSlo.allowed).toBe(false);
      expect(throwingSlo.reasonCodes).toContain(
        AutoMergeGateReasonCode.SloCheckUnavailable,
      );
    });

    test("denies when G1 PolicyGatewayService blocks (freeze window, active incident, sensitive paths, protected branch/env, deny rule, or throws)", async () => {
      // 1. Active maintenance change-freeze window (auto-merge must NOT bypass!)
      const duringFreeze: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            policyContext: {
              changeFreezeWindows: [
                {
                  id: "freeze-1",
                  name: "Peak Holiday Freeze",
                  startsAt: new Date(NOW.getTime() - HOUR_MS).toISOString(),
                  endsAt: new Date(NOW.getTime() + HOUR_MS).toISOString(),
                  exemptReliabilityFixes: true,
                },
              ],
            },
          }),
        );
      expect(duringFreeze.allowed).toBe(false);
      expect(duringFreeze.reasonCodes).toContain(
        AutoMergeGateReasonCode.PolicyGatewayDenied,
      );

      // 2. Active critical incident freeze
      const duringIncident: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            policyContext: {
              activeIncidents: [
                {
                  id: "inc-crit-1",
                  title: "Checkout outage",
                  isCritical: true,
                },
              ],
            },
          }),
        );
      expect(duringIncident.allowed).toBe(false);
      expect(duringIncident.reasonCodes).toContain(
        AutoMergeGateReasonCode.PolicyGatewayDenied,
      );

      // 3. Sensitive file paths (.github/workflows/*)
      const sensitiveFile: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            changedFilePaths: [".github/workflows/deploy.yml"],
          }),
        );
      expect(sensitiveFile.allowed).toBe(false);
      expect(sensitiveFile.reasonCodes).toContain(
        AutoMergeGateReasonCode.PolicyGatewayDenied,
      );

      // 4. Protected target branch ("main") without explicit canary-pipeline opt-in
      const protectedMain: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            baseRefName: "main",
          }),
        );
      expect(protectedMain.allowed).toBe(false);
      expect(protectedMain.reasonCodes).toContain(
        AutoMergeGateReasonCode.PolicyGatewayDenied,
      );

      // 5. Protected target environment ("production")
      const protectedEnv: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({
            targetEnvironment: "production",
          }),
        );
      expect(protectedEnv.allowed).toBe(false);
      expect(protectedEnv.reasonCodes).toContain(
        AutoMergeGateReasonCode.PolicyGatewayDenied,
      );

      // 6. Explicit project deny policy rule
      PolicyGatewayService.setProjectRules(PROJECT_ID, [
        {
          id: "deny-auto-merge",
          effect: PolicyDecisionEffect.Deny,
          reason: "Org policy blocks auto-merge on checkout.",
          scope: {
            planes: [PolicyExecutionPlane.CodeWrite],
            actions: ["pull_request.auto_merge"],
          },
        },
      ]);
      const deniedByRule: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(makePassingRequest());
      expect(deniedByRule.allowed).toBe(false);
      expect(deniedByRule.reasonCodes).toContain(
        AutoMergeGateReasonCode.PolicyGatewayDenied,
      );
      PolicyGatewayService.clearProjectRules(PROJECT_ID);

      // 7. PolicyGatewayService throws -> fail closed
      jest
        .spyOn(PolicyGatewayService, "evaluate")
        .mockRejectedValue(new Error("Policy engine unreachable"));
      const throwingGateway: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(makePassingRequest());
      expect(throwingGateway.allowed).toBe(false);
      expect(throwingGateway.reasonCodes).toContain(
        AutoMergeGateReasonCode.PolicyGatewayUnavailable,
      );
    });

    test("fences private incidents, private alerts, security cases, missing records, and privacy lookup failures", async () => {
      const securityCase: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({ securityCaseId: SECURITY_CASE_ID }),
        );
      expect(securityCase.allowed).toBe(false);
      expect(securityCase.reasonCodes).toContain(
        AutoMergeGateReasonCode.PrivateRecordFenced,
      );

      // Live Incident lookup returning isPrivate: true
      jest.spyOn(IncidentService, "findBy").mockResolvedValue([
        {
          id: new ObjectID(INCIDENT_ID),
          projectId: new ObjectID(PROJECT_ID),
          isPrivate: true,
        },
      ] as never);

      const privateIncident: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({ carriedIncidentIds: [INCIDENT_ID] }),
        );
      expect(privateIncident.allowed).toBe(false);
      expect(privateIncident.reasonCodes).toContain(
        AutoMergeGateReasonCode.PrivateRecordFenced,
      );

      // Live Alert lookup returning isPrivate: true
      jest.spyOn(AlertService, "findBy").mockResolvedValue([
        {
          id: new ObjectID(ALERT_ID),
          projectId: new ObjectID(PROJECT_ID),
          isPrivate: true,
        },
      ] as never);

      const privateAlert: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({ carriedAlertIds: [ALERT_ID] }),
        );
      expect(privateAlert.allowed).toBe(false);
      expect(privateAlert.reasonCodes).toContain(
        AutoMergeGateReasonCode.PrivateRecordFenced,
      );

      // Deleted/unfound incident fails closed!
      jest.spyOn(IncidentService, "findBy").mockResolvedValue([] as never);
      const missingIncident: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({ carriedIncidentIds: [INCIDENT_ID] }),
        );
      expect(missingIncident.allowed).toBe(false);
      expect(missingIncident.reasonCodes).toContain(
        AutoMergeGateReasonCode.PrivateRecordFenced,
      );

      // Non-private incident passes!
      jest.spyOn(IncidentService, "findBy").mockResolvedValue([
        {
          id: new ObjectID(INCIDENT_ID),
          projectId: new ObjectID(PROJECT_ID),
          isPrivate: false,
        },
      ] as never);
      const publicIncident: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({ carriedIncidentIds: [INCIDENT_ID] }),
        );
      expect(publicIncident.allowed).toBe(true);
    });
  });

  describe("live outcome reader and FixProductionVerifier instant demotion hook", () => {
    test("readHistoricalOutcomes filters strictly by projectId, codeRepositoryId, and taskType from AIAgentTaskPullRequest + AIRun", async () => {
      const runA: ObjectID = ObjectID.generate();
      const runB: ObjectID = ObjectID.generate();

      jest.spyOn(AIAgentTaskPullRequestService, "findBy").mockResolvedValue([
        {
          id: ObjectID.generate(),
          projectId: new ObjectID(PROJECT_ID),
          codeRepositoryId: new ObjectID(REPO_ID),
          aiRunId: runA,
          pullRequestNumber: 1,
          pullRequestState: PullRequestState.Merged,
          ciStatus: FixPullRequestCiStatus.Green,
          productionStatus: FixProductionStatus.Verified,
          productionStatusAt: new Date(NOW.getTime() - 2 * DAY_MS),
          mergedAt: new Date(NOW.getTime() - 3 * DAY_MS),
          createdAt: new Date(NOW.getTime() - 4 * DAY_MS),
        },
        // Different taskType
        {
          id: ObjectID.generate(),
          projectId: new ObjectID(PROJECT_ID),
          codeRepositoryId: new ObjectID(REPO_ID),
          aiRunId: runB,
          pullRequestNumber: 2,
          pullRequestState: PullRequestState.Merged,
          ciStatus: FixPullRequestCiStatus.Green,
          productionStatus: FixProductionStatus.Verified,
          createdAt: new Date(NOW.getTime() - 4 * DAY_MS),
        },
        // Foreign tenant row returned defensively ignored
        {
          id: ObjectID.generate(),
          projectId: new ObjectID(OTHER_PROJECT_ID),
          codeRepositoryId: new ObjectID(REPO_ID),
          aiRunId: runA,
          pullRequestNumber: 3,
          pullRequestState: PullRequestState.Merged,
          ciStatus: FixPullRequestCiStatus.Green,
          productionStatus: FixProductionStatus.Verified,
          createdAt: new Date(NOW.getTime() - 4 * DAY_MS),
        },
        // Foreign repo row ignored
        {
          id: ObjectID.generate(),
          projectId: new ObjectID(PROJECT_ID),
          codeRepositoryId: new ObjectID(OTHER_REPO_ID),
          aiRunId: runA,
          pullRequestNumber: 4,
          pullRequestState: PullRequestState.Merged,
          ciStatus: FixPullRequestCiStatus.Green,
          productionStatus: FixProductionStatus.Verified,
          createdAt: new Date(NOW.getTime() - 4 * DAY_MS),
        },
      ] as never);

      jest.spyOn(AIRunService, "findBy").mockResolvedValue([
        {
          id: runA,
          projectId: new ObjectID(PROJECT_ID),
          codeFixTaskType: CodeFixTaskType.ImproveTracing,
        },
        {
          id: runB,
          projectId: new ObjectID(PROJECT_ID),
          codeFixTaskType: CodeFixTaskType.CodeRequest,
        },
      ] as never);

      const outcomes: Array<AutonomyTaskOutcomeRecord> =
        await AutoMergeEligibilityGate.readHistoricalOutcomes({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          taskType: CodeFixTaskType.ImproveTracing,
          now: NOW,
        });

      expect(outcomes).toHaveLength(1);
      expect(outcomes[0]!.pullRequestNumber).toBe(1);
      expect(outcomes[0]!.taskType).toBe(CodeFixTaskType.ImproveTracing);
      expect(outcomes[0]!.productionStatus).toBe(FixProductionStatus.Verified);
    });

    test("FixProductionVerifier.settle transitioning to Regressed instantly demotes Level 3 back to Level 2", async () => {
      const fixId: ObjectID = ObjectID.generate();
      const runId: ObjectID = ObjectID.generate();
      const regressedAt: Date = new Date(NOW.getTime() - 5 * 60 * 1000);

      jest
        .spyOn(AIAgentTaskPullRequestService, "updateOneById")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(FixRegressionFollowUp, "onVerdictSettled")
        .mockResolvedValue({ comment: { posted: false } });
      jest
        .spyOn(CodeRepositoryLessonStore, "captureFromProductionRegression")
        .mockResolvedValue(null as never);
      jest.spyOn(AIRunService, "findOneById").mockResolvedValue({
        id: runId,
        projectId: new ObjectID(PROJECT_ID),
        codeFixTaskType: CodeFixTaskType.ImproveInstrumentation,
      } as never);
      jest
        .spyOn(GlobalCache, "setJSON")
        .mockRejectedValue(new DatabaseNotConnectedException("Redis offline"));
      jest
        .spyOn(GlobalCache, "getJSONObject")
        .mockRejectedValue(new DatabaseNotConnectedException("Redis offline"));

      // Before regression: eligible for Level 3 auto-merge.
      const before: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({ activeDemotion: undefined }),
        );
      expect(before.allowed).toBe(true);
      expect(before.trustEvaluation?.earnedLevel).toBe(
        AutonomyTrustLevel.AutoMergeCanary,
      );

      // FixProductionVerifier settles a merged PR as Regressed!
      const fix: AIAgentTaskPullRequest = {
        id: fixId,
        _id: fixId.toString(),
        projectId: new ObjectID(PROJECT_ID),
        codeRepositoryId: new ObjectID(REPO_ID),
        aiRunId: runId,
        pullRequestNumber: 99,
        productionStatus: FixProductionStatus.Watching,
        productionSummary: "Watching in production.",
      } as unknown as AIAgentTaskPullRequest;

      const verifierRun: VerifierRun = {
        now: regressedAt,
        tokens: new Map<string, string | null>(),
        failedCompares: new Set<string>(),
      };

      await FixProductionVerifier.settle(fix, verifierRun, {
        status: FixProductionStatus.Regressed,
        summary: "Telemetry spans regressed after deploy.",
      });

      // Immediately after settle(Regressed): gate drops trust to Level 2 and refuses!
      const after: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate(
          makePassingRequest({ activeDemotion: undefined }),
        );
      expect(after.allowed).toBe(false);
      expect(after.trustEvaluation?.earnedLevel).toBe(
        AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      );
      expect(after.trustEvaluation?.isDemoted).toBe(true);
      expect(
        after.trustEvaluation?.activeDemotion?.regressedPullRequestNumber,
      ).toBe(99);
      expect(after.reasonCodes).toContain(
        AutoMergeGateReasonCode.ActiveRegressionDemotion,
      );
      expect(after.approvalToken).toBeNull();
    });
  });
});
